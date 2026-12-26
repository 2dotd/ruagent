//! Port of `pkg/tools/mcp/session_remote.go`: the streamable-HTTP request
//! wrapper (`sessionRemoteHTTP`, lines 208-261) and its error sanitizer
//! (`sessionRemoteError`, lines 191-206).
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

// Staged port: NewSessionRemoteToolset, Initialize, Close/Stop, legacy SSE
// and session_remote_client are later slices (house pattern: oauth_http.rs).
#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ruagent_core::Context;
use ruagent_tools::lifecycle;
use tokio::sync::oneshot;
use url::Url;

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

/// Go `sessionRemoteBody` (session_remote.go:252): the response body whose
/// completion finishes the in-flight request. Reads fail once the owning
/// context is canceled (Go surfaces the context error from `Read`).
pub(crate) struct SessionRemoteBody {
    /// Per-request context (Go `ctx2`): cancels with the session context.
    ctx: Context,
    resp: reqwest::Response,
    finish: Finish,
}

impl std::fmt::Debug for SessionRemoteBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRemoteBody")
            .field("status", &self.resp.status())
            .finish_non_exhaustive()
    }
}

impl SessionRemoteBody {
    /// Go `resp.StatusCode`.
    pub(crate) fn status(&self) -> reqwest::StatusCode {
        self.resp.status()
    }

    /// Go `resp.Header`.
    pub(crate) fn headers(&self) -> &reqwest::header::HeaderMap {
        self.resp.headers()
    }

    /// Go `io.ReadAll(response.Body)`: streams the body to completion;
    /// cancellation of the owning context fails the read.
    pub(crate) async fn read_all(&mut self) -> lifecycle::Result<Vec<u8>> {
        let mut out: Vec<u8> = Vec::new();
        loop {
            tokio::select! {
                chunk = self.resp.chunk() => match chunk {
                    Ok(Some(chunk)) => out.extend_from_slice(&chunk),
                    Ok(None) => return Ok(out),
                    Err(e) => return Err(lifecycle::Error::foreign(e)),
                },
                _ = self.ctx.cancelled() => return Err(lifecycle::Error::canceled()),
            }
        }
    }

    /// Go `sessionRemoteBody.Close` (session_remote.go:258): finish the
    /// in-flight request. Go's Close returns the underlying body's close
    /// error; dropping a reqwest body cannot fail, so this is infallible.
    pub(crate) fn close(self) {
        self.finish.run();
    }
}

impl Drop for SessionRemoteBody {
    /// RAII net: Go requires an explicit `Close`; dropping also finishes
    /// the request so [`SessionRemoteHttp::wait`] cannot hang on a body
    /// the caller forgot. `close` remains the Go-shaped call.
    fn drop(&mut self) {
        self.finish.run();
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
            resp,
            finish,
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

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::Method;

    /// httptest stand-in (Go test lines 261-265): 200 + flushed headers,
    /// body stream that never yields — the connection stays open until the
    /// client goes away (Go: `<-r.Context().Done()`).
    async fn hold() -> axum::response::Response {
        axum::response::Response::new(axum::body::Body::from_stream(
            futures::stream::pending::<Result<Vec<u8>, std::convert::Infallible>>(),
        ))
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
        let request =
            || reqwest::Request::new(Method::GET, Url::parse(&endpoint).unwrap());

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
                .round_trip(reqwest::Request::new(Method::GET, Url::parse(&target).unwrap()))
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
        assert!(session_remote_error(lifecycle::Error::canceled())
            .is(lifecycle::Sentinel::Canceled));
        assert!(
            session_remote_error(lifecycle::Error::sentinel(
                lifecycle::Sentinel::DeadlineExceeded
            ))
            .is(lifecycle::Sentinel::DeadlineExceeded)
        );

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
        req.headers_mut().insert(
            "x-test",
            reqwest::header::HeaderValue::from_static("base"),
        );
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
}