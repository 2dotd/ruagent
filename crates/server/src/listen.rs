//! Port of docker-agent `pkg/server/listen*.go`: the listen-address
//! dispatcher (`unix://`, `npipe://`, `fd://`, bare `host:port` / `tcp://`)
//! and the unix-socket reclamation dance — live sockets preserved, stale
//! sockets quarantined and reclaimed, non-socket paths refused, and a
//! noncooperating process's replacement entry restored without clobbering.

use std::io;

use anyhow::{anyhow, Result};
use ruagent_core::Context;
use ruagent_support::httpsec::ListenerAddr;
use tokio::net::TcpListener;

#[cfg(unix)]
use anyhow::Context as _;
#[cfg(unix)]
use std::os::fd::FromRawFd;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::Mutex;
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(unix)]
use tokio::net::UnixListener;

/// Go `net.Listener` over the schemes supported on this platform.
#[derive(Debug)]
pub enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(UnixListener),
}

impl Listener {
    /// Go `ln.Addr()` as the [`ListenerAddr`] shape httpsec's
    /// `validate_listener_auth` consumes (Go's `net.Addr` type switch).
    pub fn listener_addr(&self) -> Result<ListenerAddr> {
        match self {
            Listener::Tcp(l) => l
                .local_addr()
                .map(ListenerAddr::Tcp)
                .map_err(|e| anyhow!("reading the TCP listener's address: {e}")),
            #[cfg(unix)]
            Listener::Unix(l) => {
                let addr = l
                    .local_addr()
                    .map_err(|e| anyhow!("reading the unix listener's address: {e}"))?;
                let path = addr
                    .as_pathname()
                    .ok_or_else(|| anyhow!("unix listener has no path"))?;
                Ok(ListenerAddr::Unix(path.to_path_buf()))
            }
        }
    }

    /// Go `ln.Addr().String()`: TCP as `host:port`, unix as the socket path.
    pub fn addr_string(&self) -> Result<String> {
        Ok(match self.listener_addr()? {
            ListenerAddr::Tcp(socket) => socket.to_string(),
            ListenerAddr::Unix(path) => path.display().to_string(),
        })
    }
}

/// The connection half of an accepted [`Listener`] (Go `net.Conn`). Closing a
/// connection is dropping it; Rust listeners have no `Close` method.
#[derive(Debug)]
pub enum Conn {
    Tcp(tokio::net::TcpStream),
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
}

impl Listener {
    /// Go `net.Listener.Addr().Network()`.
    pub fn network(&self) -> &'static str {
        match self {
            Listener::Tcp(_) => "tcp",
            #[cfg(unix)]
            Listener::Unix(_) => "unix",
        }
    }

    /// Go `net.Listener.Accept()`.
    pub async fn accept(&self) -> io::Result<Conn> {
        match self {
            Listener::Tcp(listener) => {
                let (stream, _) = listener.accept().await?;
                Ok(Conn::Tcp(stream))
            }
            #[cfg(unix)]
            Listener::Unix(listener) => {
                let (stream, _) = listener.accept().await?;
                Ok(Conn::Unix(stream))
            }
        }
    }
}

/// Go `Listen`: dispatches on the address scheme.
///
/// Go threads ctx through `ListenConfig.Listen` (DNS-resolution cancellation);
/// neither the tokio binds nor the sync unix reclamation consume it — the
/// parameter is kept for API parity (same convention as the ctx-free store
/// methods in `session_manager`).
pub async fn listen(ctx: &Context, addr: &str) -> Result<Listener> {
    #[cfg(unix)]
    if let Some(path) = addr.strip_prefix("unix://") {
        return listen_unix(ctx, path);
    }

    if let Some(path) = addr.strip_prefix("npipe://") {
        return listen_named_pipe(path);
    }

    if let Some(raw) = addr.strip_prefix("fd://") {
        return listen_fd(raw);
    }

    // Go hands a bare address straight to net.Listen("tcp", …) and rejects
    // the "tcp://" scheme as an invalid address; ruagent accepts the explicit
    // scheme (coordinator design for this port).
    listen_tcp(ctx, addr.strip_prefix("tcp://").unwrap_or(addr))
        .await
        .map(Listener::Tcp)
}

/// Go `listenFD`: adopts an inherited listening descriptor (socket
/// activation). Go's `net.FileListener` duplicates the descriptor and
/// `listen.go` closes its own copy (`os.File` has no detach); Rust's
/// [`FromRawFd`] adopts directly, so the returned listener owns the inherited
/// descriptor and callers must not close it separately.
fn listen_fd(raw: &str) -> Result<Listener> {
    let fd: i32 = raw
        .parse()
        .map_err(|e| anyhow!("invalid file descriptor {raw:?}: {e}"))?;
    if fd < 3 {
        return Err(anyhow!(
            "invalid file descriptor {fd}: must be > 2 (0-2 are stdin/stdout/stderr)"
        ));
    }
    adopt_fd(fd)
}

/// Go `net.FileListener` + adoption: validate the descriptor (SO_TYPE must be
/// SOCK_STREAM), dispatch on the address family, then adopt it. The
/// read-only probes run before adoption, so an invalid or non-socket
/// descriptor fails without taking ownership.
#[cfg(unix)]
fn adopt_fd(fd: i32) -> Result<Listener> {
    let family = probe_socket_family(fd)
        .map_err(|e| anyhow!("file descriptor {fd} is not a listener: {e}"))?;
    match family {
        libc::AF_INET | libc::AF_INET6 => {
            // SAFETY: fd was probed above as a live SOCK_STREAM socket;
            // ownership transfers to the listener. If a step below fails, the
            // intermediate's drop closes the descriptor (Go closes its dup on
            // the same paths).
            let tcp = unsafe { std::net::TcpListener::from_raw_fd(fd) };
            // Go's dupFileSocket sets O_NONBLOCK on the adopted descriptor
            // (net/file_unix.go); tokio rejects blocking descriptors at
            // registration, and an inherited fd may be blocking.
            tcp.set_nonblocking(true)
                .map_err(|e| anyhow!("file descriptor {fd} is not a listener: {e}"))?;
            TcpListener::from_std(tcp)
                .context("registering the inherited descriptor with the tokio runtime")
                .map(Listener::Tcp)
        }
        libc::AF_UNIX => {
            // SAFETY: as above for an AF_UNIX descriptor.
            let unix = unsafe { std::os::unix::net::UnixListener::from_raw_fd(fd) };
            unix.set_nonblocking(true)
                .map_err(|e| anyhow!("file descriptor {fd} is not a listener: {e}"))?;
            UnixListener::from_std(unix)
                .context("registering the inherited descriptor with the tokio runtime")
                .map(Listener::Unix)
        }
        other => Err(anyhow!(
            "file descriptor {fd} is not a listener: unsupported address family {other}"
        )),
    }
}

/// Windows descriptor adoption (Go's `net.FileListener` works there too) is
/// deferred with the named pipes: std exposes no public raw-socket →
/// listener constructor.
#[cfg(not(unix))]
fn adopt_fd(fd: i32) -> Result<Listener> {
    let _ = fd;
    Err(anyhow!(
        "fd listening is not supported on {}",
        std::env::consts::OS
    ))
}

/// Read-only validation probes mirroring `net.FileListener`'s internals:
/// `getsockopt(SO_TYPE)` must report SOCK_STREAM, then `getsockname` reports
/// the address family [`adopt_fd`] dispatches on. Never transfers descriptor
/// ownership.
#[cfg(unix)]
fn probe_socket_family(fd: i32) -> io::Result<i32> {
    let mut sock_type: libc::c_int = 0;
    let mut sock_type_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: pointers to initialized locals; the kernel only reads fd.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            &mut sock_type as *mut libc::c_int as *mut libc::c_void,
            &mut sock_type_len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if sock_type != libc::SOCK_STREAM {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "protocol type not supported",
        ));
    }

    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut storage_len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: pointer to initialized storage; getsockname writes the address
    // before it is read back.
    let rc = unsafe {
        libc::getsockname(
            fd,
            &mut storage as *mut libc::sockaddr_storage as *mut libc::sockaddr,
            &mut storage_len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(storage.ss_family as i32)
}

/// Go `listenNamedPipe` (`listen_unix.go` on non-Windows, `listen_windows.go`
/// via `winio.ListenPipe` on Windows).
fn listen_named_pipe(_path: &str) -> Result<Listener> {
    #[cfg(not(windows))]
    {
        // Go listen_unix.go: named pipes are Windows-only.
        Err(anyhow!(
            "named pipes not supported on {}",
            std::env::consts::OS
        ))
    }
    #[cfg(windows)]
    {
        // Go listen_windows.go returns an Accept()-style listener; tokio's
        // named-pipe server is a single connected handle (ConnectNamedPipe on
        // the server itself) with no drop-in equivalent, so the Windows
        // slice is deferred (see docs/port/server.md deviations).
        Err(anyhow!("named pipe listening is not ported yet on windows"))
    }
}

/// Go `listenTCP`.
async fn listen_tcp(_ctx: &Context, addr: &str) -> Result<TcpListener> {
    Ok(TcpListener::bind(addr).await?)
}

/// Go `unixSocketListenMu`: keeps cooperating starts from observing the path
/// between reclamation and bind.
#[cfg(unix)]
static UNIX_SOCKET_LISTEN_MU: Mutex<()> = Mutex::new(());

/// Go `listenUnix`: creates the parent directory, then reclaims and binds.
#[cfg(unix)]
fn listen_unix(_ctx: &Context, path: &str) -> Result<Listener> {
    let path = Path::new(path);
    // Go os.MkdirAll(dir, 0o755): socket access is gated by the socket file's
    // permissions, not the directory's (Go's nolint:gosec note).
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("creating unix socket directory {}", dir.display()))?;
    }
    listen_unix_socket(path).map(Listener::Unix)
}

/// Go `listenUnixSocket`.
#[cfg(unix)]
fn listen_unix_socket(path: &Path) -> Result<UnixListener> {
    // The critical section is pure synchronous file I/O, so a std mutex
    // suffices — the same discipline as Go's sync.Mutex (nothing awaits
    // inside it).
    let _guard = UNIX_SOCKET_LISTEN_MU
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    prepare_unix_socket(path, dial_unix_socket, rename_unix_socket)?;

    // Go: net.ListenConfig.Listen(ctx, "unix", path) — bind without unlink;
    // the reclamation above already reclaimed any stale entry.
    Ok(UnixListener::bind(path)?)
}

/// Go `prepareUnixSocket`. The injected `dial`/`rename` closures mirror Go's
/// `unixSocketDialer`/`unixSocketRenamer` function parameters so tests can
/// simulate a noncooperating process replacing the path mid-check.
///
/// Go's note: portable pathname operations cannot exclude a noncooperating
/// process from replacing this entry. On a detected race, restore the moved
/// entry without clobbering the path; the rename can still make the path
/// briefly absent.
#[cfg(unix)]
fn prepare_unix_socket<D, R>(path: &Path, dial: D, rename: R) -> Result<()>
where
    D: Fn(&Path) -> io::Result<()>,
    R: Fn(&Path, &Path) -> io::Result<std::fs::Metadata>,
{
    // Go os.Lstat; a missing path is the common fresh-start case.
    let info = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(anyhow!("inspecting unix socket {path:?}: {e}")),
        Ok(info) => info,
    };
    // Go info.Mode()&os.ModeSocket == 0: never touch regular files, symlinks,
    // directories, …
    if !is_socket(&info) {
        return Err(anyhow!("refusing to replace non-socket path {path:?}"));
    }

    // A successful probe means a live listener owns the path: keep it.
    match dial(path) {
        Ok(()) => return Err(anyhow!("unix socket {path:?} is already in use")),
        Err(e) if !is_connection_refused(&e) => {
            return Err(anyhow!("checking unix socket {path:?}: {e}"));
        }
        Err(_) => {} // Stale socket: reclaim below.
    }

    // Go os.MkdirTemp(dir, ".docker-agent-stale-socket-"): the stale socket
    // is moved to <quarantine>/socket.
    let quarantine_dir = make_quarantine_dir(&socket_parent(path))
        .map_err(|e| anyhow!("creating unix socket quarantine: {e}"))?;
    let quarantined = quarantine_dir.join("socket");
    let current = match rename(path, &quarantined) {
        Ok(info) => info,
        Err(e) => {
            // Go joins the rename error with the cleanup error via
            // errors.Join; anyhow has no joined error, and the quarantine
            // dir is still empty at this point, so the cleanup outcome is
            // dropped.
            let _ = std::fs::remove_dir(&quarantine_dir);
            return Err(anyhow!("quarantining stale unix socket {path:?}: {e}"));
        }
    };

    if !same_file(&info, &current) {
        // A noncooperating process can replace the path between inspection
        // and rename. Restore its entry without overwriting anything created
        // since.
        if let Err(e) = restore_quarantined_socket(path, &quarantined) {
            return Err(anyhow!(
                "unix socket {path:?} changed while checking it: {e}"
            ));
        }
        if let Err(e) = std::fs::remove_dir(&quarantine_dir) {
            return Err(anyhow!(
                "unix socket {path:?} changed while checking it; replacement restored but removing quarantine directory: {e}"
            ));
        }
        return Err(anyhow!(
            "unix socket {path:?} changed while checking it; replacement restored"
        ));
    }

    // The quarantined entry is the stale socket that was inspected: unlink it
    // and the quarantine dir, then the fresh bind below takes the path.
    std::fs::remove_file(&quarantined).map_err(|e| {
        anyhow!("removing stale unix socket {path:?} preserved at {quarantined:?}: {e}")
    })?;
    std::fs::remove_dir(&quarantine_dir)
        .map_err(|e| anyhow!("removing unix socket quarantine {quarantine_dir:?}: {e}"))?;
    Ok(())
}

/// Go `os.Link(quarantined, path)` + cleanup: hard-link the quarantined entry
/// back onto the public path (failing if a new entry is there — never
/// clobbering), then unlink the quarantine copy.
#[cfg(unix)]
fn restore_quarantined_socket(path: &Path, quarantined: &Path) -> Result<()> {
    std::fs::hard_link(quarantined, path).map_err(|e| {
        anyhow!(
            "replacement preserved at {quarantined:?} (public path left unchanged): {e}"
        )
    })?;
    std::fs::remove_file(quarantined).map_err(|e| {
        anyhow!(
            "replacement restored at {path:?} but also preserved at {quarantined:?}: {e}"
        )
    })?;
    Ok(())
}

/// Go `dialUnixSocket`: probe-connect and immediately close (dropping the
/// stream closes it, like Go's ignored `conn.Close()`).
#[cfg(unix)]
fn dial_unix_socket(path: &Path) -> io::Result<()> {
    std::os::unix::net::UnixStream::connect(path).map(|_| ())
}

/// Go `renameUnixSocket`: `os.Rename` + `os.Lstat` of the new path.
#[cfg(unix)]
fn rename_unix_socket(old_path: &Path, new_path: &Path) -> io::Result<std::fs::Metadata> {
    std::fs::rename(old_path, new_path)?;
    std::fs::symlink_metadata(new_path)
}

/// Go `filepath.Dir(path)` as the quarantine parent.
#[cfg(unix)]
fn socket_parent(path: &Path) -> PathBuf {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Go `os.MkdirTemp`: exclusive create with a unique suffix. std has no
/// MkdirTemp and `tempfile` is a dev-dependency, so a nanosecond timestamp +
/// atomic counter name retries on AlreadyExists (create_dir is exclusive, so
/// a collision retries instead of clobbering).
#[cfg(unix)]
fn make_quarantine_dir(parent: &Path) -> io::Result<PathBuf> {
    static ATOM: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut last = None;
    for attempt in 0..32u32 {
        let unique = ATOM.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!(
            ".ruagent-stale-socket-{nanos:016x}-{unique:04x}-{attempt:02x}"
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) => {
                if e.kind() != io::ErrorKind::AlreadyExists {
                    return Err(e);
                }
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| {
        io::Error::other("unix socket quarantine creation failed")
    }))
}

/// Go `info.Mode()&os.ModeSocket != 0`.
#[cfg(unix)]
fn is_socket(info: &std::fs::Metadata) -> bool {
    info.mode() & libc::S_IFMT as u32 == libc::S_IFSOCK as u32
}

/// Go `os.SameFile`: same device and inode.
#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// Go `isConnectionRefused` (`listen_unix.go`: `syscall.ECONNREFUSED`;
/// `listen_windows.go`: `windows.WSAECONNREFUSED`): std maps both errnos to
/// [`io::ErrorKind::ConnectionRefused`], so the probe is platform-neutral.
#[cfg(unix)]
fn is_connection_refused(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::ConnectionRefused)
}

#[cfg(test)]
#[path = "listen_tests.rs"]
mod listen_tests;
