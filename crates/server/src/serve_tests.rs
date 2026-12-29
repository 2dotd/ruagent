//! Ports of the Go `Serve` tests: `security_test.go`'s
//! TestServerTCPHost (:153), TestServerRefusesUnauthenticatedNonLocalListener
//! (:191), TestServerLocalSocketHost (:220), TestServerInheritedListenerAuth
//! (:247), plus Rust-only cancellation cases.
//!
//! Test-harness deviations (docs/port/server.md §5):
//! - Go's non-local-listener cases bind `0.0.0.0:0`; the port's test rule is
//!   127.0.0.1-only, so those rejections drive `check_listener_auth` (the
//!   seam `Serve` validates through) with a constructed `ListenerAddr`
//!   instead of a real wildcard bind.
//! - Go's `TestServerPreservesServingContext` (server_test.go:623) pins
//!   `http.Server.BaseContext` (the serving context visible inside handlers).
//!   ruagent handlers take no request context — they call the manager with
//!   `Context::background()` (the `wire`/`routes` convention) — so there is
//!   nothing to pin; the case is documented, not ported.
//! - Real-socket HTTP: Go uses net/http clients; the ports hand-roll the
//!   HTTP/1.1 exchange over `TcpStream`/`UnixStream` (the crate has no HTTP
//!   client dependency — same approach as `listen_tests`' TestListen_Unix).
//! - Go's `NewWithManager(nil, token)` needs no manager for the liveness
//!   route; the Rust `Server` requires one, so the tests build a manager over
//!   an empty in-memory store (the ping route never touches it).

use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use pretty_assertions::assert_eq;
use ruagent_configload::config::{RuntimeConfig, Sources};
use ruagent_core::Context;
use ruagent_runtime::session::store::InMemorySessionStore;
use ruagent_support::httpsec::ListenerAddr;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;

use super::{check_listener_auth, Server};
use crate::listen::{listen, Listener};
use crate::session_manager::{new_session_manager, SessionManager};

/// An empty manager — Go's `NewWithManager(nil, …)` fixture: the liveness
/// route never reads it.
async fn test_manager() -> Arc<SessionManager> {
    new_session_manager(
        &Context::background(),
        Sources::new(),
        Arc::new(InMemorySessionStore::new()),
        Duration::from_secs(0),
        RuntimeConfig::default(),
        Vec::new(),
    )
    .await
}

/// Hand-rolled HTTP/1.1 GET of `/api/ping`; returns the response status code.
async fn http_get_status<S>(mut stream: S, host: &str, extra_headers: &[String]) -> u16
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut req = format!("GET /api/ping HTTP/1.1\r\nHost: {host}\r\n");
    for header in extra_headers {
        req.push_str(header);
        req.push_str("\r\n");
    }
    req.push_str("Connection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let text = String::from_utf8_lossy(&resp);
    let status_line = text.lines().next().expect("response has a status line");
    status_line
        .split_whitespace()
        .nth(1)
        .unwrap_or_else(|| panic!("malformed status line: {status_line}"))
        .parse()
        .unwrap()
}

/// Go's test cleanup (`ln.Close()` + `<-done`): cancelling the serving
/// context is the graceful equivalent, and `Serve` must return `Ok` (Go
/// swallows the close error once `ctx.Err() != nil`).
async fn shutdown(handle: tokio::task::JoinHandle<()>) {
    handle.await.unwrap();
}

/// Go TestServerTCPHost (security_test.go:153): the Host header decides
/// access on a TCP listener — loopback hosts always pass; the rest pass only
/// with a bearer token (the LoopbackHost guard is active without one).
#[tokio::test]
async fn serve_tcp_host() {
    for token in ["", "secret"] {
        let ctx = Context::background();
        let ln = listen(&ctx, "127.0.0.1:0").await.unwrap();
        let ListenerAddr::Tcp(socket) = ln.listener_addr().unwrap() else {
            panic!("expected a TCP listener")
        };
        let srv = Server::new_with_manager(test_manager().await, token.to_string());
        let task_ctx = ctx.child();
        let handle = tokio::spawn(async move {
            srv.serve(&task_ctx, ln).await.unwrap();
        });

        for host in [
            "127.0.0.1:8080",
            "localhost:8080",
            "[::1]:8080",
            "rebind.attacker.example:8080",
            "_",
            "agent",
        ] {
            let stream = TcpStream::connect(socket).await.unwrap();
            let headers = vec![
                format!("Origin: http://{host}"),
                "Sec-Fetch-Site: same-origin".to_string(),
                // Go sends the header unconditionally, empty token included.
                format!("Authorization: Bearer {token}"),
            ];
            let status = http_get_status(stream, host, &headers).await;
            let want = if token.is_empty()
                && matches!(host, "rebind.attacker.example:8080" | "_" | "agent")
            {
                403
            } else {
                200
            };
            assert_eq!(want, status, "host {host}, token {token:?}");
        }

        ctx.cancel.cancel();
        shutdown(handle).await;
    }
}

/// Go TestServerRefusesUnauthenticatedNonLocalListener
/// (security_test.go:191). Deviation: Go binds `0.0.0.0:0` and drives the
/// real `Serve`; the port's 127.0.0.1-only test rule forces the same
/// rejection through `Serve`'s address-check seam with a constructed address.
#[test]
fn serve_refuses_unauthenticated_non_local_listener() {
    let wildcard = ListenerAddr::Tcp(SocketAddr::V4(SocketAddrV4::new(
        std::net::Ipv4Addr::UNSPECIFIED,
        0,
    )));
    let err = check_listener_auth(&wildcard, "").unwrap_err();
    assert!(err.to_string().contains("require --auth-token"), "{err}");
    // A token lifts the restriction (the loopback/unix passes are pinned by
    // httpsec's own TestValidateListenerAuth matrix).
    check_listener_auth(&wildcard, "secret").unwrap();
    check_listener_auth(
        &ListenerAddr::Unix(std::env::temp_dir().join("api.sock")),
        "",
    )
    .unwrap();
}

/// Go TestServerLocalSocketHost (security_test.go:220): unix-socket clients
/// may use synthetic Host names — the LoopbackHost guard does not apply.
#[cfg(unix)]
#[tokio::test]
async fn serve_local_socket_host() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("api.sock");
    let ctx = Context::background();
    let ln = listen(&ctx, &format!("unix://{}", socket_path.display()))
        .await
        .unwrap();
    let srv = Server::new_with_manager(test_manager().await, String::new());
    let task_ctx = ctx.child();
    let handle = tokio::spawn(async move {
        srv.serve(&task_ctx, ln).await.unwrap();
    });

    // Go's client dials the socket and sends the synthetic Host verbatim;
    // no Origin/Sec-Fetch headers (a local client, GET).
    for host in ["_", "agent"] {
        let stream = UnixStream::connect(&socket_path).await.unwrap();
        let status = http_get_status(stream, host, &[]).await;
        assert_eq!(200, status, "host {host}");
    }

    ctx.cancel.cancel();
    shutdown(handle).await;
}

/// Go TestServerInheritedListenerAuth (security_test.go:247), loopback arm:
/// an fd-adopted listener keeps the bound address, so the auth check sees
/// the real bind and the LoopbackHost guard still rejects rebinding hosts.
/// The `0.0.0.0:0` arm binds a wildcard address — its rejection is pinned by
/// `serve_refuses_unauthenticated_non_local_listener` (deviation above).
#[cfg(unix)]
#[tokio::test]
async fn serve_inherited_listener_auth_loopback() {
    use std::os::fd::AsRawFd;

    let ctx = Context::background();
    let original = listen(&ctx, "127.0.0.1:0").await.unwrap();
    let want_addr = original.listener_addr().unwrap();
    let std_listener = match original {
        Listener::Tcp(l) => l.into_std().unwrap(),
        Listener::Unix(_) => panic!("expected a TCP listener"),
    };
    // Go: file := orig.File() (dup) + orig.Close() + pinFDOwnership(file).
    // `try_clone` dups the descriptor; `forget` stands in for the finalizer
    // pin (listen_tests.rs does the same for TestListen_FD).
    let dup = std_listener.try_clone().unwrap();
    let fd = dup.as_raw_fd();
    std::mem::forget(dup);
    drop(std_listener); // Go: original.Close()

    let ln = listen(&ctx, &format!("fd://{fd}")).await.unwrap();
    assert_eq!(want_addr, ln.listener_addr().unwrap());

    let srv = Server::new_with_manager(test_manager().await, String::new());
    let task_ctx = ctx.child();
    let handle = tokio::spawn(async move {
        srv.serve(&task_ctx, ln).await.unwrap();
    });

    let ListenerAddr::Tcp(socket) = want_addr else {
        panic!("expected a TCP listener")
    };
    let stream = TcpStream::connect(socket).await.unwrap();
    let status = http_get_status(stream, "rebind.attacker.example", &[]).await;
    assert_eq!(403, status);

    ctx.cancel.cancel();
    shutdown(handle).await;
}

/// Rust-only: `Serve` returns `Ok` when the serving context is cancelled
/// before any request arrives (Go's `Serve` blocks on the listener until the
/// caller closes it; the graceful shutdown is the ruagent shape — and the
/// cancelled-context error swallowing is pinned here).
#[tokio::test]
async fn serve_returns_ok_on_immediate_cancel() {
    let ctx = Context::background();
    let ln = listen(&ctx, "127.0.0.1:0").await.unwrap();
    let srv = Server::new_with_manager(test_manager().await, String::new());
    let task_ctx = ctx.child();
    let handle = tokio::spawn(async move {
        srv.serve(&task_ctx, ln).await.unwrap();
    });
    ctx.cancel.cancel();
    shutdown(handle).await;
}
