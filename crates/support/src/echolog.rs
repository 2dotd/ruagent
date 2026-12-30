//! Port of docker-agent `pkg/echolog`: request logging middleware for the
//! HTTP servers. Go wraps Echo's `RequestLoggerWithConfig`; Rust servers use
//! tower, so the same one-line-per-request log is a tower `Layer`.
//!
//! Only the URL path is logged, never the query string, which some clients
//! use to pass authentication material.

use std::fmt::Display;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use http::header::{CONTENT_LENGTH, HOST, USER_AGENT};
use http::{HeaderMap, Request, Response};
use tower_layer::Layer;
use tower_service::Service;

/// Go `RedactedRequestLogger`: compose with `router.layer(redacted_request_logger())`.
pub fn redacted_request_logger() -> RedactedRequestLoggerLayer {
    RedactedRequestLoggerLayer
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RedactedRequestLoggerLayer;

impl<S> Layer<S> for RedactedRequestLoggerLayer {
    type Service = RedactedRequestLogger<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RedactedRequestLogger { inner }
    }
}

#[derive(Clone, Debug)]
pub struct RedactedRequestLogger<S> {
    inner: S,
}

/// Request fields captured before the inner service consumes the request.
struct RequestValues {
    method: String,
    path: String,
    host: String,
    bytes_in: String,
    user_agent: String,
    remote_ip: String,
    request_id: String,
}

fn header(h: &HeaderMap, name: impl http::header::AsHeaderName) -> String {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

// Echo's default `RealIP`: first X-Forwarded-For hop, then X-Real-IP. The
// socket address is not visible to a generic tower service.
fn real_ip(h: &HeaderMap) -> String {
    let xff = header(h, "x-forwarded-for");
    if let Some(first) = xff
        .split(',')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return first.to_string();
    }
    header(h, "x-real-ip")
}

impl<ReqBody, ResBody, S> Service<Request<ReqBody>> for RedactedRequestLogger<S>
where
    S: Service<Request<ReqBody>, Response = Response<ResBody>>,
    S::Future: Send + 'static,
    S::Error: Display + Send + 'static,
    ResBody: Send + 'static,
{
    type Response = Response<ResBody>;
    type Error = S::Error;
    type Future =
        Pin<Box<dyn Future<Output = Result<Response<ResBody>, S::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        let h = req.headers();
        let v = RequestValues {
            method: req.method().to_string(),
            path: req.uri().path().to_string(),
            host: req
                .uri()
                .host()
                .map(str::to_string)
                .unwrap_or_else(|| header(h, HOST)),
            bytes_in: header(h, CONTENT_LENGTH),
            user_agent: header(h, USER_AGENT),
            remote_ip: real_ip(h),
            request_id: header(h, "x-request-id"),
        };
        let start = Instant::now();
        let fut = self.inner.call(req);
        Box::pin(async move {
            let res = fut.await;
            let latency = start.elapsed();
            match &res {
                Ok(resp) => {
                    let request_id = if v.request_id.is_empty() {
                        header(resp.headers(), "x-request-id")
                    } else {
                        v.request_id.clone()
                    };
                    let bytes_out = header(resp.headers(), CONTENT_LENGTH)
                        .parse::<i64>()
                        .unwrap_or(0);
                    log_request(
                        &v,
                        resp.status().as_u16(),
                        latency,
                        bytes_out,
                        &request_id,
                        None,
                    );
                }
                // Echo's HandleError maps an unhandled error to 500.
                Err(e) => log_request(&v, 500, latency, 0, &v.request_id, Some(&e.to_string())),
            }
            res
        })
    }
}

fn log_request(
    v: &RequestValues,
    status: u16,
    latency: Duration,
    bytes_out: i64,
    request_id: &str,
    error: Option<&str>,
) {
    macro_rules! emit {
        ($lvl:ident, $msg:literal, $err:expr) => {
            tracing::$lvl!(
                method = %v.method,
                path = %v.path,
                status,
                latency = ?latency,
                host = %v.host,
                bytes_in = %v.bytes_in,
                bytes_out,
                user_agent = %v.user_agent,
                remote_ip = %v.remote_ip,
                request_id = %request_id,
                error = $err,
                $msg
            )
        };
    }
    match error {
        None => emit!(info, "REQUEST", tracing::field::Empty),
        Some(err) => emit!(error, "REQUEST_ERROR", err),
    }
}
