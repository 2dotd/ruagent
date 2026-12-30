//! Fake-hub test harness — ports `docker-agent/pkg/hubauth/helpers_test.go`.
//!
//! Go's `httptest.NewServer` becomes a minimal HTTP/1.1 server on a std thread
//! (one connection thread per request, `Connection: close` like Go's test
//! server's plain responses); Go's `t.Cleanup` stacks become RAII guards.
//! Go's `synctest` in-memory transport (`newInMemoryServer`) has no Rust
//! equivalent, so `install_in_memory_hub` and `install_fake_hub` start the
//! same localhost server.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

use crate::hubauth::clock::CLOCK_SKEW_NANOS;
use crate::hubauth::exchange::seams;
use crate::hubauth::identity::HUB_CLAIM;
use crate::hubauth::token;

/// Go `testToken = tokenPrefix + "pat_secret"` (`credentials.TOKEN_PREFIX`
/// is `"dckr_"`; `concat!` needs literals, so the value is spelled out).
pub(crate) const TEST_TOKEN: &str = "dckr_pat_secret";

/// Go's test `credentials` pair recorded by the fake hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Credentials {
    pub(crate) username: String,
    pub(crate) secret: String,
}

/// One request the fake hub receives (Go's decoded `{username, password}` body).
pub(crate) struct HubRequest {
    pub(crate) body: String,
}

/// The hub's answer. `status == 0` means "200 OK with the JSON body", Go's
/// zero-value success path.
pub(crate) struct HubReply {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: String,
}

impl HubReply {
    /// Go: `json.NewEncoder(w).Encode(map[string]string{"token": token})`.
    pub(crate) fn token(token: &str) -> Self {
        Self {
            status: 0,
            headers: Vec::new(),
            body: json!({ "token": token }).to_string(),
        }
    }
}

type Handler = Arc<dyn Fn(HubRequest) -> HubReply + Send + Sync>;

/// Cap on request headers we read before giving up on a connection.
const MAX_REQUEST_HEAD: usize = 128 * 1024;

/// A localhost test server, shaped like Go's `newServer` resolver: the URL is
/// what gets installed as the login endpoint. Aborted on drop (Go's
/// `t.Cleanup(server.Close)`).
pub(crate) struct Server {
    pub(crate) url: String,
    addr: std::net::SocketAddr,
    shutdown: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        // A throw-away connection wakes the blocked `accept` so the thread
        // sees the shutdown flag and exits.
        if let Ok(stream) = TcpStream::connect(self.addr) {
            drop(stream);
        }
    }
}

/// Ports Go `newServer`: starts a test server on a loopback port and returns
/// its URL holder. `handler` answers each request (Go's `http.HandlerFunc`).
pub(crate) fn new_server(
    handler: impl Fn(HubRequest) -> HubReply + Send + Sync + 'static,
) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let handler: Handler = Arc::new(handler);
    let shutdown = Arc::new(AtomicBool::new(false));

    let shutdown_for_thread = Arc::clone(&shutdown);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if shutdown_for_thread.load(Ordering::Relaxed) {
                break;
            }
            let Ok(stream) = stream else { break };
            let handler = Arc::clone(&handler);
            std::thread::spawn(move || {
                if let Err(err) = serve_connection(stream, &handler) {
                    tracing::debug!(
                        target: "hubauth",
                        error = %err,
                        "Fake hub connection failed"
                    );
                }
            });
        }
    });

    Server {
        url: format!("http://{addr}"),
        addr,
        shutdown,
    }
}

fn serve_connection(mut stream: TcpStream, handler: &Handler) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(end) = find_headers_end(&buf) {
            break end;
        }
        if buf.len() > MAX_REQUEST_HEAD {
            return Err(too_large());
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(closed_early());
        }
        buf.extend_from_slice(&chunk[..read]);
    };

    let (head, body) = buf.split_at(head_end);
    let head = String::from_utf8_lossy(head);
    let content_length: usize = head
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0);
    let mut body = body.to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    let body = String::from_utf8_lossy(&body[..content_length.min(body.len())]).into_owned();

    let reply = handler(HubRequest { body });
    let status = if reply.status == 0 { 200 } else { reply.status };
    let mut out = format!(
        "HTTP/1.1 {status} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reason_phrase(status),
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    out.push_str(&reply.body);
    stream.write_all(out.as_bytes())?;
    stream.flush()
}

fn find_headers_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|end| end + 4)
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        307 => "Temporary Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        407 => "Proxy Authentication Required",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "Status",
    }
}

fn too_large() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "request headers too large",
    )
}

fn closed_early() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "connection closed early")
}

/// Go's `fakeHub`: stands in for Docker Hub's token exchange endpoint — it
/// records the credentials it is sent and answers with whatever the test asks
/// for.
struct HubState {
    creds: Vec<Credentials>,
    token: String,
    status: u16,
    header: Vec<(String, String)>,
}

pub(crate) struct FakeHub {
    state: Arc<Mutex<HubState>>,
    /// Never read: keeping the `Server` alive is the field's only job (Go's
    /// `t.Cleanup(server.Close)`); dropping it shuts the server down.
    #[allow(dead_code)]
    server: Server,
    _reset: ResetGuard,
}

impl FakeHub {
    /// Go's `received()`: the credentials the hub has been sent so far.
    pub(crate) fn received(&self) -> Vec<Credentials> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .creds
            .clone()
    }

    /// Go's `serve`: sets the token the fake hub answers with; an empty one
    /// makes the exchange fail.
    pub(crate) fn serve(&self, token: &str) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).token = token.to_string();
    }

    /// Go's `fail`: answers with the given status, and optionally headers
    /// (empty slice = none, Go's nil `http.Header`).
    pub(crate) fn fail(&self, status: u16, header: &[(&str, &str)]) {
        let mut hub = self.state.lock().unwrap_or_else(|e| e.into_inner());
        hub.status = status;
        hub.header = headers(header);
    }

    /// Go's `respondWith`: extra headers sent with a successful answer.
    pub(crate) fn respond_with(&self, header: &[(&str, &str)]) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).header = headers(header);
    }
}

fn headers(header: &[(&str, &str)]) -> Vec<(String, String)> {
    header
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// Ports Go `installFakeHub` / `installInMemoryHub`: reset the process state,
/// start the fake hub, and point the login endpoint at it. The returned hub
/// keeps the reset guard alive; dropping it restores everything (Go's
/// `t.Cleanup` stack).
pub(crate) fn install_fake_hub(token: &str) -> FakeHub {
    let reset = ResetGuard::new();
    let state = Arc::new(Mutex::new(HubState {
        creds: Vec::new(),
        token: token.to_string(),
        status: 0,
        header: Vec::new(),
    }));

    let server = {
        let state = Arc::clone(&state);
        new_server(move |req: HubRequest| {
            // Go's fakeHub.ServeHTTP.
            let parsed: Value = match serde_json::from_str(&req.body) {
                Ok(value) => value,
                Err(err) => {
                    return HubReply {
                        status: 400,
                        headers: Vec::new(),
                        body: err.to_string(),
                    };
                }
            };
            let field = |name: &str| {
                parsed
                    .get(name)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };

            let (token, status, header) = {
                let mut hub = state.lock().unwrap_or_else(|e| e.into_inner());
                hub.creds.push(Credentials {
                    username: field("username"),
                    secret: field("password"),
                });
                (hub.token.clone(), hub.status, hub.header.clone())
            };

            if status != 0 {
                HubReply {
                    status,
                    headers: header,
                    body: String::new(),
                }
            } else {
                let mut reply = HubReply::token(&token);
                reply.headers = header;
                reply
            }
        })
    };
    // The restore closure is dropped: the next `reset_state` clears the
    // overrides instead (Go's captured `t.Cleanup`).
    let _restore = seams::set_login_endpoint(server.url.clone());

    FakeHub {
        state,
        server,
        _reset: reset,
    }
}

/// Go's `installInMemoryHub`: the in-process transport existed so `synctest`
/// fake time could drive the exchange; Rust has no `synctest`, so this is the
/// same localhost server as [`install_fake_hub`].
pub(crate) fn install_in_memory_hub(token: &str) -> FakeHub {
    install_fake_hub(token)
}

/// Ports Go `installSecret`: the credential store answers with user `bob` and
/// the given secret. Restored by the next [`reset_state`] (Go's captured
/// `t.Cleanup`).
pub(crate) fn install_secret(secret: &str) {
    let secret = secret.to_string();
    let _restore = seams::set_lookup_credentials(move || Ok(("bob".to_string(), secret.clone())));
}

/// Ports Go `resetState`: isolates a test from the developer's machine and
/// from its neighbours — fresh in-memory cache, a throw-away shared-token
/// file, no inherited clock skew, and the package fakes restored on drop.
pub(crate) fn reset_state() -> ResetGuard {
    ResetGuard::new()
}

/// RAII stand-in for Go's `t.Cleanup` stack registered by `resetState`.
pub(crate) struct ResetGuard {
    /// Never read: keeping the `TempDir` alive (and removing it on drop) is
    /// the field's only job.
    #[allow(dead_code)]
    cache_dir: tempfile::TempDir,
    skew: i64,
}

impl ResetGuard {
    fn new() -> Self {
        let cache_dir = tempfile::tempdir().expect("temp cache dir");
        ruagent_support::paths::set_cache_dir(cache_dir.path());
        let skew = CLOCK_SKEW_NANOS.swap(0, Ordering::Relaxed);
        seams::clear_overrides();
        token::reset_state();
        Self { cache_dir, skew }
    }
}

impl Drop for ResetGuard {
    fn drop(&mut self) {
        seams::clear_overrides();
        CLOCK_SKEW_NANOS.store(self.skew, Ordering::Relaxed);
        token::reset_state();
        ruagent_support::paths::set_cache_dir("");
        // `cache_dir` (TempDir) drops after this, removing the directory.
    }
}

/// Ports Go `expireCredentialCheck`: ages the cached token past its
/// credential re-check window, so the next call consults the credential store
/// again.
pub(crate) fn expire_credential_check() {
    token::expire_credential_check();
}

/// Ports Go `expireRenewal`: marks the cached token as due for renewal. The
/// shared file is forgotten — Go's helper does the same.
pub(crate) fn expire_renewal() {
    token::expire_renewal();
}

/// Ports Go `longLived`: a token valid well past the renewal window.
pub(crate) fn long_lived() -> String {
    make_token(Utc::now() + chrono::Duration::seconds(600), |_| {})
}

/// Ports Go `makeToken`: signs a token shaped like the ones Docker issues for
/// Hub. The default issuer/audience are the trusted ones `exchange.rs`
/// validates against, so a fresh token passes `validate`.
pub(crate) fn make_token(exp: DateTime<Utc>, edit: impl FnOnce(&mut Map<String, Value>)) -> String {
    let mut claims = Map::new();
    claims.insert("exp".to_string(), json!(exp.timestamp()));
    claims.insert("iss".to_string(), json!("https://api.docker.com/"));
    claims.insert("aud".to_string(), json!(["https://hub.docker.com"]));
    claims.insert(
        HUB_CLAIM.to_string(),
        json!({"username": "bob", "email": "bob@example.com"}),
    );
    edit(&mut claims);

    let header = b64url(r#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = b64url(&Value::Object(claims).to_string());
    format!("{header}.{payload}.fakesig")
}

fn b64url(input: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(input.as_bytes())
}
