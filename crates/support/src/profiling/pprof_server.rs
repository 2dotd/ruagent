//! Port of `docker-agent/pkg/profiling/pprof_server.go`.

use std::io;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// Starts an HTTP server for the `/debug/pprof/` endpoints on `addr`
/// (`StartPprofServer`). It binds the listener synchronously and returns an
/// error if the address is unavailable. The server runs in a background task
/// and shuts down when `cancel` fires. `addr` must be a TCP host:port address
/// (e.g. "127.0.0.1:6060"); prefer a loopback address over a bare port
/// (":6060"), which binds all interfaces.
///
/// Returns the bound address (useful with port 0). See the module docs: the
/// Go-runtime profiles are not available, so every request gets a 501.
pub async fn start_pprof_server(
    cancel: CancellationToken,
    addr: &str,
) -> io::Result<std::net::SocketAddr> {
    // Go accepts ":6060" as "all interfaces".
    let bind = if addr.starts_with(':') {
        format!("0.0.0.0{addr}")
    } else {
        addr.to_string()
    };
    let ln = TcpListener::bind(&bind)
        .await
        .map_err(|e| io::Error::new(e.kind(), format!("pprof: listen on {addr}: {e}")))?;
    let local = ln.local_addr()?;

    tracing::info!(addr = %local, "pprof server listening");
    if !local.ip().is_loopback() {
        tracing::warn!(
            addr = %local,
            "pprof server is listening on a non-loopback address — /debug/pprof/cmdline and heap profiles are network-reachable without authentication"
        );
    }

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                accepted = ln.accept() => match accepted {
                    Ok((conn, _)) => { tokio::spawn(serve_conn(conn)); }
                    Err(e) => tracing::warn!(error = %e, "pprof server error"),
                },
            }
        }
    });
    Ok(local)
}

/// Answers one request. The 10s header read guards against slow-loris
/// connections (Go `ReadHeaderTimeout`).
async fn serve_conn(mut conn: TcpStream) {
    let mut buf = [0u8; 4096];
    let mut head = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), async {
        while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 64 * 1024 {
            match conn.read(&mut buf).await {
                Ok(0) | Err(_) => return false,
                Ok(n) => head.extend_from_slice(&buf[..n]),
            }
        }
        true
    })
    .await;
    if !matches!(read, Ok(true)) {
        return;
    }
    let path = std::str::from_utf8(&head)
        .ok()
        .and_then(|h| h.split_whitespace().nth(1))
        .unwrap_or("");
    let (status, body) = if path.starts_with("/debug/pprof/") {
        (
            "501 Not Implemented",
            "pprof profiles are Go-runtime specific and not available in this build\n",
        )
    } else {
        ("404 Not Found", "404 page not found\n")
    };
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = conn.write_all(resp.as_bytes()).await;
    let _ = conn.shutdown().await;
}
