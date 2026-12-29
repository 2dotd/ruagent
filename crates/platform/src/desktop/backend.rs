//! Port of `pkg/desktop/{paths,sockets_*,connection_*,raw_client,running,
//! version,uuid}.go`: the Docker Desktop socket paths and the backend API
//! client (HTTP over the backend socket or named pipe).

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncWrite};

use super::http1;
use super::socket::dial_unix;

/// Go `DockerDesktopPaths`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockerDesktopPaths {
    pub backend_socket: String,
    pub proxy_socket: String,
}

fn home() -> io::Result<PathBuf> {
    dirs_home().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn join(base: PathBuf, parts: &[&str]) -> String {
    let mut p = base;
    for part in parts {
        p.push(part);
    }
    p.to_string_lossy().into_owned()
}

const WSL_BACKEND: &str = "/mnt/wsl/docker-desktop/shared-sockets/host-services/backend.sock";

/// Go `IsWSL`.
pub fn is_wsl() -> bool {
    cfg!(target_os = "linux") && std::path::Path::new(WSL_BACKEND).exists()
}

/// Go `getDockerDesktopPaths`.
fn docker_desktop_paths() -> io::Result<DockerDesktopPaths> {
    if cfg!(windows) {
        if std::env::var("ProgramData").unwrap_or_default().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "unable to get 'ProgramData'",
            ));
        }
        return Ok(DockerDesktopPaths {
            backend_socket: r"\\.\pipe\dockerBackendApiServer".into(),
            proxy_socket: r"\\.\pipe\dockerHTTPProxy".into(),
        });
    }
    if cfg!(target_os = "macos") {
        let data = ["Library", "Containers", "com.docker.docker", "Data"];
        let base = PathBuf::from(join(home()?, &data));
        return Ok(DockerDesktopPaths {
            backend_socket: join(base.clone(), &["backend.sock"]),
            proxy_socket: join(base, &["httpproxy.sock"]),
        });
    }
    match std::fs::metadata("/run/host-services/backend.sock") {
        Ok(_) => {
            return Ok(DockerDesktopPaths {
                backend_socket: "/run/host-services/backend.sock".into(),
                proxy_socket: "/run/host-services/httpproxy.sock".into(),
            })
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        Err(_) => {}
    }
    if is_wsl() {
        return Ok(DockerDesktopPaths {
            backend_socket: WSL_BACKEND.into(),
            proxy_socket: "/mnt/wsl/docker-desktop/shared-sockets/host-services/http-proxy.sock"
                .into(),
        });
    }
    let base = home()?;
    Ok(DockerDesktopPaths {
        backend_socket: join(base.clone(), &[".docker", "desktop", "backend.sock"]),
        proxy_socket: join(base, &[".docker", "desktop", "httpproxy.sock"]),
    })
}

/// Go `Paths` (computed once). Deviation: Go panics when the home directory
/// is unknown; here the paths stay empty and dialing fails instead.
pub fn paths() -> &'static DockerDesktopPaths {
    static PATHS: OnceLock<DockerDesktopPaths> = OnceLock::new();
    PATHS.get_or_init(|| docker_desktop_paths().unwrap_or_default())
}

/// A dialed backend connection.
pub trait Conn: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Conn for T {}

pub type DialFuture = Pin<Box<dyn Future<Output = io::Result<Box<dyn Conn>>> + Send>>;
pub type Dialer = Arc<dyn Fn() -> DialFuture + Send + Sync>;

/// Go `dial` (connection_other.go): an overlong unix socket path is retried
/// through a short symlink.
async fn dial(path: String) -> io::Result<Box<dyn Conn>> {
    match dial_unix(&path).await {
        Ok(conn) => Ok(Box::new(conn)),
        #[cfg(unix)]
        // Rust rejects a path longer than `sun_path` up front (InvalidInput);
        // Go sees EINVAL from the kernel.
        Err(e)
            if e.kind() == io::ErrorKind::InvalidInput
                || e.to_string().contains("invalid argument") =>
        {
            let short = "/tmp/docker_cagent.sock";
            let _ = std::fs::remove_file(short);
            if std::os::unix::fs::symlink(&path, short).is_err() {
                return Err(e);
            }
            Ok(Box::new(dial_unix(short).await?))
        }
        Err(e) => Err(e),
    }
}

/// Go `RawClient`: GET/POST on the backend API, 10 s per request.
#[derive(Clone)]
pub struct RawClient {
    dial: Dialer,
    timeout: Duration,
}

impl std::fmt::Debug for RawClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawClient")
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl RawClient {
    /// Go `newRawClient`.
    pub fn new(dial: Dialer) -> Self {
        Self {
            dial,
            timeout: Duration::from_secs(10),
        }
    }

    /// A client for the socket or pipe at `path`.
    pub fn for_path(path: impl Into<String>) -> Self {
        let path = path.into();
        Self::new(Arc::new(move || Box::pin(dial(path.clone()))))
    }

    async fn request(
        &self,
        method: &str,
        endpoint: &str,
        timeout: Duration,
    ) -> io::Result<http1::Response> {
        let fut = async {
            let conn = (self.dial)().await?;
            http1::send(conn, method, endpoint, &[], &[]).await
        };
        tokio::time::timeout(timeout.min(self.timeout), fut)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "context deadline exceeded"))?
    }

    /// Go `Get`: decodes the JSON body into `T`; a status >= 400 fails.
    pub async fn get<T: DeserializeOwned>(&self, endpoint: &str) -> Result<T, String> {
        self.get_within(endpoint, self.timeout).await
    }

    /// [`get`](Self::get) with a shorter caller deadline (Go `ctx` timeout).
    pub async fn get_within<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        timeout: Duration,
    ) -> Result<T, String> {
        let resp = self
            .request("GET", endpoint, timeout)
            .await
            .map_err(|e| e.to_string())?;
        if resp.status >= 400 {
            return Err(format!("GET {endpoint}: {}", resp.status_text));
        }
        serde_json::from_slice(&resp.body).map_err(|e| e.to_string())
    }

    /// Go `Post`: the body is discarded; a status >= 400 fails.
    pub async fn post(&self, endpoint: &str, timeout: Duration) -> Result<(), String> {
        let resp = self
            .request("POST", endpoint, timeout)
            .await
            .map_err(|e| e.to_string())?;
        if resp.status >= 400 {
            return Err(format!("POST {endpoint}: {}", resp.status_text));
        }
        Ok(())
    }
}

static BACKEND_OVERRIDE: Mutex<Option<RawClient>> = Mutex::new(None);

/// Go `ClientBackend`: the client for [`paths`]`().backend_socket`.
pub fn client_backend() -> RawClient {
    if let Some(c) = BACKEND_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return c;
    }
    static DEFAULT: OnceLock<RawClient> = OnceLock::new();
    DEFAULT
        .get_or_init(|| RawClient::for_path(paths().backend_socket.clone()))
        .clone()
}

/// Test seam (Go tests swap the package-level `ClientBackend`); returns
/// the previous override.
#[doc(hidden)]
pub fn set_client_backend_for_test(client: Option<RawClient>) -> Option<RawClient> {
    std::mem::replace(
        &mut *BACKEND_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()),
        client,
    )
}

/// Go `IsDockerDesktopRunning`: the backend answers `/ping` within 3 s.
pub async fn is_docker_desktop_running() -> bool {
    client_backend()
        .get_within::<serde_json::Value>("/ping", Duration::from_secs(3))
        .await
        .is_ok()
}

struct Memo {
    value: String,
    at: Instant,
}

/// Go `GetVersion`: the Desktop version, memoized for 5 minutes ("" when
/// Desktop is down).
pub async fn get_version() -> String {
    static MEMO: Mutex<Option<Memo>> = Mutex::new(None);
    if let Some(m) = MEMO.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if m.at.elapsed() < Duration::from_secs(300) {
            return m.value.clone();
        }
    }
    #[derive(serde::Deserialize, Default)]
    struct Info {
        #[serde(rename = "currentVersion", default)]
        current_version: String,
    }
    let info: Info = client_backend()
        .get_within("/update", Duration::from_secs(2))
        .await
        .unwrap_or_default();
    *MEMO.lock().unwrap_or_else(|e| e.into_inner()) = Some(Memo {
        value: info.current_version.clone(),
        at: Instant::now(),
    });
    info.current_version
}

/// Go `GetUUID`: the Desktop installation UUID, memoized for the process
/// ("" when Desktop is down; that answer is memoized too, as in Go).
pub async fn get_uuid() -> String {
    static MEMO: OnceLock<String> = OnceLock::new();
    if let Some(v) = MEMO.get() {
        return v.clone();
    }
    let uuid: String = client_backend().get("/uuid").await.unwrap_or_default();
    MEMO.get_or_init(|| uuid).clone()
}
