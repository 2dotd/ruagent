//! Port of `pkg/tools/mcp/session_remote.go`: the owned, public-network-only
//! streamable-HTTP MCP client (`sessionRemoteClient`, lines 32-190), its
//! streamable-HTTP request wrapper (`sessionRemoteHTTP`, lines 208-261) and
//! its error sanitizer (`sessionRemoteError`, lines 191-206).
//!
//! Deviations:
//! - Go intercepts at the `http.RoundTripper` level with the caller's
//!   context riding on `*http.Request`; reqwest requests carry no context,
//!   so the session context drives cancellation (one child per request,
//!   mirroring Go's `context.AfterFunc(h.ctx, cancel)` link).
//! - Go requires an explicit `Body.Close`; the wrapper also finishes on
//!   drop (RAII net so `wait` cannot hang on a forgotten body).
//! - `sessionRemoteError`'s `jsonrpc.CodeMethodNotFound` branch belongs to
//!   the toolset layer and lands with it in a later slice.
//! - Go's legacy `"sse"` transport has no rmcp 3 client; only `"streamable"`
//!   is accepted and anything else returns Go's raw
//!   `"unsupported session MCP transport"` (session_remote.go:76).
//! - Go guards private addresses at dial time (`TransportForAllowPrivateIPs`);
//!   this port adds a pre-dial literal/localhost check plus the SSRF DNS
//!   resolver on the per-connection client (see [`oauth_http`]).
//! - `forceClose`'s events/skills/tasks teardown has no counterpart here (those
//!   extensions are not ported); it cancels the connection lifetime and closes
//!   the session only.

use std::any::Any;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{BoxStream, StreamExt};
use futures::Stream;
use http::header::{ACCEPT, RETRY_AFTER, WWW_AUTHENTICATE};
use http::{HeaderName, HeaderValue, StatusCode};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientJsonRpcMessage, ClientRequest, ErrorData,
    GetPromptRequestParams, GetPromptResult, InitializeResult, JsonRpcMessage, Prompt,
    ServerJsonRpcMessage, Tool,
};
use rmcp::transport::common::client_side_sse::SseRetryPolicy;
use rmcp::transport::common::http_header::{
    EVENT_STREAM_MIME_TYPE, HEADER_LAST_EVENT_ID, HEADER_MCP_PROTOCOL_VERSION, HEADER_SESSION_ID,
    JSON_MIME_TYPE,
};
use rmcp::transport::streamable_http_client::{
    AuthRequiredError, HttpStatusError, InsufficientScopeError, SseError, StreamableHttpClient,
    StreamableHttpClientTransportConfig, StreamableHttpError, StreamableHttpPostResponse,
    StreamableHttpResponseLimits,
};
use rmcp::transport::StreamableHttpClientTransport;
use ruagent_core::Context;
use ruagent_tools::capabilities::OAuthSuccessHandler;
use ruagent_tools::elicitation::ElicitationHandler;
use ruagent_tools::lifecycle;
use sse_stream::{Sse, SseStream};
use thiserror::Error;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::cancellable_parent::cancellable_parent_from_context;
use crate::client::{McpClient, NotificationHandler};
use crate::oauth_http;
use crate::remote::{is_private_ip, sanitize_remote_address};
use crate::session_client::SessionClient;

/// Maximum raw size of one SSE event (rmcp `DEFAULT_MAX_SSE_EVENT_SIZE`,
/// which is `pub(crate)`; go-sdk's `DefaultMaxEventSize` is the same 16 MiB).
const DEFAULT_MAX_SSE_EVENT_SIZE: usize = 16 * 1024 * 1024;

/// Bound on a retained `Retry-After` value (rmcp `MAX_RETRY_AFTER_BYTES`).
const MAX_RETRY_AFTER_BYTES: usize = 128;

/// Go's `MaxRetries: -1`: the SSE stream is never retried. rmcp's own
/// `NeverRetry` is `#[non_exhaustive]` (not constructible outside the crate),
/// so this implements the public [`SseRetryPolicy`] trait directly.
#[derive(Debug)]
struct NoSseRetry;

impl SseRetryPolicy for NoSseRetry {
    fn retry(&self, _current_times: usize) -> Option<Duration> {
        None
    }
}

/// Go `sessionRemoteError` (session_remote.go:191): SDK errors may embed
/// request URLs (including query credentials) as plain text, so only the
/// cancellation/deadline sentinels pass through; everything else is
/// replaced by a fixed message.
pub(crate) fn session_remote_error(err: lifecycle::Error) -> lifecycle::Error {
    if err.is(lifecycle::Sentinel::Canceled) {
        return lifecycle::Error::canceled();
    }
    if err.is(lifecycle::Sentinel::DeadlineExceeded) {
        return lifecycle::Error::sentinel(lifecycle::Sentinel::DeadlineExceeded);
    }
    lifecycle::Error::msg("client remote MCP request failed")
}

/// Go `upstream.origin` (pkg/upstream/headers.go:131): `scheme://host` with
/// the scheme/host lowercased, IPv4-mapped IPv6 literals unmapped, and
/// default ports dropped; empty when the URL has no scheme or host.
fn origin(u: &Url) -> String {
    let Some(host) = u.host_str().filter(|h| !h.is_empty()) else {
        return String::new();
    };
    let scheme = u.scheme();
    if scheme.is_empty() {
        return String::new();
    }
    let bare = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let host = match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
        Ok(ip) => ip.to_string(),
        Err(_) => bare,
    };
    let mut out = host;
    // The url crate normalizes default ports away at parse time; the filter
    // keeps Go's explicit-default re-check for any port still present.
    if let Some(port) = u.port().filter(|p| Some(*p) != u.port_or_known_default()) {
        out = if out.contains(':') {
            format!("[{out}]:{port}")
        } else {
            format!("{out}:{port}")
        };
    } else if out.contains(':') {
        out = format!("[{out}]");
    }
    format!("{scheme}://{out}")
}

/// Go `upstream.SameOrigin` (pkg/upstream/headers.go:112).
fn same_origin(endpoint: &str, target: &Url) -> bool {
    match Url::parse(endpoint) {
        Ok(base) => {
            let base_origin = origin(&base);
            !base_origin.is_empty() && base_origin == origin(target)
        }
        Err(_) => false,
    }
}

/// Go `sync.WaitGroup` over in-flight requests: `add` when a request
/// starts, `done` when it finishes, `wait` until the count drains.
#[derive(Default)]
struct WaitGroup {
    count: AtomicUsize,
    waiters: Mutex<Vec<oneshot::Sender<()>>>,
}

impl WaitGroup {
    fn add(&self) {
        self.count.fetch_add(1, Ordering::SeqCst);
    }

    fn done(&self) {
        if self.count.fetch_sub(1, Ordering::SeqCst) == 1 {
            let mut waiters = self.waiters.lock().unwrap();
            for waiter in waiters.drain(..) {
                let _ = waiter.send(());
            }
        }
    }

    async fn wait(&self) {
        let (tx, rx) = oneshot::channel();
        {
            let mut waiters = self.waiters.lock().unwrap();
            // Count and registration share the mutex `done` takes before
            // waking waiters, so no wake-up is lost.
            if self.count.load(Ordering::SeqCst) == 0 {
                return;
            }
            waiters.push(tx);
        }
        let _ = rx.await;
    }
}

/// Go's `sync.OnceFunc(finish)`: cancel the request context and decrement
/// the in-flight group, exactly once. Go's `stop()` (removing the
/// `AfterFunc` link) needs no counterpart: the child token unregisters
/// when dropped.
struct Finish {
    ctx: Context,
    group: Arc<WaitGroup>,
    ran: Arc<AtomicBool>,
}

impl Finish {
    fn run(&self) {
        if self.ran.swap(true, Ordering::SeqCst) {
            return;
        }
        self.ctx.cancel.cancel();
        self.group.done();
    }
}

impl Drop for Finish {
    /// Go's `finish` only runs from `Body.Close`, so an abandoned request
    /// (e.g. the worker's session-cleanup timeout dropping the DELETE) would
    /// wedge `wait` forever. Running it on drop keeps the RAII net total.
    fn drop(&mut self) {
        self.run();
    }
}

/// Go `sessionRemoteBody` (session_remote.go:252): the response body whose
/// completion finishes the in-flight request. Reads fail once the owning
/// context is canceled (Go surfaces the context error from `Read`).
///
/// `resp`/`finish` are `Option` so [`into_byte_stream`](Self::into_byte_stream)
/// can move them into the SSE byte stream (a `Drop` type cannot be destructured
/// otherwise). The read paths and the stream path are mutually exclusive per
/// body, so the takes never observe `None` in practice.
pub(crate) struct SessionRemoteBody {
    /// Per-request context (Go `ctx2`): cancels with the session context.
    ctx: Context,
    resp: Option<reqwest::Response>,
    finish: Option<Finish>,
}

impl std::fmt::Debug for SessionRemoteBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRemoteBody")
            .field("status", &self.resp.as_ref().map(reqwest::Response::status))
            .finish_non_exhaustive()
    }
}

impl SessionRemoteBody {
    /// Go `resp.StatusCode`.
    pub(crate) fn status(&self) -> reqwest::StatusCode {
        self.resp().status()
    }

    /// Go `resp.Header`.
    pub(crate) fn headers(&self) -> &reqwest::header::HeaderMap {
        self.resp().headers()
    }

    /// Go `response.ContentLength` (the built-in client's empty-body check).
    pub(crate) fn content_length(&self) -> Option<u64> {
        self.resp().content_length()
    }

    /// Go `io.ReadAll(response.Body)`: streams the body to completion;
    /// cancellation of the owning context fails the read.
    #[allow(dead_code)] // Go's embedded io.ReadCloser surface; exercised by tests.
    pub(crate) async fn read_all(&mut self) -> lifecycle::Result<Vec<u8>> {
        let resp = self
            .resp
            .as_mut()
            .expect("response already taken by into_byte_stream");
        let mut out: Vec<u8> = Vec::new();
        loop {
            tokio::select! {
                chunk = resp.chunk() => match chunk {
                    Ok(Some(chunk)) => out.extend_from_slice(&chunk),
                    Ok(None) => return Ok(out),
                    Err(e) => return Err(lifecycle::Error::foreign(e)),
                },
                _ = self.ctx.cancelled() => return Err(lifecycle::Error::canceled()),
            }
        }
    }

    /// [`read_all`](Self::read_all) bounded by `max_size`: a `Content-Length`
    /// hint rejects early, and the streamed read stops at the cap (rmcp's
    /// `read_bounded_body`). Oversized bodies surface
    /// [`StreamableHttpError::ResponseBodyTooLarge`]; a read failure — including
    /// cancellation of the owning context — surfaces as
    /// [`StreamableHttpError::Client`].
    pub(crate) async fn read_bounded(
        &mut self,
        max_size: usize,
    ) -> Result<Vec<u8>, StreamableHttpError<lifecycle::Error>> {
        if self
            .resp()
            .content_length()
            .is_some_and(|len| len > max_size as u64)
        {
            return Err(StreamableHttpError::ResponseBodyTooLarge { max_size });
        }
        let resp = self
            .resp
            .as_mut()
            .expect("response already taken by into_byte_stream");
        let mut out: Vec<u8> = Vec::new();
        loop {
            tokio::select! {
                chunk = resp.chunk() => match chunk {
                    Ok(Some(chunk)) => {
                        if out.len() + chunk.len() > max_size {
                            return Err(StreamableHttpError::ResponseBodyTooLarge { max_size });
                        }
                        out.extend_from_slice(&chunk);
                    }
                    Ok(None) => return Ok(out),
                    Err(e) => {
                        return Err(StreamableHttpError::Client(lifecycle::Error::foreign(e)));
                    }
                },
                _ = self.ctx.cancelled() => {
                    return Err(StreamableHttpError::Client(lifecycle::Error::canceled()));
                }
            }
        }
    }

    /// rmcp's `read_truncated_body`: read at most `max_size` bytes for a
    /// diagnostic, dropping the rest of the stream. Unlike a protocol message
    /// a diagnostic need not be complete, so the read stops as soon as the
    /// prefix is full; `Content-Length` is deliberately not consulted (an
    /// oversized declaration must not discard a useful prefix).
    pub(crate) async fn read_truncated(
        &mut self,
        max_size: usize,
    ) -> Result<Vec<u8>, StreamableHttpError<lifecycle::Error>> {
        let resp = self
            .resp
            .as_mut()
            .expect("response already taken by into_byte_stream");
        let mut out: Vec<u8> = Vec::new();
        while out.len() < max_size {
            tokio::select! {
                chunk = resp.chunk() => match chunk {
                    Ok(Some(chunk)) => {
                        let count = chunk.len().min(max_size - out.len());
                        out.extend_from_slice(&chunk[..count]);
                    }
                    Ok(None) => return Ok(out),
                    Err(e) => {
                        return Err(StreamableHttpError::Client(lifecycle::Error::foreign(e)));
                    }
                },
                _ = self.ctx.cancelled() => {
                    return Err(StreamableHttpError::Client(lifecycle::Error::canceled()));
                }
            }
        }
        Ok(out)
    }

    /// Go `resp.Body` as a byte stream for SSE parsing. The finish token runs
    /// when the stream completes or is dropped, so [`SessionRemoteHttp::wait`]
    /// still drains (RAII net, like [`close`](Self::close)/`Drop`).
    pub(crate) fn into_byte_stream(mut self) -> BodyByteStream {
        let resp = self
            .resp
            .take()
            .expect("response already taken by into_byte_stream");
        BodyByteStream {
            inner: Box::pin(resp.bytes_stream()),
            finish: self.finish.take(),
        }
    }

    /// Go `sessionRemoteBody.Close` (session_remote.go:258): finish the
    /// in-flight request. Go's Close returns the underlying body's close
    /// error; dropping a reqwest body cannot fail, so this is infallible.
    #[allow(dead_code)] // Go-shaped call; Drop covers it in production.
    pub(crate) fn close(mut self) {
        if let Some(finish) = self.finish.take() {
            finish.run();
        }
    }

    fn resp(&self) -> &reqwest::Response {
        self.resp
            .as_ref()
            .expect("response already taken by into_byte_stream")
    }
}

impl Drop for SessionRemoteBody {
    /// RAII net: Go requires an explicit `Close`; dropping also finishes
    /// the request so [`SessionRemoteHttp::wait`] cannot hang on a body
    /// the caller forgot. `close` remains the Go-shaped call.
    fn drop(&mut self) {
        if let Some(finish) = self.finish.take() {
            finish.run();
        }
    }
}

/// Go `sessionRemoteHTTP` (session_remote.go:208): streamable-HTTP request
/// wrapper pinning every request to the session's configured origin.
pub(crate) struct SessionRemoteHttp {
    /// Owned by one connection; canceled and drained on close (Go).
    ctx: Context,
    endpoint: String,
    headers: Vec<(String, String)>,
    base: reqwest::Client,
    closed: Mutex<bool>,
    requests: Arc<WaitGroup>,
}

impl SessionRemoteHttp {
    /// Go `sessionRemoteHTTP` fields as built by `NewSessionRemoteToolset`
    /// (the toolset wiring itself is a later slice).
    pub(crate) fn new(
        ctx: Context,
        endpoint: impl Into<String>,
        headers: Vec<(String, String)>,
        base: reqwest::Client,
    ) -> Self {
        Self {
            ctx,
            endpoint: endpoint.into(),
            headers,
            base,
            closed: Mutex::new(false),
            requests: Arc::new(WaitGroup::default()),
        }
    }

    /// The per-connection reqwest client. The [`StreamableHttpClient`] impl
    /// builds requests with it (cookie store + origin-pinned redirects + SSRF
    /// resolver live on the client) and hands them to [`round_trip`](Self::round_trip),
    /// which adds the origin check, literal headers and in-flight tracking.
    pub(crate) fn base(&self) -> &reqwest::Client {
        &self.base
    }

    /// Go `sessionRemoteHTTP.RoundTrip` (session_remote.go:218): reject
    /// requests that leave the configured origin (or carry userinfo or a
    /// fragment), refuse once closed or canceled, track the request as
    /// in-flight, stamp the literal headers, and wrap the body so that
    /// finishing it lets [`wait`](Self::wait) drain.
    pub(crate) async fn round_trip(
        &self,
        req: reqwest::Request,
    ) -> lifecycle::Result<SessionRemoteBody> {
        let url = req.url().clone();
        // Go checks the origin first (before the closed/ctx gate), so an
        // off-origin request is rejected with the origin message even
        // after close.
        if !same_origin(&self.endpoint, &url)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some_and(|f| !f.is_empty())
        {
            return Err(lifecycle::Error::msg(
                "client MCP request must remain on its configured origin",
            ));
        }
        {
            let closed = self.closed.lock().unwrap();
            if *closed || self.ctx.is_cancelled() {
                return Err(lifecycle::Error::canceled());
            }
            // Same mutex as the check above: no request sneaks in between
            // `wait` closing the door and its drain (Go holds the mutex
            // across the check and `requests.Add`).
            self.requests.add();
        }
        // Go: ctx2 = WithCancel(req.Context()) linked to h.ctx via
        // AfterFunc. `Context::child` links cancellation parent→child;
        // finishing cancels it back.
        let req_ctx = self.ctx.child();
        let finish = Finish {
            ctx: req_ctx.clone(),
            group: self.requests.clone(),
            ran: Arc::new(AtomicBool::new(false)),
        };
        let mut req = req;
        for (name, value) in &self.headers {
            // Go `Header.Set` replaces; a name/value reqwest would reject
            // is skipped rather than failing the request.
            if let (Ok(name), Ok(value)) = (
                reqwest::header::HeaderName::from_bytes(name.as_bytes()),
                reqwest::header::HeaderValue::from_bytes(value.as_bytes()),
            ) {
                req.headers_mut().insert(name, value);
            }
        }
        let resp = tokio::select! {
            r = self.base.execute(req) => r,
            // Go: cancelling ctx2 aborts base.RoundTrip; dropping the
            // execute future is the reqwest counterpart.
            _ = req_ctx.cancelled() => {
                finish.run();
                return Err(lifecycle::Error::canceled());
            }
        };
        let resp = match resp {
            Ok(resp) => resp,
            Err(e) => {
                finish.run();
                // Go: a ctx deadline surfaces as context.DeadlineExceeded;
                // reqwest's client timeout is the counterpart.
                let mapped = if e.is_timeout() {
                    lifecycle::Error::sentinel(lifecycle::Sentinel::DeadlineExceeded)
                } else {
                    lifecycle::Error::foreign(e)
                };
                return Err(session_remote_error(mapped));
            }
        };
        Ok(SessionRemoteBody {
            ctx: req_ctx,
            resp: Some(resp),
            finish: Some(finish),
        })
    }

    /// Go `sessionRemoteHTTP.wait` (session_remote.go:245): refuse new
    /// requests and drain the in-flight ones.
    pub(crate) async fn wait(&self) {
        {
            let mut closed = self.closed.lock().unwrap();
            *closed = true;
        }
        self.requests.wait().await;
    }
}

/// rmcp's `BoundedSseStreamError` (crate-private): a source read failure or an
/// over-size SSE event, surfaced through the byte stream into `SseError`.
#[derive(Debug, Error)]
enum BoundedSseStreamError {
    #[error(transparent)]
    Source(Box<dyn std::error::Error + Send + Sync>),
    #[error("SSE event exceeded the maximum size of {max_size} bytes")]
    EventTooLarge { max_size: usize },
}

/// Port of rmcp's crate-private `SseEventSizeLimiter`: bounds the raw bytes of
/// one SSE event (comment lines excluded, CR/LF folded, counter reset at each
/// event terminator) before `sse-stream` parses it.
#[derive(Debug)]
struct SseEventSizeLimiter {
    max_size: usize,
    retained_size: usize,
    line_size: usize,
    line_is_comment: bool,
    previous_was_cr: bool,
}

impl SseEventSizeLimiter {
    fn new(max_size: usize) -> Self {
        Self {
            max_size,
            retained_size: 0,
            line_size: 0,
            line_is_comment: false,
            previous_was_cr: false,
        }
    }

    fn observe(&mut self, chunk: &[u8]) -> Result<(), ()> {
        for &byte in chunk {
            if self.previous_was_cr {
                self.previous_was_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            match byte {
                b'\r' => {
                    self.finish_line()?;
                    self.previous_was_cr = true;
                }
                b'\n' => self.finish_line()?,
                _ => {
                    if self.line_size == 0 {
                        self.line_is_comment = byte == b':';
                    }
                    self.line_size = self.line_size.saturating_add(1);
                    self.check_limit()?;
                }
            }
        }
        Ok(())
    }

    fn finish_line(&mut self) -> Result<(), ()> {
        if self.line_size == 0 {
            self.retained_size = 0;
        } else if !self.line_is_comment {
            // The SSE parser inserts a newline when joining data fields.
            self.retained_size = self
                .retained_size
                .saturating_add(self.line_size)
                .saturating_add(1);
        }
        self.line_size = 0;
        self.line_is_comment = false;
        self.check_limit()
    }

    fn check_limit(&self) -> Result<(), ()> {
        if self.retained_size.saturating_add(self.line_size) > self.max_size {
            Err(())
        } else {
            Ok(())
        }
    }
}

/// A response body's byte stream that runs its finish token on completion or
/// drop, so [`SessionRemoteHttp::wait`] drains even when the SSE consumer
/// stops early.
pub(crate) struct BodyByteStream {
    inner: BoxStream<'static, Result<Bytes, reqwest::Error>>,
    finish: Option<Finish>,
}

impl BodyByteStream {
    fn run_finish(&mut self) {
        if let Some(finish) = self.finish.take() {
            finish.run();
        }
    }
}

impl Stream for BodyByteStream {
    type Item = Result<Bytes, reqwest::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(item)) => Poll::Ready(Some(item)),
            Poll::Ready(None) => {
                this.run_finish();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for BodyByteStream {
    fn drop(&mut self) {
        self.run_finish();
    }
}

/// Port of rmcp's crate-private `BoundedSseByteStream`: enforces
/// [`SseEventSizeLimiter`] over a byte stream and ends it on the first
/// violation.
struct BoundedSseByteStream {
    inner: BoxStream<'static, Result<Bytes, BoundedSseStreamError>>,
    limiter: SseEventSizeLimiter,
    failed: bool,
}

impl Stream for BoundedSseByteStream {
    type Item = Result<Bytes, BoundedSseStreamError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.failed {
            return Poll::Ready(None);
        }
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                if this.limiter.observe(&chunk).is_err() {
                    this.failed = true;
                    Poll::Ready(Some(Err(BoundedSseStreamError::EventTooLarge {
                        max_size: this.limiter.max_size,
                    })))
                } else {
                    Poll::Ready(Some(Ok(chunk)))
                }
            }
            // The inner stream already yields `BoundedSseStreamError`; pass it
            // through and end the stream on the first failure.
            Poll::Ready(Some(Err(error))) => {
                this.failed = true;
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// rmcp's crate-private `bounded_sse_stream`: parse a size-bounded byte stream
/// into SSE events.
fn bounded_sse_stream(
    stream: BodyByteStream,
    max_event_size: usize,
) -> BoxStream<'static, Result<Sse, SseError>> {
    let inner =
        Box::pin(stream.map(|item| {
            item.map_err(|e: reqwest::Error| BoundedSseStreamError::Source(Box::new(e)))
        })) as BoxStream<'static, Result<Bytes, BoundedSseStreamError>>;
    let bounded = BoundedSseByteStream {
        inner,
        limiter: SseEventSizeLimiter::new(max_event_size),
        failed: false,
    };
    SseStream::from_bytes_stream(bounded).boxed()
}

/// Port of rmcp's crate-private `media_type_is`: case-insensitive media-type
/// essence check, ignoring parameters such as `; charset=utf-8`.
fn media_type_is(value: &[u8], expected: &str) -> bool {
    value
        .split(|byte| *byte == b';')
        .next()
        .and_then(|essence| std::str::from_utf8(essence).ok())
        .is_some_and(|essence| {
            essence
                .trim_matches([' ', '\t'])
                .eq_ignore_ascii_case(expected)
        })
}

/// Port of rmcp's crate-private `http_status_error`: only 429 and 5xx become
/// an `HttpStatusError`, retaining a bounded `Retry-After`.
fn http_status_error(status: StatusCode, headers: &http::HeaderMap) -> Option<HttpStatusError> {
    if status != StatusCode::TOO_MANY_REQUESTS && !status.is_server_error() {
        return None;
    }
    let retry_after = headers
        .get(RETRY_AFTER)
        .filter(|value| value.as_bytes().len() <= MAX_RETRY_AFTER_BYTES)
        .and_then(|value| std::str::from_utf8(value.as_bytes()).ok())
        .map(str::to_owned);
    Some(HttpStatusError::new(status.as_u16(), retry_after))
}

/// Port of rmcp's crate-private `parse_json_rpc_error`: the JSON-RPC error
/// message when `body` parses as one, else `None`.
fn parse_json_rpc_error(body: &str) -> Option<ServerJsonRpcMessage> {
    match serde_json::from_str::<ServerJsonRpcMessage>(body) {
        Ok(message @ JsonRpcMessage::Error(_)) => Some(message),
        _ => None,
    }
}

/// Port of rmcp's crate-private `extract_scope_from_header`: the `scope=`
/// parameter of a `WWW-Authenticate` header, quoted or unquoted.
fn extract_scope_from_header(header: &str) -> Option<String> {
    let header_lowercase = header.to_ascii_lowercase();
    let scope_key = "scope=";
    let pos = header_lowercase.find(scope_key)?;
    let value_slice = &header[pos + scope_key.len()..];
    if let Some(stripped) = value_slice.strip_prefix('"') {
        let end_quote = stripped.find('"')?;
        Some(stripped[..end_quote].to_string())
    } else {
        let end = value_slice
            .find(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .unwrap_or(value_slice.len());
        (end > 0).then(|| value_slice[..end].to_string())
    }
}

/// Reads the `WWW-Authenticate` challenge or maps an invalid value to the
/// transport's unexpected-response error (shared by the 401/403 branches).
fn www_authenticate_challenge(
    headers: &http::HeaderMap,
) -> Result<Option<String>, StreamableHttpError<lifecycle::Error>> {
    match headers.get(WWW_AUTHENTICATE) {
        None => Ok(None),
        Some(header) => header.to_str().map(|s| Some(s.to_string())).map_err(|_| {
            StreamableHttpError::UnexpectedServerResponse(Cow::from(
                "invalid www-authenticate header value",
            ))
        }),
    }
}

/// rmcp's `RESERVED_HEADERS` (client_side_http.rs:98): transport-managed
/// headers a custom header must not override. `MCP-Protocol-Version` is
/// reserved but allowed through (the worker injects it after initialization).
const RESERVED_HEADERS: &[&str] = &[
    "accept",
    HEADER_SESSION_ID,
    HEADER_MCP_PROTOCOL_VERSION,
    HEADER_LAST_EVENT_ID,
];

/// rmcp's `validate_custom_header`: `Ok(())` when the name is allowed,
/// `Err(name)` when rejected as reserved.
fn validate_custom_header(name: &HeaderName) -> Result<(), String> {
    if RESERVED_HEADERS
        .iter()
        .any(|&r| name.as_str().eq_ignore_ascii_case(r))
    {
        if name
            .as_str()
            .eq_ignore_ascii_case(HEADER_MCP_PROTOCOL_VERSION)
        {
            return Ok(());
        }
        return Err(name.to_string());
    }
    Ok(())
}

/// rmcp's `apply_custom_headers`: apply custom headers to a request builder,
/// rejecting reserved headers.
fn apply_custom_headers(
    mut builder: reqwest::RequestBuilder,
    custom_headers: HashMap<HeaderName, HeaderValue>,
) -> Result<reqwest::RequestBuilder, StreamableHttpError<lifecycle::Error>> {
    for (name, value) in custom_headers {
        validate_custom_header(&name).map_err(StreamableHttpError::ReservedHeaderConflict)?;
        builder = builder.header(name, value);
    }
    Ok(builder)
}

/// rmcp's `BODY_READ_FAILURE` (reqwest backend): diagnostic text standing in
/// for a response body whose stream failed mid-read.
const BODY_READ_FAILURE: &str = "<failed to read response body>";

/// rmcp's `truncated_read_failure`: the read-failure diagnostic cut to the
/// error-body limit.
fn truncated_read_failure(max_error_response_size: usize) -> String {
    BODY_READ_FAILURE[..BODY_READ_FAILURE.len().min(max_error_response_size)].to_owned()
}

/// rmcp's `decode_error_body`: decodes only the bounded, in-memory body using
/// reqwest's charset and BOM handling. No network stream or Content-Encoding
/// is carried into this response.
async fn decode_error_body(
    body: Vec<u8>,
    content_type: Option<HeaderValue>,
    max_error_response_size: usize,
) -> String {
    if body.is_empty() {
        return String::new();
    }
    let mut buffered = http::Response::new(body);
    if let Some(content_type) = content_type {
        buffered
            .headers_mut()
            .insert(reqwest::header::CONTENT_TYPE, content_type);
    }
    reqwest::Response::from(buffered)
        .text()
        .await
        .unwrap_or_else(|_| truncated_read_failure(max_error_response_size))
}

/// Bytes of an unusable JSON body kept in
/// [`StreamableHttpError::UnexpectedServerResponse`].
const JSON_RPC_BODY_PREVIEW_LEN: usize = 256;

/// rmcp's `json_rpc_body_preview`: a short, lossy view of a body that failed
/// to parse as JSON-RPC.
fn json_rpc_body_preview(body: &[u8]) -> Cow<'static, str> {
    if body.is_empty() {
        return Cow::Borrowed("<empty>");
    }
    let lossy = String::from_utf8_lossy(body);
    if lossy.len() <= JSON_RPC_BODY_PREVIEW_LEN {
        return Cow::Owned(lossy.into_owned());
    }
    let mut end = JSON_RPC_BODY_PREVIEW_LEN;
    while end > 0 && !lossy.is_char_boundary(end) {
        end -= 1;
    }
    Cow::Owned(lossy[..end].to_owned())
}

/// rmcp's `json_rpc_parse_error_message`: a request-POST parse failure with a
/// body preview, so empty / HTML / `{}` stay distinguishable from the serde
/// diagnostic alone.
fn json_rpc_parse_error_message(err: &serde_json::Error, body: &[u8]) -> String {
    format!(
        "could not parse JSON response as ServerJsonRpcMessage: {err}: {}",
        json_rpc_body_preview(body)
    )
}

/// rmcp's `legacy_discover_response`: converts a sessionless discovery
/// rejection into a response the lifecycle layer can classify. The server's
/// own JSON-RPC error is preserved so the lifecycle can tell a modern
/// rejection from a legacy one; `invalid_request` is synthesized only when
/// the body has no error to keep. The id is re-correlated because middleware
/// rejections cannot echo it. Authentication failures and server errors stay
/// on their original paths.
fn legacy_discover_response(
    message: &ClientJsonRpcMessage,
    session_was_attached: bool,
    status: StatusCode,
    body: &str,
) -> Option<StreamableHttpPostResponse> {
    if session_was_attached
        || !status.is_client_error()
        || matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
    {
        return None;
    }
    let ClientJsonRpcMessage::Request(request) = message else {
        return None;
    };
    if !matches!(request.request, ClientRequest::DiscoverRequest(_)) {
        return None;
    }
    let error = match serde_json::from_str::<ServerJsonRpcMessage>(body) {
        Ok(ServerJsonRpcMessage::Error(error)) => error.error,
        _ => ErrorData::invalid_request(
            format!("server/discover rejected with HTTP {status}: {body}"),
            None,
        ),
    };
    Some(StreamableHttpPostResponse::Json(
        ServerJsonRpcMessage::error(error, Some(request.id.clone())),
        None,
    ))
}

/// Go's per-connection `sessionRemoteHTTP.RoundTrip` as rmcp's
/// [`StreamableHttpClient`]: requests are built with the per-connection base
/// client (cookie store, origin-pinned redirects, SSRF resolver) and
/// dispatched through [`SessionRemoteHttp::round_trip`], which enforces the
/// origin, stamps the literal headers and tracks in-flight requests for the
/// `wait` drain. Response classification mirrors rmcp's built-in reqwest
/// backend exactly; the only deviation is that `error_for_status` — whose
/// message embeds the request URL — is replaced by a bare `HTTP {status}`.
#[derive(Clone)]
pub(crate) struct SessionRemoteBackend {
    http: Arc<SessionRemoteHttp>,
}

impl SessionRemoteBackend {
    pub(crate) fn new(http: Arc<SessionRemoteHttp>) -> Self {
        Self { http }
    }

    async fn dispatch(
        &self,
        request: reqwest::Request,
    ) -> Result<SessionRemoteBody, StreamableHttpError<lifecycle::Error>> {
        self.http
            .round_trip(request)
            .await
            .map_err(StreamableHttpError::Client)
    }
}

impl StreamableHttpClient for SessionRemoteBackend {
    type Error = lifecycle::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_token,
            custom_headers,
            StreamableHttpResponseLimits::default(),
        )
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_token,
            custom_headers,
            {
                // `StreamableHttpResponseLimits` is `#[non_exhaustive]`:
                // mutate the default instead of a struct literal.
                let mut limits = StreamableHttpResponseLimits::default();
                limits.max_sse_event_size = max_sse_event_size;
                limits
            },
        )
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        let mut request = self
            .http
            .base()
            .post(uri.as_ref())
            .header(ACCEPT, [EVENT_STREAM_MIME_TYPE, JSON_MIME_TYPE].join(", "));
        if let Some(auth_header) = auth_token {
            request = request.bearer_auth(auth_header);
        }
        request = apply_custom_headers(request, custom_headers)?;
        let session_was_attached = session_id.is_some();
        if let Some(session_id) = session_id {
            request = request.header(HEADER_SESSION_ID, session_id.as_ref());
        }
        let request = request
            .json(&message)
            .build()
            .map_err(|e| StreamableHttpError::Client(lifecycle::Error::foreign(e)))?;
        let mut body = self.dispatch(request).await?;
        let status = body.status();
        if status == StatusCode::UNAUTHORIZED {
            if let Some(challenge) = www_authenticate_challenge(body.headers())? {
                return Err(StreamableHttpError::AuthRequired(AuthRequiredError::new(
                    challenge,
                )));
            }
        }
        if status == StatusCode::FORBIDDEN {
            if let Some(challenge) = www_authenticate_challenge(body.headers())? {
                let scope = extract_scope_from_header(&challenge);
                return Err(StreamableHttpError::InsufficientScope(
                    InsufficientScopeError::new(challenge, scope),
                ));
            }
        }
        if matches!(status, StatusCode::ACCEPTED | StatusCode::NO_CONTENT) {
            return Ok(StreamableHttpPostResponse::Accepted);
        }
        if status == StatusCode::NOT_FOUND && session_was_attached {
            return Err(StreamableHttpError::SessionExpired);
        }
        let content_type = body
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .map(|ct| String::from_utf8_lossy(ct.as_bytes()).to_string());
        let is_json_response = content_type
            .as_deref()
            .is_some_and(|ct| media_type_is(ct.as_bytes(), JSON_MIME_TYPE));
        // Rate limits and non-JSON failures return without reading the body. JSON
        // server failures are read within max_json_response_size to preserve
        // their JSON-RPC error; an oversized body falls back to status metadata.
        let status_error = match (http_status_error(status, body.headers()), is_json_response) {
            (Some(error), is_json) if !is_json || status == StatusCode::TOO_MANY_REQUESTS => {
                return Err(error.into());
            }
            (error, _) => error,
        };
        let content_length = body.content_length();
        let response_session_id = body
            .headers()
            .get(HEADER_SESSION_ID)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        // A POST carrying only notifications/responses/errors leaves no request
        // outstanding, so nothing in the response is load-bearing.
        let awaits_no_response = matches!(
            message,
            ClientJsonRpcMessage::Notification(_)
                | ClientJsonRpcMessage::Response(_)
                | ClientJsonRpcMessage::Error(_)
        );
        // Spec requires 202 Accepted for these, but some servers return an empty
        // 200. Treat empty success responses as equivalent to Accepted.
        if status.is_success() && content_length == Some(0) && awaits_no_response {
            return Ok(StreamableHttpPostResponse::Accepted);
        }
        // Non-success responses may carry valid JSON-RPC error payloads that
        // should be surfaced as McpError rather than lost in TransportSend.
        if !status.is_success() {
            let content_type_header = body.headers().get(reqwest::header::CONTENT_TYPE).cloned();
            // A 401/403 without a challenge (those with one returned above) must
            // keep its status rather than pass as an ordinary JSON-RPC error.
            let is_auth_failure =
                matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN);
            // JSON-RPC errors need the same complete-body limit as success
            // messages. Non-JSON error bodies and unchallenged 401/403 responses
            // are diagnostics: retain only a prefix without buffering a full body.
            let body = if is_json_response && !is_auth_failure {
                match body.read_bounded(limits.max_json_response_size).await {
                    Ok(raw_body) => {
                        let prefix_bytes = (raw_body.len() > limits.max_error_response_size)
                            .then(|| raw_body[..limits.max_error_response_size].to_vec());
                        let full_body = decode_error_body(
                            raw_body,
                            content_type_header.clone(),
                            limits.max_error_response_size,
                        )
                        .await;
                        if let Some(error_message) = parse_json_rpc_error(&full_body) {
                            // Must precede returning the raw JSON-RPC error, which
                            // would forward a discover rejection with an id the
                            // lifecycle cannot correlate.
                            if let Some(response) = legacy_discover_response(
                                &message,
                                session_was_attached,
                                status,
                                &full_body,
                            ) {
                                return Ok(response);
                            }
                            return Ok(StreamableHttpPostResponse::Json(
                                error_message,
                                response_session_id,
                            ));
                        }
                        tracing::warn!(
                            "HTTP {status}: could not parse JSON body as a JSON-RPC error"
                        );
                        match prefix_bytes {
                            Some(prefix) => {
                                decode_error_body(
                                    prefix,
                                    content_type_header,
                                    limits.max_error_response_size,
                                )
                                .await
                            }
                            None => full_body,
                        }
                    }
                    Err(error @ StreamableHttpError::ResponseBodyTooLarge { .. }) => {
                        return Err(status_error.map(StreamableHttpError::from).unwrap_or(error));
                    }
                    Err(StreamableHttpError::Client(_)) => {
                        truncated_read_failure(limits.max_error_response_size)
                    }
                    Err(error) => return Err(error),
                }
            } else {
                match body.read_truncated(limits.max_error_response_size).await {
                    Ok(prefix) => {
                        decode_error_body(
                            prefix,
                            content_type_header,
                            limits.max_error_response_size,
                        )
                        .await
                    }
                    Err(StreamableHttpError::Client(_)) => {
                        truncated_read_failure(limits.max_error_response_size)
                    }
                    Err(error) => return Err(error),
                }
            };
            if let Some(response) =
                legacy_discover_response(&message, session_was_attached, status, &body)
            {
                return Ok(response);
            }
            if let Some(error) = status_error {
                return Err(error.into());
            }
            return Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
                format!("HTTP {status}: {body}"),
            )));
        }
        match content_type.as_deref() {
            Some(ct) if media_type_is(ct.as_bytes(), EVENT_STREAM_MIME_TYPE) => {
                let event_stream =
                    bounded_sse_stream(body.into_byte_stream(), limits.max_sse_event_size);
                Ok(StreamableHttpPostResponse::Sse(
                    event_stream,
                    response_session_id,
                ))
            }
            Some(ct) if media_type_is(ct.as_bytes(), JSON_MIME_TYPE) => {
                // A notification/response/error POST does not await a JSON-RPC
                // reply. Treat an unusable JSON body as Accepted. A request still
                // needs a reply; the same body is an error so the worker does not
                // wait on SSE forever.
                let body = body.read_bounded(limits.max_json_response_size).await?;
                match serde_json::from_slice::<ServerJsonRpcMessage>(&body) {
                    Ok(parsed) => Ok(StreamableHttpPostResponse::Json(
                        parsed,
                        response_session_id,
                    )),
                    Err(e) if awaits_no_response => {
                        tracing::warn!(
                            "could not parse JSON response as ServerJsonRpcMessage, treating as accepted: {e}"
                        );
                        Ok(StreamableHttpPostResponse::Accepted)
                    }
                    Err(e) => Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
                        json_rpc_parse_error_message(&e, &body),
                    ))),
                }
            }
            // Neither JSON nor SSE. A POST that awaits no response needs nothing
            // from the body, so accept any 2xx rather than failing the send on an
            // unexpected or absent Content-Type.
            _ if awaits_no_response => {
                tracing::warn!(
                    "ignoring unexpected content type {content_type:?} on a POST that awaits no response"
                );
                Ok(StreamableHttpPostResponse::Accepted)
            }
            _ => {
                tracing::error!("unexpected content type: {content_type:?}");
                Err(StreamableHttpError::UnexpectedContentType(content_type))
            }
        }
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        let mut request = self.http.base().delete(uri.as_ref());
        if let Some(auth_header) = auth_token {
            request = request.bearer_auth(auth_header);
        }
        request = request.header(HEADER_SESSION_ID, session.as_ref());
        request = apply_custom_headers(request, custom_headers)?;
        let request = request
            .build()
            .map_err(|e| StreamableHttpError::Client(lifecycle::Error::foreign(e)))?;
        let body = self.dispatch(request).await?;
        if body.status() == StatusCode::METHOD_NOT_ALLOWED {
            tracing::debug!("this server doesn't support deleting session");
            return Ok(());
        }
        if !body.status().is_success() {
            return Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
                format!("HTTP {}", body.status()),
            )));
        }
        Ok(())
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<
        futures::stream::BoxStream<'static, Result<sse_stream::Sse, SseError>>,
        StreamableHttpError<Self::Error>,
    > {
        self.get_stream_with_max_sse_event_size(
            uri,
            session_id,
            last_event_id,
            auth_token,
            custom_headers,
            DEFAULT_MAX_SSE_EVENT_SIZE,
        )
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_token: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<
        futures::stream::BoxStream<'static, Result<sse_stream::Sse, SseError>>,
        StreamableHttpError<Self::Error>,
    > {
        let mut request = self
            .http
            .base()
            .get(uri.as_ref())
            .header(ACCEPT, [EVENT_STREAM_MIME_TYPE, JSON_MIME_TYPE].join(", "));
        let session_was_attached = session_id.is_some();
        if let Some(session_id) = session_id {
            request = request.header(HEADER_SESSION_ID, session_id.as_ref());
        }
        if let Some(last_event_id) = last_event_id {
            request = request.header(HEADER_LAST_EVENT_ID, last_event_id);
        }
        if let Some(auth_header) = auth_token {
            request = request.bearer_auth(auth_header);
        }
        request = apply_custom_headers(request, custom_headers)?;
        let request = request
            .build()
            .map_err(|e| StreamableHttpError::Client(lifecycle::Error::foreign(e)))?;
        let body = self.dispatch(request).await?;
        let status = body.status();
        if status == StatusCode::METHOD_NOT_ALLOWED {
            return Err(StreamableHttpError::ServerDoesNotSupportSse);
        }
        if status == StatusCode::NOT_FOUND && session_was_attached {
            return Err(StreamableHttpError::SessionExpired);
        }
        if status == StatusCode::UNAUTHORIZED {
            if let Some(challenge) = www_authenticate_challenge(body.headers())? {
                return Err(StreamableHttpError::AuthRequired(AuthRequiredError::new(
                    challenge,
                )));
            }
        }
        if status == StatusCode::FORBIDDEN {
            if let Some(challenge) = www_authenticate_challenge(body.headers())? {
                let scope = extract_scope_from_header(&challenge);
                return Err(StreamableHttpError::InsufficientScope(
                    InsufficientScopeError::new(challenge, scope),
                ));
            }
        }
        if let Some(error) = http_status_error(status, body.headers()) {
            return Err(error.into());
        }
        if !status.is_success() {
            return Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
                format!("HTTP {status}"),
            )));
        }
        match body.headers().get(reqwest::header::CONTENT_TYPE) {
            Some(ct) => {
                if !media_type_is(ct.as_bytes(), EVENT_STREAM_MIME_TYPE)
                    && !media_type_is(ct.as_bytes(), JSON_MIME_TYPE)
                {
                    return Err(StreamableHttpError::UnexpectedContentType(Some(
                        String::from_utf8_lossy(ct.as_bytes()).to_string(),
                    )));
                }
            }
            None => {
                return Err(StreamableHttpError::UnexpectedContentType(None));
            }
        }
        Ok(bounded_sse_stream(
            body.into_byte_stream(),
            max_sse_event_size,
        ))
    }
}

/// Go `sessionRemoteClient` (session_remote.go:32-43): the owned,
/// public-network-only streamable client. Per-connection state (lifetime
/// token + HTTP wrapper) is rebuilt on every `initialize` under a mutex, like
/// Go's `mu`/`cancel`/`http` fields.
pub(crate) struct SessionRemoteClient {
    session: SessionClient,
    endpoint: String,
    transport: String,
    headers: BTreeMap<String, String>,
    /// Go's `localSessionRemote` seam (session_remote_test.go:29) swaps the
    /// SSRF-safe base transport for a plain one; `guarded = false` drops the
    /// pre-dial private-address check and the SSRF DNS resolver so tests can
    /// reach a local server.
    guarded: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Go `cancel context.CancelFunc` + `http *sessionRemoteHTTP`. The
    /// `connection` field has no counterpart: [`force_close_session`] cancels
    /// the running service instead of closing a stored SDK connection.
    lifetime: Option<Context>,
    http: Option<Arc<SessionRemoteHttp>>,
}

impl SessionRemoteClient {
    pub(crate) fn new(
        endpoint: &str,
        transport: &str,
        headers: BTreeMap<String, String>,
        guarded: bool,
    ) -> Self {
        Self {
            session: SessionClient::new(sanitize_remote_address(endpoint)),
            endpoint: endpoint.to_string(),
            transport: transport.to_string(),
            headers,
            guarded,
            state: Mutex::new(State::default()),
        }
    }

    /// Go dials through `httpclient.TransportForAllowPrivateIPs(false)`:
    /// non-public addresses are refused at dial time, defeating DNS rebinding.
    /// reqwest never consults its DNS resolver for IP literals, so literals and
    /// localhost are checked here; the guarded client's SSRF resolver covers
    /// hostnames. Mirrors `RemoteMcpClient::check_private_ip`.
    fn check_private_endpoint(&self) -> lifecycle::Result<()> {
        let host = Url::parse(&self.endpoint)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let private = host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(is_private_ip);
        if private {
            return Err(lifecycle::Error::msg(format!(
                "failed to connect to MCP server: refusing to connect to private address {host} (set allow_private_ips to permit)"
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl McpClient for SessionRemoteClient {
    /// Go `sessionRemoteClient.Initialize` (session_remote.go:45-136). The
    /// events/skills/tasks extension wiring has no counterpart here.
    async fn initialize(&self, ctx: &Context) -> lifecycle::Result<InitializeResult> {
        let parent = cancellable_parent_from_context(ctx).unwrap_or_else(|| ctx.clone());
        if parent.is_cancelled() {
            return Err(lifecycle::Error::canceled());
        }
        if self.transport != "streamable" {
            // Go returns the raw error; the legacy "sse" transport has no
            // rmcp 3 client in this port.
            return Err(lifecycle::Error::msg("unsupported session MCP transport"));
        }
        if self.guarded {
            self.check_private_endpoint()?;
        }
        let url = Url::parse(&self.endpoint).map_err(lifecycle::Error::foreign)?;
        // Go: lifetime, cancel := context.WithCancel(context.WithoutCancel(ctx))
        let lifetime = ctx.without_cancel();
        let http = Arc::new(SessionRemoteHttp::new(
            lifetime.clone(),
            self.endpoint.clone(),
            self.headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            oauth_http::session_remote_client(&url, self.guarded),
        ));
        {
            let mut state = self.state.lock().unwrap();
            state.lifetime = Some(lifetime.clone());
            state.http = Some(http.clone());
        }
        // Go: stop := context.AfterFunc(parent, func() { c.forceClose(); close(stopped) })
        let fired = CancellationToken::new();
        let watcher = {
            let (parent_token, lifetime_token, fired) = (
                parent.cancel.clone(),
                lifetime.cancel.clone(),
                fired.clone(),
            );
            tokio::spawn(async move {
                parent_token.cancelled().await;
                fired.cancel();
                lifetime_token.cancel();
            })
        };
        let mut config = StreamableHttpClientTransportConfig::with_uri(self.endpoint.as_str());
        // Go: MaxRetries: -1 — never retry the SSE stream reconnect.
        config.retry_config = Arc::new(NoSseRetry);
        // Go's go-sdk does not re-initialize an expired session.
        config.reinit_on_expired_session = false;
        let transport = StreamableHttpClientTransport::with_client(
            SessionRemoteBackend::new(http.clone()),
            config,
        );
        // Go's connection lifetime and the HTTP wrapper's lifetime are two
        // contexts: `sessionClient.Close` cancels the connection's (child)
        // context while `forceClose`'s `cancel()` hits the wrapper's — so the
        // SDK's session-deletion DELETE still passes the wrapper's gate. A
        // child token reproduces that split: cancelling `lifetime` (force
        // close or the parent watcher) also cancels the service, but closing
        // the service leaves `lifetime` alive for the cleanup DELETE.
        let info = match self
            .session
            .connect_with_ct(transport, lifetime.cancel.child_token())
            .await
        {
            Err(e) => {
                watcher.abort();
                // Go: c.forceClose(); h.wait(); return sessionRemoteError(err)
                self.force_close();
                http.wait().await;
                return Err(session_remote_error(e));
            }
            Ok(info) => info,
        };
        // Go: disarmed := stop(); if !disarmed || parent.Err() != nil { teardown }
        watcher.abort();
        if fired.is_cancelled() || parent.is_cancelled() {
            self.force_close();
            let _ = self.session.close().await;
            http.wait().await;
            return Err(lifecycle::Error::canceled());
        }
        Ok(info)
    }

    async fn list_tools(&self, ctx: &Context) -> lifecycle::Result<Vec<Tool>> {
        self.session.list_tools(ctx).await
    }

    async fn call_tool(
        &self,
        ctx: &Context,
        params: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult> {
        self.session.call_tool(ctx, params).await
    }

    async fn list_prompts(&self, ctx: &Context) -> lifecycle::Result<Vec<Prompt>> {
        self.session.list_prompts(ctx).await
    }

    async fn get_prompt(
        &self,
        ctx: &Context,
        params: GetPromptRequestParams,
    ) -> lifecycle::Result<GetPromptResult> {
        self.session.get_prompt(ctx, params).await
    }

    fn set_elicitation_handler(&self, handler: Option<ElicitationHandler>) {
        self.session.set_elicitation_handler(handler);
    }

    fn set_oauth_success_handler(&self, handler: Option<OAuthSuccessHandler>) {
        self.session.set_oauth_success_handler(handler);
    }

    fn set_tool_list_changed_handler(&self, handler: Option<NotificationHandler>) {
        self.session.set_tool_list_changed_handler(handler);
    }

    fn set_prompt_list_changed_handler(&self, handler: Option<NotificationHandler>) {
        self.session.set_prompt_list_changed_handler(handler);
    }

    fn server_address(&self) -> String {
        self.session.server_address()
    }

    /// Go `sessionRemoteClient.Wait`: only the cancellation/deadline
    /// sentinels pass through [`session_remote_error`].
    async fn wait(&self) -> Option<lifecycle::Error> {
        self.session.wait().await.map(session_remote_error)
    }

    /// Go `sessionRemoteClient.Close` (session_remote.go:178): the ctx is
    /// deliberately unused (Go's `sessionClient.Close` ignores it too); the
    /// supervisor's stop barrier owns the deadline.
    async fn close(&self, _ctx: &Context) -> lifecycle::Result<()> {
        let err = self.session.close().await;
        self.force_close();
        let http = self.state.lock().unwrap().http.clone();
        if let Some(http) = http {
            http.wait().await;
        }
        err.map_err(session_remote_error)
    }

    /// Go `sessionRemoteClient.forceClose` (session_remote.go:159): cancel the
    /// connection lifetime and close the session; the events/skills/tasks
    /// teardown has no counterpart here. The state is read but not cleared,
    /// like Go.
    fn force_close(&self) {
        let lifetime = self.state.lock().unwrap().lifetime.clone();
        if let Some(lifetime) = lifetime {
            lifetime.cancel.cancel();
        }
        self.session.force_close_session();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn session_client(&self) -> Option<&SessionClient> {
        Some(&self.session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::Method;

    /// httptest stand-in (Go test lines 261-265): 200 + flushed headers,
    /// body stream that never yields — the connection stays open until the
    /// client goes away (Go: `<-r.Context().Done()`).
    async fn hold() -> axum::response::Response {
        axum::response::Response::new(axum::body::Body::from_stream(futures::stream::pending::<
            Result<Vec<u8>, std::convert::Infallible>,
        >()))
    }

    async fn spawn_hold_server() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().route("/", axum::routing::any(hold));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (endpoint, server)
    }

    // Port of TestSessionRemoteHTTPBodyCancellationAndOrigin
    // (session_remote_test.go:259).
    #[tokio::test]
    async fn http_body_cancellation_and_origin() {
        let (endpoint, server) = spawn_hold_server().await;
        let ctx = Context::background();
        let h = SessionRemoteHttp::new(
            ctx.clone(),
            endpoint.clone(),
            vec![],
            reqwest::Client::new(),
        );
        let request = || reqwest::Request::new(Method::GET, Url::parse(&endpoint).unwrap());

        let mut body = h.round_trip(request()).await.unwrap();
        ctx.cancel.cancel();
        // Go: io.ReadAll fails after the cancel; closing the body finishes
        // the in-flight request.
        let e = body.read_all().await.unwrap_err();
        assert!(e.is(lifecycle::Sentinel::Canceled));
        body.close();
        h.wait().await;

        // Go: RoundTrip after wait reports context.Canceled.
        let e = h.round_trip(request()).await.unwrap_err();
        assert!(e.is(lifecycle::Sentinel::Canceled));

        // Go: off-origin, userinfo and fragment targets are rejected.
        let with_userinfo = endpoint.replacen("http://", "http://user:secret@", 1);
        for target in [
            "https://example.org/".to_string(),
            with_userinfo,
            format!("{endpoint}#fragment"),
        ] {
            let e = h
                .round_trip(reqwest::Request::new(
                    Method::GET,
                    Url::parse(&target).unwrap(),
                ))
                .await
                .unwrap_err();
            assert!(e.to_string().contains("origin"), "{target}: {e}");
        }

        // Go line 292: unknown errors are sanitized; sentinels pass
        // through.
        assert_eq!(
            session_remote_error(lifecycle::Error::msg("secret URL")).to_string(),
            "client remote MCP request failed"
        );
        assert!(
            session_remote_error(lifecycle::Error::canceled()).is(lifecycle::Sentinel::Canceled)
        );
        assert!(session_remote_error(lifecycle::Error::sentinel(
            lifecycle::Sentinel::DeadlineExceeded
        ))
        .is(lifecycle::Sentinel::DeadlineExceeded));

        server.abort();
    }

    // Go stamps the literal headers on every request (Header.Set loop,
    // session_remote.go:233); the ported test does not assert that, so:
    #[tokio::test]
    async fn literal_headers_are_stamped_and_replace() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let recorded = Arc::new(Mutex::new(None));
        let rec = recorded.clone();
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let rec = rec.clone();
                async move {
                    *rec.lock().unwrap() = headers
                        .get("x-test")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    axum::http::StatusCode::OK
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let h = SessionRemoteHttp::new(
            Context::background(),
            endpoint.clone(),
            vec![("X-Test".to_string(), "literal".to_string())],
            reqwest::Client::new(),
        );
        let mut req = reqwest::Request::new(Method::GET, Url::parse(&endpoint).unwrap());
        req.headers_mut()
            .insert("x-test", reqwest::header::HeaderValue::from_static("base"));
        let mut body = h.round_trip(req).await.unwrap();
        body.read_all().await.unwrap();
        body.close();
        h.wait().await;
        assert_eq!(*recorded.lock().unwrap(), Some("literal".to_string()));

        server.abort();
    }

    // RAII net (deviation): dropping the body without close() still
    // finishes the request so wait() cannot hang.
    #[tokio::test]
    async fn dropping_body_finishes_request() {
        let (endpoint, server) = spawn_hold_server().await;
        let h = SessionRemoteHttp::new(
            Context::background(),
            endpoint.clone(),
            vec![],
            reqwest::Client::new(),
        );
        let body = h
            .round_trip(reqwest::Request::new(
                Method::GET,
                Url::parse(&endpoint).unwrap(),
            ))
            .await
            .unwrap();
        drop(body);
        tokio::time::timeout(std::time::Duration::from_secs(5), h.wait())
            .await
            .expect("wait hung on a dropped body");

        server.abort();
    }

    // ---- Test support (Go: httptest + gomcp.NewStreamableHTTPHandler) ----

    use rmcp::model::{
        CallToolResponse, ContentBlock, ListToolsResult, PaginatedRequestParams,
        ServerCapabilities, ServerConfig,
    };
    use rmcp::service::{RequestContext, RoleServer};
    use ruagent_core::tools::ToolCall;
    use serde_json::{json, Value};
    use std::collections::BTreeSet;
    use std::sync::atomic::Ordering::SeqCst;
    use tokio::sync::Notify;

    use crate::toolset::Toolset;

    /// Binds an ephemeral loopback port and serves `app` for the test's
    /// lifetime (dropped when the test runtime shuts down).
    async fn spawn_router(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://127.0.0.1:{}/mcp", addr.port())
    }

    fn tool_def(name: &str) -> Tool {
        serde_json::from_value(json!({
            "name": name, "description": "d", "inputSchema": {"type": "object"}
        }))
        .unwrap()
    }

    /// A real rmcp streamable-HTTP server (session manager + default config),
    /// mirroring Go's `gomcp.NewStreamableHTTPHandler`.
    fn mcp_service<S>(
        handler: S,
    ) -> rmcp::transport::streamable_http_server::tower::StreamableHttpService<
        S,
        rmcp::transport::streamable_http_server::session::local::LocalSessionManager,
    >
    where
        S: rmcp::ServerHandler + Send + Clone + 'static,
    {
        rmcp::transport::streamable_http_server::tower::StreamableHttpService::new(
            move || Ok(handler.clone()),
            Arc::new(
                rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default(),
            ),
            rmcp::transport::streamable_http_server::tower::StreamableHttpServerConfig::default(),
        )
    }

    fn call(name: &str, args: &str) -> ToolCall {
        ToolCall::function("1", name, args)
    }

    async fn count_mw(
        axum::extract::State(count): axum::extract::State<Arc<AtomicUsize>>,
        req: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        count.fetch_add(1, SeqCst);
        next.run(req).await
    }

    // ---- Port of TestSessionRemoteLifetimeAndLiteralHeaders ----
    // 🔁 Go runs both "streamable" and "sse"; the legacy SSE transport has no
    // rmcp 3 client, so the port runs the streamable arm only.

    #[derive(Clone, Default)]
    struct HeaderProbe {
        calls: Arc<AtomicUsize>,
        authorizations: Arc<Mutex<Vec<String>>>,
        cookies: Arc<Mutex<BTreeSet<String>>>,
        mismatches: Arc<Mutex<Vec<String>>>,
    }

    /// Go's handler wrapper (test lines 55-68): literal-header assertions,
    /// the `owner` cookie echo, and the request counter. Assertions are
    /// recorded and checked by the test body — panicking inside an axum task
    /// would only surface as a dropped connection.
    async fn header_probe_mw(
        axum::extract::State(probe): axum::extract::State<HeaderProbe>,
        req: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        probe.calls.fetch_add(1, SeqCst);
        let auth = req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        probe.authorizations.lock().unwrap().push(auth);
        let session = req
            .headers()
            .get("x-session")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        if let Some(cookie) = req.headers().get("cookie").and_then(|v| v.to_str().ok()) {
            for pair in cookie.split(';') {
                if let Some(value) = pair.trim().strip_prefix("owner=") {
                    if value != session {
                        probe
                            .mismatches
                            .lock()
                            .unwrap()
                            .push(format!("{value} != {session}"));
                    }
                    probe.cookies.lock().unwrap().insert(value.to_string());
                }
            }
        }
        let mut resp = next.run(req).await;
        resp.headers_mut().append(
            http::header::SET_COOKIE,
            HeaderValue::from_str(&format!("owner={session}; Path=/")).unwrap(),
        );
        resp
    }

    #[derive(Clone, Default)]
    struct InspectServer;

    impl rmcp::ServerHandler for InspectServer {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
                .with_instructions("remote instructions")
        }
        async fn list_tools(
            &self,
            _: Option<PaginatedRequestParams>,
            _: RequestContext<RoleServer>,
        ) -> Result<ListToolsResult, ErrorData> {
            Ok(ListToolsResult::with_all_items(vec![tool_def("inspect")]))
        }
        async fn call_tool(
            &self,
            _: CallToolRequestParams,
            _: RequestContext<RoleServer>,
        ) -> Result<CallToolResponse, ErrorData> {
            Ok(CallToolResult::success(vec![ContentBlock::text("remote result")]).into())
        }
    }

    #[tokio::test]
    async fn lifetime_and_literal_headers() {
        const LITERAL: &str = "${headers.Authorization} ${env.TOKEN} op://vault/secret";
        let probe = HeaderProbe::default();
        let app = axum::Router::new()
            .fallback_service(mcp_service(InspectServer))
            .layer(axum::middleware::from_fn_with_state(
                probe.clone(),
                header_probe_mw,
            ));
        let url = spawn_router(app).await;
        let mut first_headers = BTreeMap::new();
        first_headers.insert("Authorization".to_string(), LITERAL.to_string());
        first_headers.insert("X-Session".to_string(), "first".to_string());
        let mut second_headers = first_headers.clone();
        second_headers.insert("X-Session".to_string(), "second".to_string());
        let first =
            Toolset::new_session_remote_unguarded("client", &url, "streamable", first_headers);
        let second =
            Toolset::new_session_remote_unguarded("client", &url, "streamable", second_headers);
        // Go: Stop before closing the server's long-lived SSE responses.
        let ctx = Context::background();
        first.start(&ctx).await.expect("first Start");
        // Go: cancel() after Start — the connection outlives the caller ctx.
        ctx.cancel.cancel();
        second
            .start(&Context::background())
            .await
            .expect("second Start");
        for ts in [&first, &second] {
            let ctx = Context::background();
            let tools = ts.list_tools(&ctx).await.expect("Tools");
            assert_eq!(tools.len(), 1);
            let result = ts
                .call_tool(&ctx, &call(&tools[0].name, "{}"))
                .await
                .expect("call");
            assert_eq!(result.output, "remote result");
            assert_eq!(ts.instructions(), "remote instructions");
        }
        assert!(probe.calls.load(SeqCst) > 0);
        let authorizations = probe.authorizations.lock().unwrap().clone();
        assert!(!authorizations.is_empty());
        for auth in &authorizations {
            assert_eq!(auth, LITERAL);
        }
        assert!(
            probe.mismatches.lock().unwrap().is_empty(),
            "cookie must echo the request's X-Session"
        );
        assert!(probe.cookies.lock().unwrap().contains("first"));
        assert!(probe.cookies.lock().unwrap().contains("second"));
        first
            .stop(&Context::background())
            .await
            .expect("first Stop");
        second
            .stop(&Context::background())
            .await
            .expect("second Stop");
    }

    // ---- Port of TestSessionRemoteCancelsSetup ----
    // 🔁 Go's "headers"/"endpoint" phases use the legacy "sse" transport and
    // its "subscription" phase drives the unported events extension; the port
    // runs the "initialize" phase, the one with a streamable counterpart.

    #[derive(Clone, Default)]
    struct HoldServer {
        entered: Arc<Notify>,
    }

    /// Go (test lines 120-126): SSE 200 + flush, then hold the request until
    /// the client goes away (`<-r.Context().Done()`).
    async fn hold_sse(
        axum::extract::State(s): axum::extract::State<HoldServer>,
    ) -> axum::response::Response {
        s.entered.notify_one();
        axum::response::Response::builder()
            .status(axum::http::StatusCode::OK)
            .header(http::header::CONTENT_TYPE, "text/event-stream")
            .body(axum::body::Body::from_stream(futures::stream::pending::<
                Result<Vec<u8>, std::convert::Infallible>,
            >()))
            .unwrap()
    }

    #[tokio::test]
    async fn cancels_setup() {
        let hold = HoldServer::default();
        let app = axum::Router::new()
            .fallback(axum::routing::any(hold_sse))
            .with_state(hold.clone());
        let url = spawn_router(app).await;
        let ts =
            Toolset::new_session_remote_unguarded("client", &url, "streamable", BTreeMap::new());
        let ctx = Context::background();
        let starter = {
            let ts = ts.clone();
            let start_ctx = ctx.clone();
            tokio::spawn(async move { ts.start(&start_ctx).await })
        };
        tokio::time::timeout(Duration::from_secs(5), hold.entered.notified())
            .await
            .expect("setup did not enter request");
        ctx.cancel.cancel();
        tokio::time::timeout(Duration::from_secs(5), starter)
            .await
            .expect("canceled setup did not drain")
            .unwrap()
            .expect_err("canceled Start must fail");
        ts.stop(&Context::background()).await.ok();
    }

    // ---- Port of TestSessionRemoteRejectsAuthRedirectsAndDiscoveredOrigins ----
    // 🔁 Go runs all four kinds on "sse"; the "endpoint"/"userinfo" kinds drive
    // the legacy SSE endpoint-event flow, which has no rmcp 3 counterpart, so
    // the port runs the 401 and redirect arms on "streamable".

    #[tokio::test]
    async fn rejects_auth_redirects() {
        for kind in ["401", "redirect"] {
            let leaked = Arc::new(AtomicUsize::new(0));
            let dest_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let dest_addr = dest_listener.local_addr().unwrap();
            let dest_leaked = leaked.clone();
            tokio::spawn(async move {
                let app = axum::Router::new().fallback(axum::routing::any(move || {
                    let leaked = dest_leaked.clone();
                    async move {
                        leaked.fetch_add(1, SeqCst);
                        axum::http::StatusCode::UNAUTHORIZED
                    }
                }));
                axum::serve(dest_listener, app).await.unwrap();
            });
            let destination = format!("http://{dest_addr}");

            let requests = Arc::new(AtomicUsize::new(0));
            let main_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let main_addr = main_listener.local_addr().unwrap();
            let (requests_main, kind_main, destination_main) =
                (requests.clone(), kind.to_string(), destination.clone());
            tokio::spawn(async move {
                let app = axum::Router::new().fallback(axum::routing::any(move || {
                    let requests = requests_main.clone();
                    let kind = kind_main.clone();
                    let destination = destination_main.clone();
                    async move {
                        requests.fetch_add(1, SeqCst);
                        if kind == "401" {
                            axum::response::Response::builder()
                                .status(axum::http::StatusCode::UNAUTHORIZED)
                                .header(
                                    http::header::WWW_AUTHENTICATE,
                                    format!("Bearer resource_metadata=\"{destination}\""),
                                )
                                .body(axum::body::Body::empty())
                                .unwrap()
                        } else {
                            // Go: http.Redirect(w, r, destination, 307).
                            axum::response::Response::builder()
                                .status(axum::http::StatusCode::TEMPORARY_REDIRECT)
                                .header(http::header::LOCATION, destination)
                                .body(axum::body::Body::empty())
                                .unwrap()
                        }
                    }
                }));
                axum::serve(main_listener, app).await.unwrap();
            });
            let url = format!("http://{main_addr}?api_key=private-query");

            let mut headers = BTreeMap::new();
            headers.insert("X-Secret".to_string(), "private-header".to_string());
            let ts = Toolset::new_session_remote_unguarded("client", &url, "streamable", headers);
            let err =
                tokio::time::timeout(Duration::from_secs(5), ts.start(&Context::background()))
                    .await
                    .expect("Start must not hang")
                    .unwrap_err();
            let msg = err.to_string();
            assert!(!msg.contains("private-query"), "{msg}");
            assert!(!msg.contains("private-header"), "{msg}");
            assert_eq!(
                leaked.load(SeqCst),
                0,
                "redirect target must not be fetched"
            );
            assert_eq!(
                requests.load(SeqCst),
                1,
                "no OAuth discovery, redirect fetch, or same-origin userinfo POST"
            );
            ts.stop(&Context::background()).await.ok();
        }
    }

    // ---- Port of TestSessionRemotePrivateNetworkPolicy ----
    // 🔁 Go dials "sse" and the guard rejects at dial time; this port's guard
    // is the pre-dial literal/localhost check in initialize, so the arm runs
    // "streamable" against 127.0.0.1.

    #[tokio::test]
    async fn private_network_policy() {
        let requests = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests_serve = requests.clone();
        tokio::spawn(async move {
            let app = axum::Router::new().fallback(axum::routing::any(move || {
                let requests = requests_serve.clone();
                async move {
                    requests.fetch_add(1, SeqCst);
                    axum::http::StatusCode::OK
                }
            }));
            axum::serve(listener, app).await.unwrap();
        });
        let url = format!("http://{addr}/mcp");
        let ts = Toolset::new_session_remote("restricted", &url, "streamable", BTreeMap::new());
        let err = ts
            .start(&Context::background())
            .await
            .expect_err("private endpoint must be refused");
        assert!(err.to_string().contains("private address"), "{err}");
        assert_eq!(requests.load(SeqCst), 0);
        ts.stop(&Context::background()).await.ok();
    }

    // ---- Port of TestSessionRemoteCloseDeadlineAndNoReconnect ----
    // 🔁 Go runs both transports; the port runs the streamable arm.

    #[derive(Clone, Default)]
    struct WaitServer {
        called: Arc<Notify>,
        release: CancellationToken,
    }

    impl rmcp::ServerHandler for WaitServer {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
        }
        async fn list_tools(
            &self,
            _: Option<PaginatedRequestParams>,
            _: RequestContext<RoleServer>,
        ) -> Result<ListToolsResult, ErrorData> {
            Ok(ListToolsResult::with_all_items(vec![tool_def("wait")]))
        }
        async fn call_tool(
            &self,
            _: CallToolRequestParams,
            ctx: RequestContext<RoleServer>,
        ) -> Result<CallToolResponse, ErrorData> {
            // Go: close(called), then block until the request ctx dies or
            // release closes.
            self.called.notify_one();
            tokio::select! {
                _ = self.release.cancelled() => {}
                _ = ctx.ct.cancelled() => {}
            }
            Ok(CallToolResult::success(vec![ContentBlock::text("released")]).into())
        }
    }

    #[tokio::test]
    async fn close_deadline_and_no_reconnect() {
        let srv = WaitServer::default();
        let requests = Arc::new(AtomicUsize::new(0));
        let app = axum::Router::new()
            .fallback_service(mcp_service(srv.clone()))
            .layer(axum::middleware::from_fn_with_state(
                requests.clone(),
                count_mw,
            ));
        let url = spawn_router(app).await;
        let ts =
            Toolset::new_session_remote_unguarded("client", &url, "streamable", BTreeMap::new());
        let ctx = Context::background();
        ts.start(&ctx).await.expect("Start");
        let tools = ts.list_tools(&ctx).await.expect("Tools");
        assert_eq!(tools.len(), 1);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        {
            let ts = ts.clone();
            let name = tools[0].name.clone();
            tokio::spawn(async move {
                let _ = ts
                    .call_tool(&Context::background(), &call(&name, "{}"))
                    .await;
                let _ = done_tx.send(());
            });
        }
        tokio::time::timeout(Duration::from_secs(5), srv.called.notified())
            .await
            .expect("tool not called");
        // Go: Stop with a 100ms deadline; the error is ignored, teardown
        // drains in the background.
        let stop_ctx = Context::background();
        let timer = stop_ctx.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            timer.cancel();
        });
        let _ = ts.stop(&stop_ctx).await;
        tokio::time::timeout(Duration::from_secs(5), done_rx)
            .await
            .expect("close did not join call")
            .ok();
        let before = requests.load(SeqCst);
        ts.call_tool(&Context::background(), &call(&tools[0].name, "{}"))
            .await
            .expect_err("stopped toolset must not serve calls");
        assert_eq!(
            before,
            requests.load(SeqCst),
            "stopped toolset must not reach the server"
        );
        srv.release.cancel();
    }

    // ---- Port of TestSessionRemoteLegacyDelete ----
    // 🔁 The hand-rolled server answers GET with 405: rmcp starts a GET stream
    // listener after a legacy initialize that carries a session id (version
    // 2025-11-25 < 2026-07-28) and tolerates 405; go-sdk sends no GET, so
    // Go's server has no such arm. The "server/discover" error arm stays for
    // parity, though the legacy client never sends discover.

    #[derive(Clone)]
    struct LegacyServer {
        deleted: Arc<Notify>,
        session_header: Arc<Mutex<Option<String>>>,
        stall: bool,
    }

    async fn legacy_handler(
        axum::extract::State(s): axum::extract::State<LegacyServer>,
        req: axum::extract::Request,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        if req.method() == axum::http::Method::DELETE {
            *s.session_header.lock().unwrap() = req
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            s.deleted.notify_one();
            if s.stall {
                // Go: hold until the client goes away.
                std::future::pending::<()>().await;
            }
            return axum::http::StatusCode::OK.into_response();
        }
        if req.method() == axum::http::Method::GET {
            return axum::http::StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        let method = v.get("method").and_then(Value::as_str).unwrap_or("");
        match method {
            "initialize" => {
                let mut resp = axum::Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "legacy", "version": "1"}
                    }
                }))
                .into_response();
                resp.headers_mut()
                    .insert("mcp-session-id", HeaderValue::from_static("owned"));
                resp
            }
            "server/discover" => axum::Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": "legacy"}
            }))
            .into_response(),
            _ => axum::http::StatusCode::ACCEPTED.into_response(),
        }
    }

    #[tokio::test]
    async fn legacy_delete() {
        for stall in [false, true] {
            let server = LegacyServer {
                deleted: Arc::new(Notify::new()),
                session_header: Arc::new(Mutex::new(None)),
                stall,
            };
            let app = axum::Router::new()
                .fallback(axum::routing::any(legacy_handler))
                .with_state(server.clone());
            let url = spawn_router(app).await;
            let ts = Toolset::new_session_remote_unguarded(
                "legacy",
                &url,
                "streamable",
                BTreeMap::new(),
            );
            ts.start(&Context::background()).await.expect("Start");
            let stop_ctx = Context::background();
            let timer = stop_ctx.cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                timer.cancel();
            });
            let stopped = ts.stop(&stop_ctx).await;
            if stall {
                // Go: context.DeadlineExceeded; this port's stop barrier
                // reports caller cancellation as the Canceled sentinel.
                let err = stopped.expect_err("stalled DELETE must trip the deadline");
                assert!(matches!(err, ruagent_core::Error::Cancelled), "{err}");
            } else {
                stopped.expect("graceful Stop");
            }
            tokio::time::timeout(Duration::from_secs(5), server.deleted.notified())
                .await
                .expect("graceful DELETE never attempted");
            assert_eq!(
                server.session_header.lock().unwrap().as_deref(),
                Some("owned")
            );
        }
    }

    // ---- 🔁 Rescope of TestSessionRemoteFailedSubscriptionCleanup ----
    // Go breaks the events extension's `subscriptions/listen` stream to fail
    // a started connection; that extension has no counterpart here, and rmcp
    // treats post-handshake request failures as request failures, not
    // connection failures. The portable failure point is the handshake
    // itself: a server that accepts `initialize` but rejects
    // `notifications/initialized` kills the transport worker right after the
    // session is established. The port asserts the invariants Go does: the
    // toolset never becomes Ready, Stop drains, the connection is not
    // re-established, and the request count stays stable. Go additionally
    // asserts the internal `http.closed` drain flag and that the broken
    // stream's request context dies; neither has an observable hook here —
    // initialize's error arm drains through `http.wait()` instead.

    #[derive(Clone, Default)]
    struct BrokenServer {
        requests: Arc<AtomicUsize>,
        initializes: Arc<AtomicUsize>,
    }

    async fn broken_handler(
        axum::extract::State(s): axum::extract::State<BrokenServer>,
        req: axum::extract::Request,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        s.requests.fetch_add(1, SeqCst);
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        let method = v.get("method").and_then(Value::as_str).unwrap_or("");
        match method {
            "initialize" => {
                s.initializes.fetch_add(1, SeqCst);
                let mut resp = axum::Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {"listChanged": true}},
                        "serverInfo": {"name": "broken", "version": "1"}
                    }
                }))
                .into_response();
                resp.headers_mut()
                    .insert("mcp-session-id", HeaderValue::from_static("owned"));
                resp
            }
            // The handshake's notification must succeed; a failure here kills
            // the worker after the session was established, which is the
            // closest rmcp counterpart to Go's broken subscription stream.
            "notifications/initialized" => {
                axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
            _ => axum::http::StatusCode::ACCEPTED.into_response(),
        }
    }

    #[tokio::test]
    async fn failed_connection_cleans_up_without_reconnect() {
        let srv = BrokenServer::default();
        let app = axum::Router::new()
            .fallback(axum::routing::any(broken_handler))
            .with_state(srv.clone());
        let url = spawn_router(app).await;
        let ts =
            Toolset::new_session_remote_unguarded("client", &url, "streamable", BTreeMap::new());
        ts.start(&Context::background())
            .await
            .expect_err("failed handshake must surface");
        assert!(!ts.is_started(), "failed connection must not be Ready");
        // Go: `_ = ts.Stop(t.Context())` — Stop drains a failed connection.
        let _ = tokio::time::timeout(Duration::from_secs(5), ts.stop(&Context::background()))
            .await
            .expect("Stop must drain a failed connection");
        assert_eq!(
            srv.initializes.load(SeqCst),
            1,
            "failed connection must not reconnect"
        );
        let before = srv.requests.load(SeqCst);
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            srv.requests.load(SeqCst),
            before,
            "failed connection must stay idle"
        );
    }

    // ---- Port of TestSessionRemoteDoesNotResumeInterruptedStream ----
    // 🔁 Deviations: Go's catch-all POST arm is 405, which also hits
    // notifications/initialized — go-sdk tolerates that, but rmcp fails the
    // handshake on any POST error — so the catch-all is 202. The initialize
    // reply carries no Mcp-Session-Id (as in Go), which also keeps rmcp's GET
    // listener from ever starting.

    #[derive(Clone, Default)]
    struct ResumeServer {
        gets: Arc<AtomicUsize>,
    }

    async fn resume_handler(
        axum::extract::State(s): axum::extract::State<ResumeServer>,
        req: axum::extract::Request,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        if req.method() == axum::http::Method::GET {
            s.gets.fetch_add(1, SeqCst);
            return axum::http::StatusCode::NOT_FOUND.into_response();
        }
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        let method = v.get("method").and_then(Value::as_str).unwrap_or("");
        match method {
            "initialize" => axum::Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "resume", "version": "1"}
                }
            }))
            .into_response(),
            "tools/list" => {
                // A resumable stream ends before its RPC result arrives.
                axum::response::Response::builder()
                    .header(http::header::CONTENT_TYPE, "text/event-stream")
                    .body(axum::body::Body::from(
                        "id: resume-token\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{\"progressToken\":\"1\",\"progress\":0}}\n\n",
                    ))
                    .unwrap()
            }
            _ => axum::http::StatusCode::ACCEPTED.into_response(),
        }
    }

    #[tokio::test]
    async fn does_not_resume_interrupted_stream() {
        let srv = ResumeServer::default();
        let app = axum::Router::new()
            .fallback(axum::routing::any(resume_handler))
            .with_state(srv.clone());
        let url = spawn_router(app).await;
        let ts =
            Toolset::new_session_remote_unguarded("client", &url, "streamable", BTreeMap::new());
        ts.start(&Context::background()).await.expect("Start");
        ts.list_tools(&Context::background())
            .await
            .expect_err("interrupted stream must surface");
        assert_eq!(
            srv.gets.load(SeqCst),
            0,
            "SDK must not resume a client-owned SSE stream"
        );
        ts.stop(&Context::background()).await.ok();
    }

    // ---- Port of TestSessionRemoteStartAfterStop ----
    // 🔁 Go runs both transports; the port runs the streamable arm.

    #[derive(Clone, Default)]
    struct PingServer;

    impl rmcp::ServerHandler for PingServer {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
        }
        async fn list_tools(
            &self,
            _: Option<PaginatedRequestParams>,
            _: RequestContext<RoleServer>,
        ) -> Result<ListToolsResult, ErrorData> {
            Ok(ListToolsResult::with_all_items(vec![tool_def("ping")]))
        }
        async fn call_tool(
            &self,
            _: CallToolRequestParams,
            _: RequestContext<RoleServer>,
        ) -> Result<CallToolResponse, ErrorData> {
            Ok(CallToolResult::success(vec![ContentBlock::text("pong")]).into())
        }
    }

    #[tokio::test]
    async fn start_after_stop() {
        let app = axum::Router::new().fallback_service(mcp_service(PingServer));
        let url = spawn_router(app).await;
        let ts =
            Toolset::new_session_remote_unguarded("client", &url, "streamable", BTreeMap::new());
        for _ in 0..3 {
            ts.start(&Context::background()).await.expect("Start");
            let ctx = Context::background();
            let tools = ts.list_tools(&ctx).await.expect("Tools");
            assert_eq!(tools.len(), 1);
            let result = ts
                .call_tool(&ctx, &call(&tools[0].name, "{}"))
                .await
                .expect("call");
            assert_eq!(result.output, "pong");
            ts.stop(&Context::background()).await.expect("Stop");
        }
        ts.stop(&Context::background()).await.expect("final Stop");
    }
}
