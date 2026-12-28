//! Port of `pkg/tools/mcp/oauthflow/server.go`: the loopback callback
//! server that binds 127.0.0.1, hands the authorization URL to the browser
//! opener, and waits for the provider's `/callback` redirect.
//!
//! Deviations from Go (docs/port/mcp.md):
//! - Go's `http.Server`/`ServeMux` map onto a hyper-util auto connection
//!   over a tokio listener: an accept-loop task spawns one
//!   `serve_connection` task per connection. Go's `Server.Shutdown`
//!   (bounded graceful wait) + `Server.Close` (force) map onto a
//!   `tokio::sync::watch` shutdown signal + a timeout-bounded await of the
//!   per-connection join handles, with `JoinHandle::abort` on timeout as
//!   the force path (aborting drops the connection socket, like
//!   `server.Close`). The graceful mechanism mirrors hyper-util's
//!   `GracefulShutdown` but is hand-rolled so the accept loop can stop
//!   subscribing before the signal is sent — a `watch` receiver that
//!   subscribes late misses the change (the footgun hyper-util's
//!   `GracefulShutdown` docs call out).
//! - Go's `ReadTimeout`/`WriteTimeout` (10s) and the `traceCallback` span
//!   are skipped: no Go test covers them.
//! - Go asserts the listener address is a `*net.TCPAddr`; every Rust
//!   `CallbackListener` is TCP by construction, so that branch has no
//!   counterpart.
//! - `PrepareAuthorization` is async in Rust (Go's is sync because
//!   net/http blocks); it returns a boxed future.
//! - Go's `net.ListenConfig.Listen` closure seam becomes a plain
//!   `TcpListener::bind` in the public entry plus the generic
//!   `request_authorization_code_with` for tests (which transfer a
//!   pre-bound listener, matching Go's `RequestAuthorizationCodeOnListener-
//!   ForTesting`).

use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use anyhow::{anyhow, Result};
use bytes::Bytes;
use futures::future::BoxFuture;
use http_body_util::Full;
use ruagent_core::Context;
use ruagent_tools::lifecycle;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::constant_time_state_equal;

/// Go `CallbackAddress` (server.go:24): the bound loopback endpoint for one
/// authorization. Contains no server resources; may be retained after the
/// flow returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CallbackAddress {
    port: u16,
}

impl CallbackAddress {
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    /// Go `RedirectURI`.
    pub(crate) fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/callback", self.port)
    }

    /// Go `ResolveRedirectURI`: substitutes the bound port without
    /// rewriting the override.
    pub(crate) fn resolve_redirect_uri(&self, configured: &str) -> String {
        build_redirect_uri(configured, &self.redirect_uri(), self.port)
    }
}

/// Go `AuthorizationRequest` (server.go:37): prepared after the callback
/// endpoint is bound.
#[derive(Debug, Clone)]
pub(crate) struct AuthorizationRequest {
    pub url: String,
    pub state: String,
}

/// Go `PrepareAuthorization` (server.go:44): resolves credentials and
/// builds the authorization URL. It must honor ctx, including when serving
/// fails. Deviation: async in Rust (boxed future) because the credential
/// resolution (DCR) and metadata discovery are async reqwest calls.
pub(crate) type PrepareAuthorization = Arc<
    dyn Fn(Context, CallbackAddress) -> BoxFuture<'static, Result<AuthorizationRequest>>
        + Send
        + Sync,
>;

/// Go `BrowserOpener` (oauthflow.go:80): opens the URL in the user's
/// default browser. The seam through which `request_authorization_code`
/// delivers the authorization URL; tests replace it to capture the URL
/// without launching a real browser.
pub(crate) type BrowserOpener =
    Arc<dyn Fn(&Context, &str) -> BoxFuture<'static, Result<()>> + Send + Sync>;

/// Production opener: Go `browser.Open` via the platform crate.
fn default_browser_opener() -> BrowserOpener {
    Arc::new(|ctx, url| {
        // Own the borrowed args: the returned future is 'static.
        let ctx = ctx.clone();
        let url = url.to_string();
        Box::pin(async move {
            ruagent_platform::chatgpt::open_browser(&ctx, &url)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            Ok(())
        })
    })
}

fn opener_slot() -> &'static RwLock<BrowserOpener> {
    static SLOT: OnceLock<RwLock<BrowserOpener>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(default_browser_opener()))
}

/// Go `*browserOpener.Load()` (oauthflow.go:85): the process-wide opener.
pub(crate) fn browser_opener() -> BrowserOpener {
    opener_slot().read().unwrap().clone()
}

/// Go `SetBrowserOpenerForTesting` (oauthflow.go:96): replaces the browser
/// opener and returns a function restoring the previous one. Exists only so
/// tests can intercept the authorization URL without launching a real
/// browser. Never call it in production code.
pub(crate) fn set_browser_opener_for_testing(opener: BrowserOpener) -> impl FnOnce() {
    let prev = {
        let mut slot = opener_slot().write().unwrap();
        std::mem::replace(&mut *slot, opener)
    };
    move || {
        *opener_slot().write().unwrap() = prev;
    }
}

/// Go `callbackResult` (server.go:50).
#[derive(Default)]
struct CallbackResult {
    code: String,
    state: String,
    err: Option<anyhow::Error>,
}

/// Go `callbackHandler` (server.go:55): belongs to one invocation, never to
/// a reusable server object.
struct CallbackHandler {
    expected_state: OnceLock<String>,
    claimed: AtomicBool,
    result: mpsc::Sender<CallbackResult>,
}

impl CallbackHandler {
    /// Go `deliver` (server.go:262): attempts to publish `r` on the result
    /// channel without blocking. The first callback wins (returns true);
    /// later callbacks (stale browser tabs, duplicate clicks, any local
    /// process probing the loopback port) are dropped on the floor (returns
    /// false) instead of pinning the HTTP handler on a full channel.
    fn deliver(&self, r: CallbackResult) -> bool {
        if self
            .claimed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        // One winner and a size-one buffer; no receiver is required. Go's
        // blocking send can't block here, so `try_send` (ignoring a closed
        // receiver — the buffered value is simply unread, like Go) matches.
        let _ = self.result.try_send(r);
        true
    }
}

/// Go `handleCallback` (server.go:172): pure decision function returning
/// `(status, body, content_type)`. The hyper service and the handler unit
/// tests both drive it directly with the raw query string.
fn handle_callback(handler: &CallbackHandler, raw_query: &str) -> (u16, String, &'static str) {
    let get = |key: &str| first_query_value(raw_query, key);

    if let Some(err_msg_only) = nonempty(get("error")) {
        let mut err_msg = err_msg_only;
        if let Some(err_desc) = nonempty(get("error_description")) {
            err_msg = format!("{err_msg}: {err_desc}");
        }

        if !handler.deliver(CallbackResult {
            err: Some(anyhow!("OAuth error: {err_msg}")),
            ..Default::default()
        }) {
            return already_processed();
        }

        return (
            400,
            FAILED_HTML.replace("%s", &escape_html(&err_msg)),
            "text/html; charset=utf-8",
        );
    }

    let code = get("code");
    let state = get("state");

    if code.is_empty() {
        if !handler.deliver(CallbackResult {
            err: Some(anyhow!("no authorization code received")),
            ..Default::default()
        }) {
            return already_processed();
        }
        return (
            400,
            "No authorization code received".to_string(),
            "text/plain; charset=utf-8",
        );
    }

    // Verify state parameter for CSRF protection. Reject the callback if
    // the expected state has not been set yet (i.e. the callback arrived
    // before preparation completed).
    let expected = handler.expected_state.get();
    if expected.is_none_or(|want| !constant_time_state_equal(&state, want)) {
        // Don't leak whether a flow is in progress: respond identically
        // regardless of whether deliver succeeded.
        let _ = handler.deliver(CallbackResult {
            err: Some(anyhow!(
                "OAuth state mismatch (possible CSRF attempt or stale callback)"
            )),
            ..Default::default()
        });
        return (
            400,
            "Invalid state parameter".to_string(),
            "text/plain; charset=utf-8",
        );
    }

    if !handler.deliver(CallbackResult {
        code: code.clone(),
        state: state.clone(),
        err: None,
    }) {
        // A previous callback already won the race. Tell the browser the
        // flow is already complete instead of misleadingly claiming this
        // stray request succeeded.
        return already_processed();
    }

    (200, SUCCESS_HTML.to_string(), "text/html; charset=utf-8")
}

fn nonempty(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Go `writeAlreadyProcessed` (server.go:296): responds to a stray
/// duplicate callback with HTTP 409 Conflict and a short HTML page.
fn already_processed() -> (u16, String, &'static str) {
    (
        409,
        ALREADY_PROCESSED_HTML.to_string(),
        "text/html; charset=utf-8",
    )
}

fn first_query_value(raw_query: &str, key: &str) -> String {
    url::form_urlencoded::parse(raw_query.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// Go `html.EscapeString` (std html): the five entities Go escapes.
fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\'' => out.push_str("&#39;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

const FAILED_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
    <title>Authorization Failed</title>
    <style>
        body { font-family: Arial, sans-serif; padding: 50px; text-align: center; }
        .error { color: #d32f2f; }
    </style>
</head>
<body>
    <h1 class="error">Authorization Failed</h1>
    <p>%s</p>
    <p>You can close this window.</p>
</body>
</html>"#;

const SUCCESS_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
    <title>Authorization Successful</title>
    <style>
        body { font-family: Arial, sans-serif; padding: 50px; text-align: center; }
        .success { color: #388e3c; }
    </style>
</head>
<body>
    <h1 class="success">Authorization Successful!</h1>
    <p>You have successfully authorized the application.</p>
    <p>You can close this window and return to the application.</p>
</body>
</html>"#;

const ALREADY_PROCESSED_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
    <title>Authorization Already Processed</title>
    <style>
        body { font-family: Arial, sans-serif; padding: 50px; text-align: center; }
    </style>
</head>
<body>
    <h1>Authorization Already Processed</h1>
    <p>This authorization callback has already been handled.</p>
    <p>You can close this window.</p>
</body>
</html>"#;

/// Go `buildRedirectURI` (server.go:163): leaves configured redirect
/// overrides otherwise untouched.
fn build_redirect_uri(configured: &str, fallback: &str, port: u16) -> String {
    if configured.is_empty() {
        return fallback.to_string();
    }
    configured.replace("${callbackPort}", &port.to_string())
}

/// A bound loopback listener the callback server can serve. Implementations:
/// `tokio::net::TcpListener` (production and the transferred-listener test)
/// plus test doubles that simulate a closed listener and a gated write.
pub(crate) trait CallbackListener: Send + 'static {
    /// The accepted connection's IO half.
    type Io: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    /// Go `listener.Accept()`.
    fn accept(&self) -> BoxFuture<'_, std::io::Result<Self::Io>>;

    /// Go `listener.Addr()` (TCP).
    fn local_addr(&self) -> std::io::Result<SocketAddr>;
}

impl CallbackListener for tokio::net::TcpListener {
    type Io = tokio::net::TcpStream;

    fn accept(&self) -> BoxFuture<'_, std::io::Result<Self::Io>> {
        Box::pin(async move {
            let (stream, _peer) = self.accept().await?;
            Ok(stream)
        })
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        tokio::net::TcpListener::local_addr(self)
    }
}

/// Go `RequestAuthorizationCode` (server.go:63): binds the requested
/// loopback port (0 selects a free port), prepares authorization, opens the
/// browser and waits for the callback. All listener, serving and
/// request-handler resources are joined before return.
pub(crate) async fn request_authorization_code(
    ctx: Context,
    port: u16,
    prepare: PrepareAuthorization,
) -> Result<(String, String)> {
    if ctx.is_cancelled() {
        return Err(canceled_error());
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| anyhow!("failed to start callback server: {e}"))?;
    request_authorization_code_with(
        ctx,
        listener,
        prepare,
        browser_opener(),
        Duration::from_secs(5),
    )
    .await
}

/// Go `RequestAuthorizationCodeOnListenerForTesting` (server.go:69):
/// transfers a reserved loopback listener into the flow without a
/// close/rebind race. Never use in production.
pub(crate) async fn request_authorization_code_on_listener_for_testing(
    ctx: Context,
    listener: tokio::net::TcpListener,
    prepare: PrepareAuthorization,
) -> Result<(String, String)> {
    // Go: `defer listener.Close()` — the listener is owned by the flow and
    // dropped on every return path.
    request_authorization_code_with(
        ctx,
        listener,
        prepare,
        browser_opener(),
        Duration::from_secs(5),
    )
    .await
}

/// Go `requestAuthorizationCode` (server.go:75) minus the `listen` closure:
/// the listener arrives pre-bound (the public entry binds, the testing
/// transfer hands one over).
pub(crate) async fn request_authorization_code_with<L: CallbackListener>(
    ctx: Context,
    listener: L,
    prepare: PrepareAuthorization,
    opener: BrowserOpener,
    shutdown_timeout: Duration,
) -> Result<(String, String)> {
    if ctx.is_cancelled() {
        return Err(canceled_error());
    }

    let addr = listener.local_addr()?;
    let address = CallbackAddress { port: addr.port() };

    let run_ctx = ctx.child();
    let (result_tx, mut result_rx) = mpsc::channel(1);
    let handler = Arc::new(CallbackHandler {
        expected_state: OnceLock::new(),
        claimed: AtomicBool::new(false),
        result: result_tx,
    });

    // Serve-failure cause, Go's `context.WithCancelCause` cause slot.
    let serve_err: Arc<Mutex<Option<anyhow::Error>>> = Arc::new(Mutex::new(None));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let closing = Arc::new(AtomicBool::new(false));
    // Go's `gate`/`closing` pair, extended to cover the subscribe-vs-send
    // race: a connection's watch receiver must subscribe before cleanup
    // sets `closing` and sends the signal, or it misses the graceful
    // shutdown entirely.
    let gate = Arc::new(Mutex::new(false));
    let conns: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));

    let accept_handle = {
        let serve_err = serve_err.clone();
        let run_ctx = run_ctx.clone();
        let handler = handler.clone();
        let closing = closing.clone();
        let gate = gate.clone();
        let conns = conns.clone();
        let shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut shutdown_rx = shutdown_rx;
            let builder =
                hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    accepted = listener.accept() => {
                        let io = match accepted {
                            Ok(io) => io,
                            Err(e) => {
                                // Go: Serve error other than ErrServerClosed
                                // cancels with "callback server failed".
                                // A listener we already closed via the
                                // shutdown signal exits quietly.
                                if closing.load(Ordering::Acquire) {
                                    break;
                                }
                                *serve_err.lock().unwrap() =
                                    Some(anyhow!("callback server failed: {e}"));
                                run_ctx.cancel.cancel();
                                break;
                            }
                        };
                        let mut rx = {
                            let g = gate.lock().unwrap();
                            if *g {
                                break;
                            }
                            shutdown_rx.clone()
                        };
                        // Per-connection service: Go's mux handler closure
                        // (server.go:107-116) plus the /callback route.
                        let service = {
                            let handler = handler.clone();
                            let closing = closing.clone();
                            hyper::service::service_fn(
                                move |req: hyper::Request<hyper::body::Incoming>| {
                                    let handler = handler.clone();
                                    let closing = closing.clone();
                                    async move {
                                        if closing.load(Ordering::Acquire) {
                                            // Go drops the request silently
                                            // once closing is set.
                                            return Ok::<_, Infallible>(
                                                http::Response::new(Full::<Bytes>::from(Bytes::new())),
                                            );
                                        }
                                        if req.uri().path() != "/callback" {
                                            let response = http::Response::builder()
                                                .status(404u16)
                                                .body(Full::<Bytes>::from(Bytes::new()))
                                                .unwrap();
                                            return Ok(response);
                                        }
                                        let query = req.uri().query().unwrap_or("").to_string();
                                        let (status, body, content_type) =
                                            handle_callback(&handler, &query);
                                        let response = http::Response::builder()
                                            .status(status)
                                            .header(hyper::header::CONTENT_TYPE, content_type)
                                            .body(Full::<Bytes>::from(Bytes::from(body)))
                                            .unwrap();
                                        Ok(response)
                                    }
                                },
                            )
                        };
                        let conn = builder
                            .serve_connection(hyper_util::rt::TokioIo::new(io), service)
                            .into_owned();
                        let handle = tokio::spawn(async move {
                            let mut conn = pin!(conn);
                            // Race completion against the shutdown signal.
                            // On signal, graceful shutdown then drain: Go's
                            // Shutdown waits for the active request (including
                            // its response write) to finish before the
                            // connection closes.
                            let signaled = tokio::select! {
                                r = conn.as_mut() => {
                                    if let Err(err) = r {
                                        tracing::debug!(error = %err, "callback connection error");
                                    }
                                    false
                                }
                                _ = rx.changed() => true,
                            };
                            if signaled {
                                conn.as_mut().graceful_shutdown();
                                let _ = conn.await;
                            }
                        });
                        conns.lock().unwrap().push(handle);
                    }
                }
            }
            // The listener drops here — Go's `listener.Close()` in cleanup.
        })
    };

    let result = async {
        // Go: `context.Cause(runCtx)` before prepare.
        if let Some(e) = cause(&run_ctx, &serve_err) {
            return Err(e);
        }

        let request = prepare(run_ctx.clone(), address).await;
        if let Some(e) = cause(&run_ctx, &serve_err) {
            return Err(e);
        }
        let request = request?;

        if request.state.is_empty() {
            return Err(anyhow!("OAuth expected state must not be empty"));
        }
        let _ = handler.expected_state.set(request.state.clone());

        if let Err(e) = opener(&run_ctx, &request.url).await {
            if let Some(ce) = cause(&run_ctx, &serve_err) {
                return Err(ce);
            }
            return Err(e);
        }

        tokio::select! {
            _ = run_ctx.cancelled() => {
                Err(cause(&run_ctx, &serve_err).unwrap_or_else(canceled_error))
            }
            received = result_rx.recv() => {
                match received {
                    Some(r) => {
                        // Go: `context.Cause(runCtx)` wins even after a
                        // result arrived.
                        if let Some(e) = cause(&run_ctx, &serve_err) {
                            return Err(e);
                        }
                        match r.err {
                            Some(e) => Err(e),
                            None => Ok((r.code, r.state)),
                        }
                    }
                    None => Err(anyhow!("callback result channel closed unexpectedly")),
                }
            }
        }
    }
    .await;

    // Go cleanup defer (server.go:126-140): bounded graceful shutdown,
    // force-close on timeout, close listener, join serve, wait requests.
    {
        let mut g = gate.lock().unwrap();
        *g = true;
        closing.store(true, Ordering::Release);
    }
    let _ = shutdown_tx.send(true);

    let mut handles: Vec<JoinHandle<()>> = {
        let mut conns = conns.lock().unwrap();
        conns.retain(|h| !h.is_finished());
        std::mem::take(&mut *conns)
    };
    let wait = async {
        for h in &mut handles {
            let _ = h.await;
        }
    };
    let timed_out = tokio::time::timeout(shutdown_timeout, wait).await.is_err();
    if timed_out {
        tracing::warn!("Forcing callback server shutdown");
        for h in &mut handles {
            // Aborting drops the connection future and with it the socket —
            // Go's `server.Close()` force path.
            h.abort();
        }
    }
    // Join the accept task (Go's `<-served`); it owns and drops the
    // listener, releasing the port before return.
    let _ = accept_handle.await;

    result
}

/// Go `context.Cause(runCtx)`: the serve-failure cause first, else the
/// canceled sentinel when the run context is canceled.
fn cause(run_ctx: &Context, serve_err: &Mutex<Option<anyhow::Error>>) -> Option<anyhow::Error> {
    if let Some(e) = serve_err.lock().unwrap().take() {
        return Some(e);
    }
    if run_ctx.is_cancelled() {
        return Some(canceled_error());
    }
    None
}

/// Go `context.Canceled` via the lifecycle sentinel ("context canceled").
fn canceled_error() -> anyhow::Error {
    lifecycle::Error::canceled().into()
}

// ---------------------------------------------------------------------------
// Tests: 1:1 port of `pkg/tools/mcp/oauthflow/server_test.go`. Go's
// httptest.Server/client stands in for reqwest against the flow's own
// loopback callback server (no real browser, no external network);
// Go's `(&net.ListenConfig{}).Listen` seam maps to the pre-bound
// `tokio::net::TcpListener` the `_with` variants take.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use std::error::Error as StdError;
    use std::io;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context as TaskContext, Poll, Waker};
    use std::time::Duration;

    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::watch;
    use tokio_util::sync::CancellationToken;

    use ruagent_core::Context;
    use ruagent_tools::lifecycle;

    use super::*;

    /// Go `errors.New(kind)` sentinels in TestRequestAuthorizationCodeFailuresReleasePort.
    #[derive(Debug)]
    struct FlowFailure(String);

    impl std::fmt::Display for FlowFailure {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }
    impl StdError for FlowFailure {}

    /// Go `require.ErrorIs` over an anyhow chain (house pattern: oauth.rs).
    fn chain_has<E: StdError + 'static>(e: &anyhow::Error) -> bool {
        e.chain()
            .any(|l| ruagent_tools::errors::find::<E>(l).is_some())
    }

    /// Go `require.ErrorIs(t, err, context.Canceled)`.
    fn assert_canceled(err: &anyhow::Error) {
        let l = err
            .downcast_ref::<lifecycle::Error>()
            .unwrap_or_else(|| panic!("root error is lifecycle::Error, got {err:?}"));
        assert!(l.is(lifecycle::Sentinel::Canceled), "not Canceled: {err:?}");
    }

    /// Go `assertCallbackPortReleased` (server_test.go:264).
    fn assert_callback_port_released(port: u16) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", port))
            .unwrap_or_else(|e| panic!("callback port remains bound ({port}): {e}"));
        drop(listener);
    }

    /// Go `TestBuildRedirectURI` (server_test.go:22), 5 rows.
    #[test]
    fn build_redirect_uri_rows() {
        const FALLBACK: &str = "http://127.0.0.1:12345/callback";
        const PORT: u16 = 54321;
        for (override_uri, want) in [
            // empty override falls back
            ("", FALLBACK.to_string()),
            // no placeholder returns override verbatim
            (
                "https://oauth.example.com/callback",
                "https://oauth.example.com/callback".to_string(),
            ),
            // single placeholder is substituted
            (
                "https://oauth.example.com/redirect?port=${callbackPort}",
                "https://oauth.example.com/redirect?port=54321".to_string(),
            ),
            // multiple placeholders all substituted
            (
                "https://host:${callbackPort}/x/${callbackPort}",
                "https://host:54321/x/54321".to_string(),
            ),
            // unrelated dollar sequences are left alone
            (
                "https://x.example/cb?s=$other&p=${callbackPort}",
                "https://x.example/cb?s=$other&p=54321".to_string(),
            ),
        ] {
            assert_eq!(build_redirect_uri(override_uri, FALLBACK, PORT), want);
        }
    }

    /// A test-loopback HTTP client: Go `newTestTransport` + 5s timeout.
    fn test_http_client() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    /// Go `TestRequestAuthorizationCodeSuccess` (server_test.go:81).
    #[tokio::test(flavor = "multi_thread")]
    async fn request_authorization_code_success() {
        let client = test_http_client();
        let port_slot = Arc::new(Mutex::new(0u16));
        let prepare: PrepareAuthorization = {
            let port_slot = port_slot.clone();
            Arc::new(move |_ctx: Context, bound: CallbackAddress| {
                let port_slot = port_slot.clone();
                Box::pin(async move {
                    *port_slot.lock().unwrap() = bound.port();
                    assert!(bound.port() > 0);
                    assert_eq!(
                        bound.resolve_redirect_uri("https://proxy/cb?port=${callbackPort}"),
                        format!("https://proxy/cb?port={}", bound.port())
                    );
                    Ok(AuthorizationRequest {
                        url: format!("{}?code=authcode&state=expected", bound.redirect_uri()),
                        state: "expected".to_string(),
                    })
                })
            })
        };
        let opener: BrowserOpener = {
            let client = client.clone();
            Arc::new(move |_ctx: &Context, url: &str| {
                let client = client.clone();
                let url = url.to_string();
                Box::pin(async move {
                    let response = client.get(url).send().await?;
                    assert_eq!(response.status(), 200);
                    let body = response.text().await?;
                    assert!(body.trim_end().ends_with("</html>"), "body: {body}");
                    Ok(())
                })
            })
        };
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let (code, state) = request_authorization_code_with(
            Context::background(),
            listener,
            prepare,
            opener,
            Duration::from_secs(1),
        )
        .await
        .expect("flow succeeds");
        assert_eq!(code, "authcode");
        assert_eq!(state, "expected");
        assert_callback_port_released(*port_slot.lock().unwrap());
    }

    /// Go `TestRequestAuthorizationCodeOccupiedPort` (server_test.go:108).
    #[tokio::test]
    async fn request_authorization_code_occupied_port() {
        let holder = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = holder.local_addr().unwrap().port();
        let prepare: PrepareAuthorization = Arc::new(|_ctx: Context, _addr: CallbackAddress| {
            Box::pin(async { panic!("prepare called before a successful bind") })
        });
        let err = request_authorization_code(Context::background(), port, prepare)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("failed to start callback server"),
            "got {err:?}"
        );
    }

    /// Go `TestRequestAuthorizationCodeFailuresReleasePort` (server_test.go:121),
    /// 4 subtests as rows.
    #[tokio::test(flavor = "multi_thread")]
    async fn request_authorization_code_failures_release_port() {
        for kind in ["prepare", "empty state", "browser", "cancel"] {
            let ctx = Context::background();
            let port_slot = Arc::new(Mutex::new(0u16));
            let prepare: PrepareAuthorization = {
                let port_slot = port_slot.clone();
                let kind = kind.to_string();
                Arc::new(move |_ctx: Context, bound: CallbackAddress| {
                    let port_slot = port_slot.clone();
                    let kind = kind.clone();
                    Box::pin(async move {
                        *port_slot.lock().unwrap() = bound.port();
                        match kind.as_str() {
                            "prepare" => Err(anyhow::Error::new(FlowFailure(kind))),
                            _ => {
                                // "empty state" clears the state; the rest keep it.
                                let state = if kind == "empty state" {
                                    ""
                                } else {
                                    "expected"
                                };
                                Ok(AuthorizationRequest {
                                    url: "https://auth.example/".to_string(),
                                    state: state.to_string(),
                                })
                            }
                        }
                    })
                })
            };
            let opener: BrowserOpener = {
                let ctx = ctx.clone();
                let kind = kind.to_string();
                Arc::new(move |_ctx: &Context, _url: &str| {
                    let ctx = ctx.clone();
                    let kind = kind.clone();
                    Box::pin(async move {
                        if kind == "browser" {
                            return Err(anyhow::Error::new(FlowFailure(kind)));
                        }
                        // "cancel": the opener cancels the parent context.
                        ctx.cancel.cancel();
                        Ok(())
                    })
                })
            };
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let err = request_authorization_code_with(
                ctx,
                listener,
                prepare,
                opener,
                Duration::from_secs(1),
            )
            .await
            .unwrap_err();
            match kind {
                "empty state" => assert!(
                    err.to_string().contains("expected state must not be empty"),
                    "got {err:?}"
                ),
                "cancel" => assert_canceled(&err),
                // "prepare" and "browser" surface the opener/prepare sentinel.
                _ => {
                    let hit = chain_has::<FlowFailure>(&err);
                    assert!(hit, "missing FlowFailure in chain: {err:?}");
                    assert!(
                        err.to_string().contains(kind),
                        "chain lacks {kind:?}: {err:?}"
                    );
                }
            }
            assert_callback_port_released(*port_slot.lock().unwrap());
        }
    }

    /// Go `TestRequestAuthorizationCodeCanceledBeforeBinding` (server_test.go:160).
    #[tokio::test]
    async fn request_authorization_code_canceled_before_binding() {
        let ctx = Context::background();
        ctx.cancel.cancel();
        let prepare: PrepareAuthorization = Arc::new(|_ctx: Context, _addr: CallbackAddress| {
            Box::pin(async { panic!("canceled flow attempted to bind") })
        });
        let err = request_authorization_code(ctx, 0, prepare)
            .await
            .unwrap_err();
        assert_canceled(&err);
    }

    /// Build a handler with `expected` published (Go stores the state before
    /// driving handleCallback).
    fn test_handler(expected: Option<&str>) -> (CallbackHandler, mpsc::Receiver<CallbackResult>) {
        let (tx, rx) = mpsc::channel(1);
        let handler = CallbackHandler {
            expected_state: OnceLock::new(),
            claimed: AtomicBool::new(false),
            result: tx,
        };
        if let Some(state) = expected {
            handler.expected_state.set(state.to_string()).unwrap();
        }
        (handler, rx)
    }

    /// Go `TestCallbackHandlerResults` (server_test.go:171), 5 rows.
    #[test]
    fn callback_handler_results() {
        for (name, query, message, status) in [
            ("success", "code=value&state=expected", "", 200u16),
            (
                "provider error",
                "error=denied&error_description=%3Cscript%3E",
                "denied: <script>",
                400u16,
            ),
            (
                "missing code",
                "state=expected",
                "no authorization code",
                400u16,
            ),
            (
                "wrong state",
                "code=value&state=wrong",
                "state mismatch",
                400u16,
            ),
            ("empty state", "code=value", "state mismatch", 400u16),
        ] {
            let (handler, mut rx) = test_handler(Some("expected"));
            let (status_got, body, _content_type) = handle_callback(&handler, query);
            assert_eq!(status_got, status, "{name}");
            let result = rx.try_recv().expect("result delivered");
            if message.is_empty() {
                assert!(result.err.is_none(), "{name}: {:?}", result.err);
                assert_eq!(result.code, "value");
            } else {
                let err = result.err.expect("error result");
                assert!(
                    format!("{err:?}").contains(message) || err.to_string().contains(message),
                    "{name}: {err:?} lacks {message:?}"
                );
            }
            if name == "provider error" {
                assert!(body.contains("&lt;script&gt;"), "body: {body}");
            }
            let (dup_status, _, _) = handle_callback(&handler, "code=second&state=expected");
            assert_eq!(
                dup_status, 409,
                "{name}: first result remains terminal after consumption"
            );
            assert!(
                matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
                "{name}: duplicate must not enqueue"
            );
        }
    }

    /// Go `TestCallbackHandlerRejectsBeforeStatePublished` (server_test.go:209).
    #[test]
    fn callback_handler_rejects_before_state_published() {
        let (handler, mut rx) = test_handler(None);
        let (status, _, _) = handle_callback(&handler, "code=value&state=expected");
        assert_eq!(status, 400);
        let result = rx.try_recv().expect("error delivered");
        let err = result.err.expect("state mismatch error");
        assert!(err.to_string().contains("state mismatch"), "{err}");
    }

    /// Go `TestCallbackHandlerConcurrentDuplicates` (server_test.go:218):
    /// 32 concurrent callbacks, exactly one wins.
    #[test]
    fn callback_handler_concurrent_duplicates() {
        let (handler, rx) = test_handler(Some("expected"));
        let handler = &handler;
        let statuses = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..32)
                .map(|_| {
                    scope.spawn(|| {
                        let (status, _, _) = handle_callback(handler, "code=value&state=expected");
                        status
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<u16>>()
        });
        let mut successes = 0;
        for status in statuses {
            if status == 200 {
                successes += 1;
            } else {
                assert_eq!(status, 409);
            }
        }
        assert_eq!(successes, 1);
        let mut rx = rx;
        let result = rx.try_recv().expect("winner delivered");
        assert!(result.err.is_none(), "{:?}", result.err);
    }

    /// A listener whose `accept` can be closed out from under the flow
    /// (Go closes the real listener inside prepare, then Serve fails).
    /// Closing cancels the token; the socket is released when the accept
    /// task drops the listener after the flow returns.
    struct ClosableListener {
        inner: TcpListener,
        closed: CancellationToken,
    }

    impl CallbackListener for ClosableListener {
        type Io = TcpStream;

        fn accept(&self) -> futures::future::BoxFuture<'_, io::Result<TcpStream>> {
            Box::pin(async move {
                tokio::select! {
                    _ = self.closed.cancelled() => {
                        Err(io::Error::other("listener closed"))
                    }
                    accepted = self.inner.accept() => accepted.map(|(stream, _)| stream),
                }
            })
        }

        fn local_addr(&self) -> io::Result<std::net::SocketAddr> {
            self.inner.local_addr()
        }
    }

    /// Go `TestRequestAuthorizationCodeServeFailureCancelsPrepare`
    /// (server_test.go:246).
    #[tokio::test]
    async fn request_authorization_code_serve_failure_cancels_prepare() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let closed = CancellationToken::new();
        let closable = ClosableListener {
            inner: listener,
            closed: closed.clone(),
        };
        let browser_opened = Arc::new(AtomicBool::new(false));
        let prepare: PrepareAuthorization = {
            let closed = closed.clone();
            Arc::new(move |ctx: Context, _addr: CallbackAddress| {
                let closed = closed.clone();
                Box::pin(async move {
                    // Go: `listener.Close()` inside prepare.
                    closed.cancel();
                    // Go: `<-ctx.Done()` — the serve failure cancels the run.
                    ctx.cancelled().await;
                    Err(anyhow!("prepare interrupted"))
                })
            })
        };
        let opener: BrowserOpener = {
            let browser_opened = browser_opened.clone();
            Arc::new(move |_ctx: &Context, _url: &str| {
                let browser_opened = browser_opened.clone();
                Box::pin(async move {
                    // Go: t.Error("browser opened after serve failure").
                    browser_opened.store(true, Ordering::SeqCst);
                    Ok(())
                })
            })
        };
        let err = request_authorization_code_with(
            Context::background(),
            closable,
            prepare,
            opener,
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("callback server failed"),
            "got {err:?}"
        );
        assert!(!browser_opened.load(Ordering::SeqCst));
        assert_callback_port_released(port);
    }

    /// Go `TestRequestAuthorizationCodeConcurrentRuns` (server_test.go:271).
    #[tokio::test(flavor = "multi_thread")]
    async fn request_authorization_code_concurrent_runs() {
        let client = test_http_client();
        let mut tasks = Vec::new();
        for i in 0..8u32 {
            let client = client.clone();
            tasks.push(tokio::spawn(async move {
                let want = format!("code-{i}");
                let prepare: PrepareAuthorization = {
                    let want = want.clone();
                    Arc::new(move |_ctx: Context, addr: CallbackAddress| {
                        let want = want.clone();
                        Box::pin(async move {
                            Ok(AuthorizationRequest {
                                url: format!("{}?code={want}&state={want}", addr.redirect_uri()),
                                state: want,
                            })
                        })
                    })
                };
                let opener: BrowserOpener = {
                    let client = client.clone();
                    Arc::new(move |_ctx: &Context, url: &str| {
                        let client = client.clone();
                        let url = url.to_string();
                        Box::pin(async move {
                            let response = client.get(url).send().await?;
                            response.bytes().await?;
                            Ok(())
                        })
                    })
                };
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                // A worker must return, not panic (Go's assert.NoError + return).
                let result = request_authorization_code_with(
                    Context::background(),
                    listener,
                    prepare,
                    opener,
                    Duration::from_secs(1),
                )
                .await;
                let (code, state) = result.expect("worker flow succeeds");
                assert_eq!(code, want);
                assert_eq!(state, want);
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
    }

    /// Go `TestRequestAuthorizationCodeForcesIdleConnectionClosed`
    /// (server_test.go:303): an incomplete HTTP request pins the connection
    /// through the bounded graceful shutdown; the force path must drop it.
    #[tokio::test]
    async fn request_authorization_code_forces_idle_connection_closed() {
        let slot: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
        let port_slot = Arc::new(Mutex::new(0u16));
        let prepare: PrepareAuthorization = {
            let slot = slot.clone();
            let port_slot = port_slot.clone();
            Arc::new(move |_ctx: Context, bound: CallbackAddress| {
                let slot = slot.clone();
                let port_slot = port_slot.clone();
                Box::pin(async move {
                    *port_slot.lock().unwrap() = bound.port();
                    let mut stream = TcpStream::connect(("127.0.0.1", bound.port())).await?;
                    // Leave an incomplete HTTP request to exercise bounded shutdown.
                    stream.write_all(b"GET /callback HTTP/1.1\r\n").await?;
                    *slot.lock().unwrap() = Some(stream);
                    Ok(AuthorizationRequest {
                        url: "https://auth.example".to_string(),
                        state: "expected".to_string(),
                    })
                })
            })
        };
        let opener: BrowserOpener = Arc::new(|_ctx: &Context, _url: &str| {
            Box::pin(async { Err(anyhow!("browser failed")) })
        });
        let err = request_authorization_code_with(
            Context::background(),
            TcpListener::bind(("127.0.0.1", 0)).await.unwrap(),
            prepare,
            opener,
            Duration::from_millis(20),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("browser failed"), "got {err:?}");
        let mut stream = slot.lock().unwrap().take().expect("conn captured");
        let mut buf = [0u8; 1];
        let read = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut buf)).await;
        match read {
            // EOF (Ok(0)) or an IO error: the forced close dropped the socket.
            Ok(Ok(0)) | Ok(Err(_)) => {}
            // A read timeout would mean the force path left the conn open.
            Err(_) => panic!("forced close left the connection open"),
            Ok(Ok(_)) => panic!("unexpected data after forced close"),
        }
        assert_callback_port_released(*port_slot.lock().unwrap());
    }

    /// A gate that delays the first write on a connection (Go
    /// `delayedWriteConn`: `sync.Once` around the release wait).
    struct WriteGate {
        entered_tx: watch::Sender<bool>,
        release_tx: watch::Sender<bool>,
        waker: Mutex<Option<Waker>>,
    }

    impl WriteGate {
        fn new() -> Self {
            let (entered_tx, _) = watch::channel(false);
            let (release_tx, _) = watch::channel(false);
            Self {
                entered_tx,
                release_tx,
                waker: Mutex::new(None),
            }
        }

        /// Wait until the delayed write has started (Go `<-entered`).
        async fn entered(&self) {
            let mut rx = self.entered_tx.subscribe();
            while !*rx.borrow_and_update() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        }

        /// Go `close(release)`.
        fn release(&self) {
            let _ = self.release_tx.send(true);
            if let Some(waker) = self.waker.lock().unwrap().take() {
                waker.wake();
            }
        }
    }

    /// `DelayedWriteStream`: forwards everything but parks the first
    /// `poll_write` until the gate releases.
    struct DelayedWriteStream {
        inner: TcpStream,
        gate: Arc<WriteGate>,
        entered_rx: watch::Receiver<bool>,
        release_rx: watch::Receiver<bool>,
    }

    impl AsyncRead for DelayedWriteStream {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            std::pin::Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for DelayedWriteStream {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            let this = self.get_mut();
            if *this.release_rx.borrow_and_update() {
                return std::pin::Pin::new(&mut this.inner).poll_write(cx, buf);
            }
            // First write: announce entry (once), then park until release.
            if !*this.entered_rx.borrow_and_update() {
                let _ = this.gate.entered_tx.send(true);
            }
            *this.gate.waker.lock().unwrap() = Some(cx.waker().clone());
            Poll::Pending
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<io::Result<()>> {
            std::pin::Pin::new(&mut self.get_mut().inner).poll_flush(cx)
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<io::Result<()>> {
            std::pin::Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
        }
    }

    /// Go `delayedWriteListener` (server_test.go:381).
    struct DelayedWriteListener {
        inner: TcpListener,
        gate: Arc<WriteGate>,
    }

    impl CallbackListener for DelayedWriteListener {
        type Io = DelayedWriteStream;

        fn accept(&self) -> futures::future::BoxFuture<'_, io::Result<DelayedWriteStream>> {
            Box::pin(async move {
                let (stream, _) = self.inner.accept().await?;
                Ok(DelayedWriteStream {
                    inner: stream,
                    gate: self.gate.clone(),
                    entered_rx: self.gate.entered_tx.subscribe(),
                    release_rx: self.gate.release_tx.subscribe(),
                })
            })
        }

        fn local_addr(&self) -> io::Result<std::net::SocketAddr> {
            self.inner.local_addr()
        }
    }

    /// Go `TestRequestAuthorizationCodeWaitsForResponseWrite`
    /// (server_test.go:332): graceful shutdown must wait for the in-flight
    /// response write to finish before the flow returns.
    #[tokio::test(flavor = "multi_thread")]
    async fn request_authorization_code_waits_for_response_write() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let gate = Arc::new(WriteGate::new());
        let wrapped = DelayedWriteListener {
            inner: listener,
            gate: gate.clone(),
        };
        let client = test_http_client();
        let (done_tx, mut done_rx) = tokio::sync::mpsc::channel::<anyhow::Result<()>>(1);
        let prepare: PrepareAuthorization = Arc::new(|_ctx: Context, addr: CallbackAddress| {
            Box::pin(async move {
                Ok(AuthorizationRequest {
                    url: format!("{}?code=ok&state=expected", addr.redirect_uri()),
                    state: "expected".to_string(),
                })
            })
        });
        let opener: BrowserOpener = {
            let client = client.clone();
            Arc::new(move |_ctx: &Context, url: &str| {
                let client = client.clone();
                let url = url.to_string();
                let done_tx = done_tx.clone();
                Box::pin(async move {
                    tokio::spawn(async move {
                        let result: anyhow::Result<()> = async {
                            let response = client.get(&url).send().await?;
                            let body = response.text().await?;
                            if !body.trim_end().ends_with("</html>") {
                                anyhow::bail!("response truncated");
                            }
                            Ok(())
                        }
                        .await;
                        let _ = done_tx.send(result).await;
                    });
                    Ok(())
                })
            })
        };
        let mut flow = tokio::spawn(request_authorization_code_with(
            Context::background(),
            wrapped,
            prepare,
            opener,
            Duration::from_secs(1),
        ));
        tokio::time::timeout(Duration::from_secs(5), gate.entered())
            .await
            .expect("response write never started");
        // The flow must not return before the response is written.
        let early = tokio::time::timeout(Duration::from_millis(200), &mut flow).await;
        assert!(early.is_err(), "returned before response was written");
        gate.release();
        // Go: `require.NoError(t, <-clientDone)` then `require.NoError(t, <-finished)`.
        let client_result = tokio::time::timeout(Duration::from_secs(5), done_rx.recv())
            .await
            .expect("client done timeout")
            .expect("client done");
        client_result.expect("client request ok");
        let (code, state) = flow.await.expect("flow join").expect("flow ok");
        assert_eq!(code, "ok");
        assert_eq!(state, "expected");
    }

    /// Go `TestRequestAuthorizationCodeCanceledTransferredListener`
    /// (server_test.go:409).
    #[tokio::test]
    async fn request_authorization_code_canceled_transferred_listener() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ctx = Context::background();
        ctx.cancel.cancel();
        let prepare: PrepareAuthorization = Arc::new(|_ctx: Context, _addr: CallbackAddress| {
            Box::pin(async { panic!("prepare called on canceled flow") })
        });
        let err = request_authorization_code_on_listener_for_testing(ctx, listener, prepare)
            .await
            .unwrap_err();
        assert_canceled(&err);
        assert_callback_port_released(port);
    }
}
