//! Go `NewDesktopTransport` (`pkg/desktop/transport/transport.go`): requests
//! go through Docker Desktop's HTTP proxy on its unix socket (or named pipe),
//! falling back to the direct transport for 30 s when the proxy socket is
//! unreachable.
//!
//! Go reuses `net/http` with `Proxy` set and a unix-socket dialer; reqwest
//! cannot dial a proxy over a socket, so the proxy hop is spoken here with
//! hyper: absolute-form requests for `http`, a `CONNECT` tunnel plus rustls
//! for `https`. Responses stream through. Loopback hosts never use the proxy
//! (Go `ProxyFromEnvironment` semantics, also enforced upstream by
//! `DesktopAwareTransport`). Deviations: request bodies must be in memory
//! (streaming bodies go direct), and the returned `reqwest::Response`
//! carries no URL.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use ruagent_core::Context;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::backend::paths;
use super::socket::dial_unix;
use crate::httpclient::desktop_transport::{is_loopback_host, RoundTripper};
use crate::httpclient::{HttpError, HttpResult};

/// Go `proxyRetryCooldown`.
const PROXY_RETRY_COOLDOWN: Duration = Duration::from_secs(30);

/// Why a proxied request failed.
enum Failure {
    /// The proxy socket could not be used (Go `isProxySocketError`): the
    /// request may be retried direct.
    Socket(String),
    Other(HttpError),
}

// ring, the provider reqwest's `rustls-tls` uses; it is deprecated only for
// lacking post-quantum key exchange.
#[allow(deprecated)]
fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .expect("ring supports the default protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Arc::new(config)
        })
        .clone()
}

/// The proxy hop over Desktop's `httpproxy.sock`.
pub(crate) struct DesktopProxy {
    socket: String,
}

impl DesktopProxy {
    async fn send(&self, req: &reqwest::Request) -> Result<reqwest::Response, Failure> {
        let url = req.url();
        let host = url
            .host_str()
            .ok_or_else(|| Failure::Other(HttpError::Other("request URL has no host".into())))?
            .to_owned();
        let port = url.port_or_known_default().unwrap_or(80);
        let body = match req.body() {
            None => Bytes::new(),
            Some(b) => Bytes::copy_from_slice(b.as_bytes().ok_or_else(|| {
                Failure::Other(HttpError::Other(
                    "streaming request bodies are not supported through the Desktop proxy".into(),
                ))
            })?),
        };
        let conn = dial_unix(&self.socket)
            .await
            .map_err(|e| Failure::Socket(format!("dial unix {}: {e}", self.socket)))?;
        match url.scheme() {
            "http" => send_over(conn, req, url.as_str(), &host, port, body).await,
            "https" => {
                let mut conn = conn;
                connect_tunnel(&mut conn, &host, port).await?;
                let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|e| {
                    Failure::Other(HttpError::Other(format!("invalid TLS name {host:?}: {e}")))
                })?;
                let tls = tokio_rustls::TlsConnector::from(tls_config())
                    .connect(name, conn)
                    .await
                    .map_err(|e| {
                        Failure::Other(HttpError::Other(format!("tls handshake with {host}: {e}")))
                    })?;
                let mut target = url.path().to_owned();
                if let Some(q) = url.query() {
                    target.push('?');
                    target.push_str(q);
                }
                send_over(tls, req, &target, &host, port, body).await
            }
            other => Err(Failure::Other(HttpError::Other(format!(
                "unsupported scheme {other:?} for the Desktop proxy"
            )))),
        }
    }
}

/// `CONNECT host:port` through the proxy; only a 2xx opens the tunnel.
async fn connect_tunnel<C: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut C,
    host: &str,
    port: u16,
) -> Result<(), Failure> {
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let head = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    let io = |e: std::io::Error| Failure::Socket(format!("proxyconnect unix: {e}"));
    conn.write_all(head.as_bytes()).await.map_err(io)?;
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    // Byte by byte so no tunnelled bytes are consumed past the head.
    while !buf.ends_with(b"\r\n\r\n") {
        if conn.read(&mut byte).await.map_err(io)? == 0 {
            return Err(Failure::Socket(
                "proxyconnect unix: proxy closed the connection".into(),
            ));
        }
        buf.push(byte[0]);
        if buf.len() > 16 << 10 {
            return Err(Failure::Other(HttpError::Other(
                "proxy CONNECT response head too large".into(),
            )));
        }
    }
    let status_line = String::from_utf8_lossy(&buf)
        .lines()
        .next()
        .unwrap_or("")
        .to_owned();
    let ok = status_line
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .is_some_and(|c| (200..300).contains(&c));
    if ok {
        Ok(())
    } else {
        Err(Failure::Other(HttpError::Other(format!(
            "Desktop proxy refused CONNECT {authority}: {}",
            status_line
                .split_once(' ')
                .map(|(_, s)| s)
                .unwrap_or(&status_line)
        ))))
    }
}

async fn send_over<C>(
    conn: C,
    req: &reqwest::Request,
    target: &str,
    host: &str,
    port: u16,
    body: Bytes,
) -> Result<reqwest::Response, Failure>
where
    C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let other = |e: String| Failure::Other(HttpError::Other(e));
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(conn))
        .await
        .map_err(|e| Failure::Socket(format!("proxyconnect unix: {e}")))?;
    tokio::spawn(async move {
        if let Err(error) = connection.await {
            tracing::debug!(%error, "Desktop proxy connection ended");
        }
    });
    let mut builder = http::Request::builder()
        .method(req.method().clone())
        .uri(target);
    for (name, value) in req.headers() {
        builder = builder.header(name, value);
    }
    if !req.headers().contains_key(http::header::HOST) {
        let default_port = matches!((req.url().scheme(), port), ("http", 80) | ("https", 443));
        let authority = if default_port {
            host.to_owned()
        } else {
            format!("{host}:{port}")
        };
        builder = builder.header(http::header::HOST, authority);
    }
    let request = builder
        .body(Full::new(body))
        .map_err(|e| other(format!("building proxied request: {e}")))?;
    let fut = sender.send_request(request);
    let response = match req.timeout() {
        Some(t) => tokio::time::timeout(*t, fut)
            .await
            .map_err(|_| other("request timed out".into()))?,
        None => fut.await,
    }
    .map_err(|e| other(format!("request through the Desktop proxy failed: {e}")))?;
    let (parts, incoming) = response.into_parts();
    let body = reqwest::Body::wrap_stream(incoming.into_data_stream());
    Ok(reqwest::Response::from(http::Response::from_parts(
        parts, body,
    )))
}

/// Go `fallbackTransport`.
pub(crate) struct FallbackTransport {
    proxy: DesktopProxy,
    direct: Arc<dyn RoundTripper>,
    disabled_until: Mutex<Option<Instant>>,
}

impl FallbackTransport {
    pub(crate) fn new(direct: Arc<dyn RoundTripper>) -> Self {
        Self {
            proxy: DesktopProxy {
                socket: paths().proxy_socket.clone(),
            },
            direct,
            disabled_until: Mutex::new(None),
        }
    }

    /// Go `proxyEnabled`.
    fn proxy_enabled(&self) -> bool {
        let mut until = self
            .disabled_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match *until {
            Some(t) if Instant::now() < t => false,
            Some(_) => {
                *until = None;
                true
            }
            None => true,
        }
    }
}

/// Go `sanitizeForLog`: control characters stripped.
fn sanitize(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).collect()
}

#[async_trait]
impl RoundTripper for FallbackTransport {
    async fn round_trip(&self, ctx: &Context, req: reqwest::Request) -> HttpResult {
        let host = req
            .url()
            .host_str()
            .unwrap_or("")
            .trim_matches(['[', ']'])
            .to_owned();
        let streaming = req.body().is_some_and(|b| b.as_bytes().is_none());
        if !self.proxy_enabled() || is_loopback_host(&host) || streaming {
            return self.direct.round_trip(ctx, req).await;
        }
        let result = tokio::select! {
            biased;
            _ = ctx.cancelled() => return Err(HttpError::Cancelled),
            r = self.proxy.send(&req) => r,
        };
        match result {
            Ok(resp) => Ok(resp),
            Err(Failure::Other(e)) => Err(e),
            Err(Failure::Socket(err)) => {
                tracing::warn!(
                    error = %sanitize(&err),
                    url = %sanitize(&format!("{}://{}", req.url().scheme(), host)),
                    retry_after = ?PROXY_RETRY_COOLDOWN,
                    "Docker Desktop proxy unavailable, falling back to direct connection"
                );
                *self
                    .disabled_until
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) =
                    Some(Instant::now() + PROXY_RETRY_COOLDOWN);
                self.direct.round_trip(ctx, req).await
            }
        }
    }

    /// Go `DisableCompression`: the proxy hop never asks for compression.
    fn disable_compression(&self) -> bool {
        true
    }
}
