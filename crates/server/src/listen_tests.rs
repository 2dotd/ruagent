//! Port of `listen_test.go` (13 cases) + `listen_unix_test.go` (3 cases),
//! 1:1 — 16 Go tests.
//!
//! Go's `shortTempDir` (working around `t.TempDir()`'s long, test-name-derived
//! paths overflowing the ~104-byte unix sun_path cap on macOS) maps to
//! `tempfile::tempdir()` — tempfile's short random names already fit.
//!
//! The unix-socket cases are `cfg(unix)`-gated: Go runs them on every
//! platform (Windows 10+ emulates AF_UNIX), but tokio's `UnixListener` — and
//! therefore [`Listener::Unix`] — is unix-only here.

use std::io;
use std::time::Duration;

use pretty_assertions::assert_eq;
use ruagent_core::Context;

#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::{TcpStream, UnixStream};

use super::*;

/// Go TestListen_FD.
#[cfg(unix)]
#[tokio::test]
async fn listen_fd_adopts_inherited_descriptor() {
    let ctx = Context::background();
    let orig = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let want_addr = orig.local_addr().unwrap();
    // Go: file := orig.File() (dup) + orig.Close() + pinFDOwnership(file) +
    // runtime.GC() — the descriptor must survive until Listen adopts it and
    // nothing may close it afterwards. Rust has no finalizer to pin; `forget`
    // hands descriptor ownership to the port (which adopts via FromRawFd).
    let fd = orig.as_raw_fd();
    std::mem::forget(orig);

    let ln = listen(&ctx, &format!("fd://{fd}")).await.unwrap();
    match &ln {
        Listener::Tcp(tcp) => assert_eq!(tcp.local_addr().unwrap(), want_addr),
        #[cfg(unix)]
        Listener::Unix(_) => panic!("expected the inherited tcp listener"),
    }

    // Go: SetDeadline(now+5s), then a 5s-bounded dial + Accept.
    let client = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(want_addr))
        .await
        .unwrap()
        .unwrap();
    let conn = tokio::time::timeout(Duration::from_secs(5), ln.accept())
        .await
        .unwrap()
        .unwrap();
    drop(client);
    drop(conn); // Go conn.Close()
    // Go defer ln.Close(): dropping the listener closes the adopted descriptor.
}

/// Go TestListen_FD_InvalidNumber.
#[tokio::test]
async fn listen_fd_rejects_invalid_number() {
    let err = listen(&Context::background(), "fd://notanumber")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("invalid file descriptor"),
        "unexpected error: {err}"
    );
}

/// Go TestListen_FD_NegativeNumber.
#[tokio::test]
async fn listen_fd_rejects_negative_number() {
    let err = listen(&Context::background(), "fd://-1").await.unwrap_err();
    assert!(err.to_string().contains("must be > 2"), "unexpected error: {err}");
}

/// Go TestListen_FD_ReservedDescriptors.
#[tokio::test]
async fn listen_fd_rejects_reserved_descriptors() {
    for fd in ["0", "1", "2"] {
        let err = listen(&Context::background(), &format!("fd://{fd}"))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("must be > 2"),
            "fd {fd}: unexpected error: {err}"
        );
    }
}

/// Go TestListen_FD_InvalidDescriptor.
#[cfg(unix)]
#[tokio::test]
async fn listen_fd_rejects_invalid_descriptor() {
    // Use a very high fd number that's unlikely to exist
    let err = listen(&Context::background(), "fd://999999")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("file descriptor 999999"),
        "unexpected error: {err}"
    );
}

/// Go TestListen_TCP_IPv4: verifies that the default TCP listener binds to an
/// IPv4 loopback address.
#[tokio::test]
async fn listen_tcp_binds_ipv4() {
    let ln = listen(&Context::background(), "127.0.0.1:0").await.unwrap();
    match &ln {
        Listener::Tcp(tcp) => {
            let addr = tcp.local_addr().unwrap();
            assert!(addr.is_ipv4(), "expected IPv4, got {addr}");
        }
        #[cfg(unix)]
        Listener::Unix(_) => panic!("expected tcp"),
    }
}

/// Go TestListen_TCP_IPv6: verifies that an IPv6 loopback bind succeeds.
#[tokio::test]
async fn listen_tcp_binds_ipv6() {
    // Probe whether the host actually has IPv6 before asserting.
    if tokio::net::TcpListener::bind("[::1]:0").await.is_err() {
        eprintln!("skipping: host does not support IPv6 loopback");
        return;
    }

    let ln = listen(&Context::background(), "[::1]:0").await.unwrap();
    match &ln {
        Listener::Tcp(tcp) => {
            let addr = tcp.local_addr().unwrap();
            // Go asserts IP.IsLoopback(); the probe pins the literal address.
            assert!(
                matches!(addr.ip(), std::net::IpAddr::V6(v6) if v6 == std::net::Ipv6Addr::LOCALHOST),
                "expected loopback, got {addr}"
            );
            assert!(!addr.is_ipv4(), "expected an IPv6-only address, got {addr}");
        }
        #[cfg(unix)]
        Listener::Unix(_) => panic!("expected tcp"),
    }
}

/// Go TestListen_Unix: verifies that the listener accepts a unix:// socket
/// path, creates the parent directory and a usable socket, and serves HTTP
/// over it.
#[cfg(unix)]
#[tokio::test]
async fn listen_unix_serves_http() {
    let ctx = Context::background();
    let dir = tempfile::tempdir().unwrap();
    // Nest under a not-yet-existing dir to exercise MkdirAll.
    let sock_path = dir.path().join("run").join("a.sock");

    let ln = listen(&ctx, &format!("unix://{}", sock_path.display()))
        .await
        .unwrap();
    assert_eq!(ln.network(), "unix");
    assert!(sock_path.exists(), "socket file should exist");

    // Go serves through net/http on the accepted listener; this crate has no
    // HTTP client dependency, so the round trip is a hand-rolled HTTP/1.1
    // exchange — the same property: the socket carries a full request and
    // response.
    let server = tokio::spawn(async move {
        let conn = ln.accept().await.unwrap();
        let Conn::Unix(mut stream) = conn else {
            panic!("expected a unix connection");
        };
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request).await;
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\nconnection: close\r\n\r\npong")
            .await
            .unwrap();
    });

    let client = UnixStream::connect(&sock_path).await.unwrap();
    let (mut reader, mut writer) = client.into_split();
    writer
        .write_all(b"GET /ping HTTP/1.1\r\nhost: unix\r\n\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    reader.read_to_end(&mut response).await.unwrap();
    // Go asserts the response body; split at the head/body boundary.
    let head_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response head")
        + 4;
    assert_eq!(&response[head_end..], b"pong");

    server.await.unwrap();
}

/// Go TestListen_Unix_ReplacesStaleSocket.
#[cfg(unix)]
#[tokio::test]
async fn listen_unix_replaces_stale_socket() {
    let ctx = Context::background();
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("a.sock");

    let ln1 = listen(&ctx, &format!("unix://{}", sock_path.display()))
        .await
        .unwrap();
    drop(ln1); // Go ln1.Close(): the socket file lingers (listeners never unlink).

    // The socket file lingers after close; a fresh Listen must reclaim it.
    let ln2 = listen(&ctx, &format!("unix://{}", sock_path.display()))
        .await
        .unwrap();
    assert_eq!(ln2.network(), "unix");
    drop(ln2);
}

/// Go TestListen_Unix_PreservesRegularFile.
#[cfg(unix)]
#[tokio::test]
async fn listen_unix_preserves_regular_file() {
    let ctx = Context::background();
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("a.sock");
    let original = b"keep me";
    std::fs::write(&sock_path, original).unwrap();

    let err = listen(&ctx, &format!("unix://{}", sock_path.display()))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("refusing to replace non-socket path"),
        "unexpected error: {err}"
    );

    let got = std::fs::read(&sock_path).unwrap();
    assert_eq!(got, original);
}

/// Go TestListen_Unix_RejectsSymlink.
#[cfg(unix)]
#[tokio::test]
async fn listen_unix_rejects_symlink() {
    let ctx = Context::background();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let sock_path = dir.path().join("a.sock");
    std::fs::write(&target, b"keep me").unwrap();
    std::os::unix::fs::symlink(&target, &sock_path).unwrap();

    let err = listen(&ctx, &format!("unix://{}", sock_path.display()))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("refusing to replace non-socket path"),
        "unexpected error: {err}"
    );

    let info = std::fs::symlink_metadata(&sock_path).unwrap();
    assert_eq!(
        info.mode() & libc::S_IFMT as u32,
        libc::S_IFLNK as u32,
        "the symlink must remain in place"
    );
}

/// Go TestListen_Unix_DoesNotUnlinkLiveSocket.
#[cfg(unix)]
#[tokio::test]
async fn listen_unix_does_not_unlink_live_socket() {
    let ctx = Context::background();
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("a.sock");

    let ln = listen(&ctx, &format!("unix://{}", sock_path.display()))
        .await
        .unwrap();

    let err = listen(&ctx, &format!("unix://{}", sock_path.display()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("already in use"), "unexpected error: {err}");

    // The live socket is still dialable.
    let conn = UnixStream::connect(&sock_path).await.unwrap();
    drop(conn);
    drop(ln);
}

/// Go TestListen_Unix_SerializesConcurrentStarts.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn listen_unix_serializes_concurrent_starts() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("a.sock");
    const STARTS: usize = 8;

    let mut tasks = Vec::with_capacity(STARTS);
    for _ in 0..STARTS {
        let sock_path = sock_path.clone();
        tasks.push(tokio::spawn(async move {
            listen(&Context::background(), &format!("unix://{}", sock_path.display())).await
        }));
    }

    // Go's t.Cleanup closes the successful listeners; dropping the vec does
    // the same at scope end.
    let mut successful = Vec::new();
    let mut errs = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(ln) => successful.push(ln),
            Err(_) => errs += 1,
        }
    }
    assert_eq!(successful.len(), 1);
    assert_eq!(errs, STARTS - 1);

    // The winner's socket is live and dialable.
    let conn = UnixStream::connect(&sock_path).await.unwrap();
    drop(conn);
    drop(successful);
}

/// Go TestIsConnectionRefused_Unix.
#[cfg(unix)]
#[test]
fn is_connection_refused_unix() {
    assert!(is_connection_refused(&io::Error::from_raw_os_error(libc::ECONNREFUSED)));
    assert!(!is_connection_refused(&io::Error::from_raw_os_error(libc::ECONNRESET)));
}

/// Go TestPrepareUnixSocket_RestoresLiveReplacement.
#[cfg(unix)]
#[tokio::test]
async fn prepare_unix_socket_restores_live_replacement() {
    let ctx = Context::background();
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("a.sock");
    let stale = listen(&ctx, &format!("unix://{}", sock_path.display()))
        .await
        .unwrap();
    let stale_info = std::fs::symlink_metadata(&sock_path).unwrap();
    let stale_identity = (stale_info.dev(), stale_info.ino());

    let replacement_path = dir.path().join("replacement");
    let original_path = dir.path().join("original");
    // Keeps the replacement listener alive for the reachability assertion
    // (Go's captured `replacement` variable + t.Cleanup(Close)).
    let replacement = std::sync::Arc::new(std::sync::Mutex::new(
        None::<std::os::unix::net::UnixListener>,
    ));
    let slot = replacement.clone();
    let err = prepare_unix_socket(
        &sock_path,
        |_path| Err(io::Error::from_raw_os_error(libc::ECONNREFUSED)),
        move |old_path, quarantined| {
            // Simulate the noncooperating process: the stale entry is moved
            // aside and a fresh socket takes the public path; the fresh one
            // is what lands in the quarantine.
            let live = std::os::unix::net::UnixListener::bind(&replacement_path).unwrap();
            let info = std::fs::symlink_metadata(&replacement_path).unwrap();
            assert_ne!(
                (info.dev(), info.ino()),
                stale_identity,
                "replacement must have a distinct inode"
            );
            std::fs::rename(old_path, &original_path).unwrap();
            std::fs::rename(&replacement_path, quarantined).unwrap();
            *slot.lock().unwrap() = Some(live);
            Ok(info)
        },
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("changed while checking it; replacement restored"),
        "unexpected error: {err}"
    );

    // The live replacement must remain reachable at its public path.
    let conn = std::os::unix::net::UnixStream::connect(&sock_path)
        .expect("the live replacement must remain reachable at its public path");
    drop(conn);

    // Quarantine artifacts are cleaned up (Go globs .docker-agent-stale-socket-*).
    let artifacts: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".ruagent-stale-socket-"))
        .collect();
    assert!(artifacts.is_empty(), "quarantine artifacts left: {artifacts:?}");

    drop(stale); // Go defer stale.Close()
    drop(replacement.lock().unwrap().take()); // Go t.Cleanup(replacement.Close)
}

/// Go TestRestoreQuarantinedSocket_DoesNotClobberPublicPath.
#[cfg(unix)]
#[test]
fn restore_quarantined_socket_does_not_clobber_public_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sock");
    let quarantined = dir.path().join("quarantined");
    std::fs::write(&path, b"new entry").unwrap();
    std::fs::write(&quarantined, b"preserved entry").unwrap();

    let err = restore_quarantined_socket(&path, &quarantined).unwrap_err();
    assert!(
        err.to_string().contains("public path left unchanged"),
        "unexpected error: {err}"
    );

    let data = std::fs::read(&path).unwrap();
    assert_eq!(data, b"new entry");
    let data = std::fs::read(&quarantined).unwrap();
    assert_eq!(data, b"preserved entry");
}
