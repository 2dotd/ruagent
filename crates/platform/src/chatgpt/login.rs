//! Port of Go `pkg/chatgpt/login.go`: the "Sign in with ChatGPT" OAuth 2.0
//! authorization-code + PKCE flow with a localhost callback server.
//!
//! Go relies on `net/http.Server` for the callback endpoint; this port
//! hand-rolls the minimal HTTP/1.1 surface the flow needs (single route,
//! one request per connection) on top of `std::net::TcpListener` so the
//! crate gains no hyper/axum dependency. Accept runs on a dedicated OS
//! thread; each connection is handled on its own thread, bridging into the
//! tokio runtime via `Handle::block_on` so the async token exchange and
//! credential commit behave like Go's per-request goroutines.
//!
//! `Shutdown` (5s grace) / `Close` / `onceCloseListener` semantics are
//! reproduced by `CallbackServer` / `OnceCloseListener` below; the Go tests
//! that reach into `http.Server` internals adapt through the session's
//! test-seam fields (see `docs/port/platform-chatgpt.md`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, Weak};
use std::time::{Duration, Instant};

use base64::Engine;
use rand::RngCore;
use ruagent_core::Context;
use sha2::{Digest, Sha256};
use tokio::sync::{watch, Mutex as AsyncMutex};

use super::error::Error;
use super::seams::{self, CallbackListener};
use super::store::{
    self, login_base_compatible, random_state, read_credentials_with_fingerprint,
    read_logout_generation, save, Credentials, CredentialsFingerprint,
};
use super::token::{apply_claims, expiry_from_token, post_token_request, TokenResponse};

/// The redirect URI is registered with OpenAI's OAuth client, so both the
/// port and the path are fixed: the flow cannot fall back to a random port
/// the way dynamic-registration MCP OAuth does.
const CALLBACK_PATH: &str = "/auth/callback";

const MAX_CALLBACK_ERROR_CODE_RUNES: usize = 64;
const MAX_CALLBACK_ERROR_DESC_RUNES: usize = 256;

/// Go `ReadHeaderTimeout`.
const READ_HEADER_TIMEOUT: Duration = Duration::from_secs(10);

/// Go `server.Shutdown` grace period.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Go `loginTimeout`: bounds how long the login waits for the user to
/// complete the browser flow (10 minutes). The `seams` override lets the
/// timeout test shorten it.
fn login_timeout() -> Duration {
    seams::login_timeout()
}

/// Go `LoginResult`: summarizes a completed login for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginResult {
    pub email: String,
    pub plan: String,
    pub account_id: String,
}

/// Go `onceCloseListener`: one once-guarded closer shared between the
/// accept loop/shutdown and cancel/close so concurrent closes wait for the
/// underlying socket close to complete instead of racing ahead with a
/// "listener already closed" error. The cached error is returned to every
/// caller, like Go's `l.err`.
struct OnceCloseListener {
    inner: Arc<dyn CallbackListener>,
    state: Mutex<OnceCloseState>,
}

struct OnceCloseState {
    done: bool,
    /// Go caches the single `Close` error (`l.err`) and returns it to every
    /// caller; `io::Error` is not `Clone`, so the kind + message are cached
    /// and reconstructed.
    err: Option<(std::io::ErrorKind, String)>,
}

impl OnceCloseListener {
    fn new(inner: Arc<dyn CallbackListener>) -> Self {
        Self {
            inner,
            state: Mutex::new(OnceCloseState {
                done: false,
                err: None,
            }),
        }
    }

    fn close(&self) -> std::io::Result<()> {
        // The mutex serialises closes exactly like sync.Once.Do: concurrent
        // callers block until the underlying close finishes, then receive
        // the same cached result.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.done {
            return match state.err.clone() {
                Some((kind, message)) => Err(std::io::Error::new(kind, message)),
                None => Ok(()),
            };
        }
        let result = self.inner.close();
        state.done = true;
        state.err = result.as_ref().err().map(|e| (e.kind(), e.to_string()));
        drop(state);
        result
    }
}

/// Go `LoginSession`: an active ChatGPT OAuth authorization-code + PKCE flow
/// with a running localhost callback server. Call `wait` to await completion
/// or `cancel`/`close` to abort early and release the callback port.
///
/// A single mutex arbitrates committing credentials to disk vs. failure or
/// cancellation: the browser receives a success page only after credentials
/// are persisted, and `cancel` reports whether a commit already won so
/// callers never falsely claim credentials were preserved after they were
/// replaced.
pub struct LoginSession {
    /// Go `LoginSession.AuthURL`.
    pub auth_url: String,
    /// Go `LoginSession.RedirectURI`.
    pub redirect_uri: String,

    listener: Arc<OnceCloseListener>,
    /// Go `s.reqCtx`: cancelled by cancel/close to abort in-flight token
    /// exchanges and lock waits.
    req_ctx: Context,
    /// Go `s.shutdownCtx`: cancelled by immediate close to wake the graceful
    /// shutdown.
    shutdown_ctx: Context,
    /// Go `s.settled`: signalled once the session commits, fails, or is
    /// cancelled. A watch channel (rather than a bare notify) so a waiter
    /// that subscribes after the settle still observes it — Go's closed
    /// channels never miss.
    settled_tx: watch::Sender<bool>,
    /// Keepalive receiver: tokio's `watch::Sender::send` drops the value
    /// when no receiver exists, but Go's `close(settled)` is observable by
    /// every future reader. Holding one receiver for the session's life
    /// guarantees `send` stores the value for late `wait` subscribers.
    /// Never read — its existence is the mechanism.
    #[allow(dead_code)]
    settled_keepalive: watch::Receiver<bool>,
    state: AsyncMutex<SessionState>,
    /// Go `s.initialFP`.
    pub(crate) initial_fp: CredentialsFingerprint,
    /// Go `s.logoutGeneration`.
    pub(crate) logout_generation: String,
    /// The values Go's handler closure captures (PKCE verifier + expected
    /// state).
    pkce_verifier: String,
    expected_state: String,

    /// The running callback server (weak: the server's threads hold the
    /// session alive, so a strong reference here would be an Arc cycle).
    server: Mutex<Option<Weak<CallbackServer>>>,
    /// Shared tokio handle so connection threads can bridge blocking
    /// handlers into the runtime (`Handle::block_on`).
    handle: tokio::runtime::Handle,
    closed_now: AtomicBool,
    close_once: Once,
    shutdown_once: AtomicBool,

    /// Test seams (None in production) for deterministic concurrency
    /// ordering; settable in-package by tests like Go's fields. Behind a
    /// mutex because the session lives in an `Arc` shared with the server
    /// threads (Go assigns the exported fields directly on *LoginSession).
    pub(crate) on_before_commit: std::sync::Mutex<Option<seams::Hook>>,
    pub(crate) on_before_revalidate: std::sync::Mutex<Option<seams::Hook>>,
    pub(crate) on_after_commit: std::sync::Mutex<Option<seams::Hook>>,
}

struct SessionState {
    done: bool,
    committed: Option<LoginResult>,
    err: Option<Error>,
}

/// Go `StartLogin`: starts the localhost callback server and builds the
/// authorization URL for the ChatGPT OAuth flow without opening a browser.
/// Callers must call `close` (or `cancel`) when finished to release the
/// callback port.
pub async fn start_login(ctx: &Context) -> Result<Arc<LoginSession>, Error> {
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if seams::active_file_lock_mode() == super::lock::StoreFileLockMode::Unsupported {
        return Err(super::lock::err_unsupported_file_lock());
    }
    let path = store::credentials_path().ok_or(Error::CredentialsStorageUnavailable)?;
    // Logout can roll back its generation while retaining the credential
    // file. Snapshot both under the same file lock used by sign-out.
    let file_lock = super::lock::acquire_store_file_lock(ctx, &path).await?;
    let generation = read_logout_generation(&path).await;
    let (snapshot, initial_fp) = read_credentials_with_fingerprint(&path).await;
    drop(file_lock);
    let generation = generation?;
    if initial_fp.unreadable {
        let cause = snapshot.err().unwrap_or_else(|| {
            Error::Message("the ChatGPT credentials entry could not be inspected".into())
        });
        return Err(Error::wrapped(
            "inspect the unreadable ChatGPT credentials entry and remove it manually before signing in",
            cause,
        ));
    }

    // Go oauth2.GenerateVerifier: 32 random bytes, base64url (no padding);
    // S256ChallengeFromVerifier hashes the verifier and base64url-encodes.
    let mut verifier_raw = [0u8; 32];
    rand::rngs::OsRng
        .try_fill_bytes(&mut verifier_raw)
        .map_err(|e| {
            Error::wrapped("failed to generate verifier", Error::Message(e.to_string()))
        })?;
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(verifier_raw);
    let state = random_state()?;

    let addr = seams::callback_addr();
    let raw_listener = seams::listen_callback(ctx, "tcp", &addr).map_err(|e| {
        Error::wrapped(
            format!("failed to listen on {addr} (is another sign-in already in progress?)"),
            Error::Message(e.to_string()),
        )
    })?;
    // Share one once-guarded closer between the accept loop/shutdown and
    // cancel/close so concurrent closes wait for the underlying socket
    // close instead of racing ahead.
    let listener = Arc::new(OnceCloseListener::new(raw_listener));
    if ctx.is_cancelled() {
        let _ = listener.close();
        return Err(Error::Cancelled);
    }

    let mut redirect_uri = String::from("http://localhost:1455");
    if addr != "127.0.0.1:1455" {
        // Tests bind an ephemeral port; keep the redirect consistent with it.
        let bound = listener
            .inner
            .local_addr()
            .map_err(|e| Error::Message(e.to_string()))?;
        redirect_uri = format!("http://{bound}");
    }
    redirect_uri.push_str(CALLBACK_PATH);

    let base_ctx = ctx.without_cancel();
    let req_ctx = base_ctx.child();
    let shutdown_ctx = base_ctx.child();

    let (settled_keepalive_tx, settled_keepalive_rx) = watch::channel(false);
    let session = Arc::new(LoginSession {
        auth_url: build_authorization_url(
            &redirect_uri,
            &state,
            &s256_challenge_from_verifier(&verifier),
        ),
        redirect_uri,
        listener,
        req_ctx,
        shutdown_ctx,
        settled_tx: settled_keepalive_tx.clone(),
        settled_keepalive: settled_keepalive_rx,
        state: AsyncMutex::new(SessionState {
            done: false,
            committed: None,
            err: None,
        }),
        initial_fp,
        logout_generation: generation,
        pkce_verifier: verifier,
        expected_state: state,
        server: Mutex::new(None),
        handle: tokio::runtime::Handle::current(),
        closed_now: AtomicBool::new(false),
        close_once: Once::new(),
        shutdown_once: AtomicBool::new(false),
        on_before_commit: std::sync::Mutex::new(None),
        on_before_revalidate: std::sync::Mutex::new(None),
        on_after_commit: std::sync::Mutex::new(None),
    });

    let server = Arc::new(CallbackServer::new(
        session.listener.clone(),
        session.handle.clone(),
        session.clone(),
    ));
    server.clone().serve();
    *session.server.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&server));

    Ok(session)
}

impl LoginSession {
    /// Go `isSettled`.
    async fn is_settled(&self) -> bool {
        self.state.lock().await.done
    }

    /// Go `outcome`.
    async fn outcome(&self) -> (Option<LoginResult>, Option<Error>) {
        let state = self.state.lock().await;
        (state.committed.clone(), state.err.clone())
    }

    /// Go `commitCredentials`: persists the exchanged credentials unless a
    /// cancellation, replacement login, or sign-out already won.
    async fn commit_credentials(&self, creds: &Credentials) -> (bool, Option<Error>) {
        // Go: commit persists "unless a cancellation, replacement login, or
        // sign-out already won". Bail before entering the test hooks so a
        // settled session never strands a caller behind a paused hook.
        if self.is_settled().await {
            return (false, None);
        }
        let hook = self
            .on_before_commit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
        // Take the store locks before the session state so cancellation can
        // interrupt either wait.
        let _store_guard = match store::lock_store_context(&self.req_ctx).await {
            Ok(guard) => guard,
            // Cancellation while waiting for storeMu: the waiter loses the
            // race and reports "not committed" without an error.
            Err(_) => return (false, None),
        };

        let Some(path) = store::credentials_path() else {
            let err = Error::CredentialsStorageUnavailable;
            self.settle_error(err.clone()).await;
            return (false, Some(err));
        };
        let _file_lock = match super::lock::acquire_store_file_lock(&self.req_ctx, &path).await {
            Ok(lock) => lock,
            Err(e) => {
                if super::error::is_cancelled(&e) {
                    return (false, None);
                }
                self.settle_error(e.clone()).await;
                return (false, Some(e));
            }
        };

        // Revalidate before taking the session state so cancellation can
        // still win during slow reads.
        let hook = self
            .on_before_revalidate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
        let generation = match read_logout_generation(&path).await {
            Ok(generation) => generation,
            Err(e) => {
                self.settle_error(e.clone()).await;
                return (false, Some(e));
            }
        };
        let (_snapshot, current_fp) = read_credentials_with_fingerprint(&path).await;
        if generation != self.logout_generation
            || !login_base_compatible(&self.initial_fp, &current_fp)
        {
            let (_, already_committed) = self.settle_error(Error::CredentialsChanged).await;
            if already_committed {
                return (false, None);
            }
            return (false, Some(Error::CredentialsChanged));
        }

        let mut state = self.state.lock().await;
        if state.done {
            return (false, None);
        }
        // Go holds s.mu across save: settle_error (and therefore cancel)
        // waits for the in-progress write instead of racing it.
        if let Err(e) = save(creds).await {
            state.done = true;
            state.err = Some(e.clone());
            drop(state);
            let _ = self.settled_tx.send(true);
            return (false, Some(e));
        }
        state.committed = Some(LoginResult {
            email: creds.email.clone(),
            plan: creds.plan.clone(),
            account_id: creds.account_id.clone(),
        });
        state.done = true;
        drop(state);
        let _ = self.settled_tx.send(true);
        (true, None)
    }

    /// Go `settleError`: atomically marks a pending session as
    /// failed/cancelled so no concurrent callback can commit credentials
    /// afterward. If credentials were already persisted before this ran,
    /// returns a copy of the committed `LoginResult` and `true`.
    /// Test seam: Go's `TestCancelPreservesSettledLoginFailure` calls
    /// `s.settleError(err)` directly before the callback races in.
    #[cfg(test)]
    pub(crate) async fn settle_error_for_tests(&self, err: Error) {
        let _ = self.settle_error(err).await;
    }

    async fn settle_error(&self, err: Error) -> (Option<LoginResult>, bool) {
        let mut state = self.state.lock().await;
        if state.done {
            return (state.committed.clone(), state.committed.is_some());
        }
        state.done = true;
        state.err = Some(err);
        drop(state);
        let _ = self.settled_tx.send(true);
        (None, false)
    }

    /// Go `OpenBrowser`: launches the system browser on the session's
    /// authorization URL.
    pub async fn open_browser(&self, ctx: &Context) -> Result<(), Error> {
        seams::open_browser(ctx, &self.auth_url)
    }

    /// Go `Wait`: blocks until the OAuth callback succeeds, fails, times
    /// out, or `ctx` is cancelled. If credentials were already persisted
    /// before cancellation or a concurrent failure, returns the committed
    /// `LoginResult` rather than falsely reporting cancellation or failure.
    ///
    /// Like Go's deferred `Close`, the callback server is shut down before
    /// returning on every path.
    pub async fn wait(&self, ctx: &Context) -> (Option<LoginResult>, Option<Error>) {
        let result = self.wait_inner(ctx).await;
        if let Err(e) = self.close().await {
            tracing::warn!(error = %e, "Failed to shut down ChatGPT login callback server");
        }
        result
    }

    async fn wait_inner(&self, ctx: &Context) -> (Option<LoginResult>, Option<Error>) {
        // A fresh subscriber observes the settled value even when the
        // settle raced the wait (Go's closed channels never miss).
        let mut settled_rx = self.settled_tx.subscribe();
        if *settled_rx.borrow_and_update() {
            return self.outcome().await;
        }
        let timeout = login_timeout();
        let sleep = tokio::time::sleep(timeout);
        tokio::pin!(sleep);
        tokio::select! {
            changed = settled_rx.changed() => {
                if changed.is_err() {
                    // Sender gone without a settle: surface the current state.
                    return self.outcome().await;
                }
                self.outcome().await
            }
            _ = ctx.cancelled() => self.cancel_with_error(Error::Cancelled).await,
            _ = &mut sleep => {
                let cause = Error::Message(format!(
                    "timed out after {} waiting for the browser sign-in to complete",
                    go_duration_string(timeout)
                ));
                self.cancel_with_error(cause).await
            }
        }
    }

    /// Go `Cancel`: returns `context.Canceled` unless a commit or failure
    /// already won. It can wait for an in-progress credential write.
    pub async fn cancel(&self) -> (Option<LoginResult>, Option<Error>) {
        self.cancel_with_error(Error::Cancelled).await
    }

    async fn cancel_with_error(&self, cause: Error) -> (Option<LoginResult>, Option<Error>) {
        if let (Some(committed), true) = self.settle_error(cause).await {
            // Free the port now while the winning callback flushes its
            // response.
            let _ = self.listener.close();
            let server = self
                .server
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(Weak::upgrade);
            if let Some(server) = server {
                tokio::spawn(async move {
                    let _ = server.shutdown_server().await;
                });
            }
            return (Some(committed), None);
        }
        self.close_listener_now();
        self.outcome().await
    }

    /// Go `Close`: cancels any in-flight sign-in and shuts down the callback
    /// server. It is safe to call multiple times.
    pub async fn close(&self) -> Result<(), Error> {
        self.settle_error(Error::Cancelled).await;
        self.shutdown_server().await
    }

    fn close_listener_now(&self) {
        self.closed_now.store(true, Ordering::SeqCst);
        let listener = self.listener.clone();
        let req_ctx = self.req_ctx.clone();
        let shutdown_ctx = self.shutdown_ctx.clone();
        let server = self
            .server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(Weak::upgrade);
        let close_once = &self.close_once;
        close_once.call_once(move || {
            req_ctx.cancel.cancel();
            shutdown_ctx.cancel.cancel();
            if let Some(server) = server {
                server.close_now();
            }
            // Close the listener directly too in case Serve has not
            // registered it yet.
            let _ = listener.close();
        });
    }

    /// Go `shutdownServer`: graceful shutdown with a 5s grace period.
    async fn shutdown_server(&self) -> Result<(), Error> {
        if self.shutdown_once.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        // Cancel request contexts immediately so losing/overlapping token
        // exchanges abort instead of stalling the shutdown; writing the
        // winning 200 OK HTML page does not depend on r.Context().
        self.req_ctx.cancel.cancel();
        if self.closed_now.load(Ordering::SeqCst) {
            self.close_listener_now();
            return Ok(());
        }
        let server = self
            .server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(Weak::upgrade);
        let Some(server) = server else {
            self.close_listener_now();
            return Ok(());
        };
        match server.shutdown_server().await {
            Ok(()) => {
                // Close the listener directly too in case Serve has not
                // registered it yet.
                let _ = self.listener.close();
                self.shutdown_ctx.cancel.cancel();
                Ok(())
            }
            Err(e) => {
                self.close_listener_now();
                Err(e)
            }
        }
    }

    /// Test seam: the bound callback address (Go `session.listener.Addr()`).
    pub fn listener_addr(&self) -> std::io::Result<String> {
        self.listener.inner.local_addr()
    }

    /// Test seam: the settled signal (Go `<-session.settled`).
    #[cfg(test)]
    pub(crate) fn settled_signal(&self) -> watch::Receiver<bool> {
        self.settled_tx.subscribe()
    }

    /// Connection handler bridged from the per-connection thread: Go's
    /// `mux.HandleFunc(callbackPath, ...)` closure plus the mux's 404 for
    /// every other path.
    async fn handle_connection(&self, mut stream: TcpStream) {
        stream.set_read_timeout(Some(READ_HEADER_TIMEOUT)).ok();
        let Some(request) = read_request_head(&mut stream) else {
            // Go's net/http always answers a malformed request; a bare
            // close leaves the client with an unparseable zero-byte EOF
            // ("no status line") instead of a diagnosable 400.
            let _ = stream.set_read_timeout(None);
            write_plain(&mut stream, 400, "bad request\n");
            return;
        };
        let (path, query) = parse_request_target(&request.target);
        if path != CALLBACK_PATH {
            write_plain(&mut stream, 404, "404 page not found\n");
            return;
        }
        self.handle_callback(&mut stream, &query).await;
    }

    /// Go's callback handler closure (login.go `StartLogin`).
    async fn handle_callback(&self, stream: &mut TcpStream, query: &HashMap<String, String>) {
        if self.is_settled().await {
            write_callback_page(
                stream,
                400,
                "Sign-in cancelled",
                "This sign-in attempt is no longer active.",
            );
            return;
        }
        if let Some(err_code) = query.get("error").filter(|code| !code.is_empty()) {
            let err_code = bound_runes(err_code, MAX_CALLBACK_ERROR_CODE_RUNES);
            let description = bound_runes(
                query
                    .get("error_description")
                    .map(String::as_str)
                    .unwrap_or(""),
                MAX_CALLBACK_ERROR_DESC_RUNES,
            );
            let detail;
            let callback_err;
            if !description.is_empty() {
                detail = format!("{err_code}: {description}");
                callback_err = Error::Message(format!(
                    "authorization failed: {:?}: {:?}",
                    err_code, description
                ));
            } else {
                detail = err_code.clone();
                callback_err = Error::Message(format!("authorization failed: {err_code:?}"));
            }
            write_callback_page(stream, 400, "Sign-in failed", &detail);
            self.settle_error(callback_err).await;
            return;
        }
        let state = query.get("state").map(String::as_str).unwrap_or("");
        if !constant_time_eq(state.as_bytes(), self.expected_state.as_bytes()) {
            write_callback_page(
                stream,
                400,
                "Sign-in failed",
                "state mismatch in authorization response",
            );
            self.settle_error(Error::Message(
                "state mismatch in authorization response".into(),
            ))
            .await;
            return;
        }
        let code = query.get("code").map(String::as_str).unwrap_or("");
        if code.is_empty() {
            write_callback_page(
                stream,
                400,
                "Sign-in failed",
                "no authorization code in callback",
            );
            self.settle_error(Error::Message("no authorization code in callback".into()))
                .await;
            return;
        }

        // Go: exchangeAuthorizationCode(r.Context(), ...) — the request
        // context is reqCtx, cancelled by cancel/close.
        let creds = match exchange_authorization_code(
            &self.req_ctx,
            code,
            &self.pkce_verifier,
            &self.redirect_uri,
        )
        .await
        {
            Ok(creds) => creds,
            Err(e) => {
                write_callback_page(stream, 500, "Sign-in failed", &e.to_string());
                self.settle_error(e).await;
                return;
            }
        };

        let (committed, save_err) = self.commit_credentials(&creds).await;
        if let Some(save_err) = save_err {
            let status = if super::error::is_credentials_changed(&save_err) {
                409
            } else {
                500
            };
            write_callback_page(
                stream,
                status,
                "Sign-in failed",
                &format!("Failed to save credentials: {save_err}"),
            );
            return;
        }
        if !committed {
            write_callback_page(
                stream,
                400,
                "Sign-in cancelled",
                "This sign-in attempt was cancelled.",
            );
            return;
        }

        let hook = self
            .on_after_commit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
        write_callback_page(
            stream,
            200,
            "Signed in to ChatGPT",
            "You can close this tab and return to the terminal.",
        );
    }
}

/// Go `Login`: runs the interactive "Sign in with ChatGPT" flow: it starts
/// the localhost callback server, opens the browser on the authorization URL
/// (also printed to `out` for manual use), exchanges the authorization code,
/// and persists the resulting credentials.
pub async fn login(
    ctx: &Context,
    out: &mut dyn Write,
) -> Result<(Option<LoginResult>, Option<Error>), Error> {
    let session = start_login(ctx).await?;

    let mut text = String::from("Opening your browser to sign in with your ChatGPT account...\n\n");
    text.push_str(&format!(
        "If the browser does not open, visit:\n  {}\n\n",
        session.auth_url
    ));
    if let Err(e) = out.write_all(text.as_bytes()) {
        let _ = session.close().await;
        return Err(Error::wrapped(
            "failed to write login prompt",
            Error::Message(e.to_string()),
        ));
    }
    if let Err(e) = session.open_browser(ctx).await {
        tracing::warn!(error = %e, "Failed to open the browser for ChatGPT sign-in");
    }
    // Go's deferred session.Close() runs on every exit path; wait() already
    // shuts the server down, and the second close is idempotent.
    let result = session.wait(ctx).await;
    if let Err(e) = session.close().await {
        tracing::warn!(error = %e, "Failed to shut down ChatGPT login callback server");
    }
    Ok(result)
}

/// Go `buildAuthorizationURL`: composes the auth.openai.com authorize URL
/// with the Codex-specific parameters (simplified flow, originator,
/// organizations in the id_token) that the ChatGPT sign-in expects.
fn build_authorization_url(redirect_uri: &str, state: &str, challenge: &str) -> String {
    let mut params = vec![
        ("response_type", "code"),
        ("client_id", super::store::CLIENT_ID),
        ("redirect_uri", redirect_uri),
        ("scope", "openid profile email offline_access"),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", super::ORIGINATOR),
    ];
    // Go url.Values.Encode sorts by key.
    params.sort_by_key(|(key, _)| *key);
    let mut url = url::Url::parse(&format!("{}/oauth/authorize", seams::auth_base_url()))
        .expect("auth base URL is a valid URL");
    url.query_pairs_mut().extend_pairs(params);
    url.as_str().to_string()
}

/// Go `oauth2.S256ChallengeFromVerifier`.
fn s256_challenge_from_verifier(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

/// Go `exchangeAuthorizationCode`: trades the authorization code for tokens
/// and derives the stored credentials from them.
async fn exchange_authorization_code(
    ctx: &Context,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<Credentials, Error> {
    let mut pairs = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", super::store::CLIENT_ID),
        ("code_verifier", verifier),
    ];
    // Go url.Values.Encode sorts by key.
    pairs.sort_by_key(|(key, _)| *key);
    let mut body = String::new();
    {
        let mut serializer = url::form_urlencoded::Serializer::new(&mut body);
        for (key, value) in pairs {
            serializer.append_pair(key, value);
        }
    }

    // Go wraps the exchange in context.WithTimeout(ctx, 30s); the shared
    // post_token_request applies the same budget.
    let resp = post_token_request(
        ctx,
        "application/x-www-form-urlencoded",
        body.as_bytes().to_vec(),
        "failed to exchange the authorization code",
    )
    .await?;

    let status = resp.status();
    let body = resp.bytes().await.map_err(|e| {
        Error::wrapped(
            "failed to exchange the authorization code",
            Error::Message(e.to_string()),
        )
    })?;
    if status != reqwest::StatusCode::OK {
        let detail = String::from_utf8_lossy(&body[..body.len().min(2048)])
            .trim()
            .to_string();
        return Err(Error::Message(format!(
            "failed to exchange the authorization code: HTTP {}: {detail}",
            status.as_u16()
        )));
    }

    let token: TokenResponse = serde_json::from_slice(&body).map_err(|e| {
        Error::wrapped(
            "failed to decode token response",
            Error::Message(e.to_string()),
        )
    })?;
    if token.access_token.is_empty() {
        return Err(Error::Message(
            "token response contained no access token".into(),
        ));
    }

    let login_id = random_state()?;
    let expires_at = expiry_from_token(&token);
    let mut creds = Credentials {
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        id_token: token.id_token,
        login_id,
        expires_at,
        last_refresh: Some(chrono::Utc::now()),
        ..Default::default()
    };
    apply_claims(&mut creds);
    Ok(creds)
}

/// Go `boundRunes`: truncates to at most `max_runes` characters (runes),
/// marking truncation with "...".
fn bound_runes(s: &str, max_runes: usize) -> String {
    if max_runes == 0 {
        return String::new();
    }
    if s.chars().count() <= max_runes {
        return s.to_string();
    }
    let truncated: String = s.chars().take(max_runes).collect();
    format!("{truncated}...")
}

/// Go `html.EscapeString`: the five entities the callback pages need.
fn html_escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Go `writeCallbackPage`.
fn write_callback_page(stream: &mut TcpStream, status: u16, title: &str, detail: &str) {
    let title = html_escape_string(title);
    let detail = html_escape_string(detail);
    let body = format!(
        r#"<!DOCTYPE html>
<html>
<head><title>{title}</title></head>
<body style="font-family: system-ui, sans-serif; text-align: center; padding-top: 4rem;">
<h1>{title}</h1>
<p>{detail}</p>
</body>
</html>"#
    );
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
        reason = reason_phrase(status),
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

/// Constant-time comparison (Go `subtle.ConstantTimeCompare`): length is
/// public, byte comparison is data-independent.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Go `time.Duration.String` for the values used here (minutes/seconds).
fn go_duration_string(d: Duration) -> String {
    let secs = d.as_secs();
    if secs == 0 {
        format!("{}ms", d.as_millis())
    } else if secs < 60 {
        // Go prints sub-minute durations as plain seconds ("2s"); the
        // fractional form only appears for sub-second precision the login
        // timeout seam never uses.
        if d.subsec_nanos() == 0 {
            format!("{secs}s")
        } else {
            format!("{}s", secs as f64 + f64::from(d.subsec_nanos()) / 1e9)
        }
    } else if secs.is_multiple_of(60) && d.subsec_millis() == 0 {
        format!("{}m0s", secs / 60)
    } else if secs.is_multiple_of(60) {
        format!("{}m{}ms", secs / 60, d.subsec_millis())
    } else {
        format!("{}m{}s", secs / 60, secs % 60)
    }
}

/// Percent-decoding for callback query values (Go `url.Query().Get`).
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 3 <= bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                    if let Ok(byte) = u8::from_str_radix(hex, 16) {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses a callback URL into (path, query params). Only the first `?`
/// separates the query, like Go's `url.Parse`.
fn parse_request_target(target: &str) -> (&str, HashMap<String, String>) {
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    let mut params = HashMap::new();
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        params.insert(percent_decode(key), percent_decode(value));
    }
    (raw_path, params)
}

/// Reads the request head (request line + headers up to the blank line),
/// Go `ReadHeaderTimeout` bounding the wait. Returns the target on success.
fn read_request_head(stream: &mut TcpStream) -> Option<RequestHead> {
    let deadline = Instant::now() + READ_HEADER_TIMEOUT;
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    loop {
        if buf.ends_with(b"\r\n\r\n") || buf.ends_with(b"\n\n") {
            break;
        }
        if Instant::now() > deadline || buf.len() > 64 * 1024 {
            return None;
        }
        let mut byte = [0u8; 1];
        match stream.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) => buf.push(byte[0]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return None;
            }
            Err(_) => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let mut parts = head.lines().next()?.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    if method != "GET" {
        // The flow only issues GETs; anything else falls through to the
        // mux's 404 (only one route is registered).
        return Some(RequestHead {
            target: String::new(),
        });
    }
    Some(RequestHead {
        target: target.to_string(),
    })
}

struct RequestHead {
    target: String,
}

fn write_plain(stream: &mut TcpStream, status: u16, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
        reason = reason_phrase(status),
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// Production `net.Listener` wrapper for the `seams::CallbackListener`
/// trait object. Closing takes (and drops) the listener, which releases
/// the port immediately — Go's `net.Listener.Close` semantics. The accept
/// loop polls a non-blocking listener so close never waits behind a
/// blocked accept.
pub(crate) struct ProductionListener {
    listener: Mutex<Option<std::net::TcpListener>>,
    closed: AtomicBool,
}

impl ProductionListener {
    pub(crate) fn new(inner: std::net::TcpListener) -> Self {
        // Best-effort: a listener that cannot be set non-blocking still
        // works, just with a blocking accept that close cannot interrupt.
        let _ = inner.set_nonblocking(true);
        Self {
            listener: Mutex::new(Some(inner)),
            closed: AtomicBool::new(false),
        }
    }
}

impl CallbackListener for ProductionListener {
    fn accept(&self) -> std::io::Result<TcpStream> {
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return Err(listener_closed_error());
            }
            let taken = {
                let mut guard = self.listener.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_mut() {
                    None => true,
                    Some(listener) => match listener.accept() {
                        Ok((stream, _)) => return Ok(stream),
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                            ) =>
                        {
                            false
                        }
                        Err(e) => return Err(e),
                    },
                }
            };
            if taken {
                return Err(listener_closed_error());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn local_addr(&self) -> std::io::Result<String> {
        let guard = self.listener.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(listener) => listener.local_addr().map(|addr| addr.to_string()),
            None => Err(listener_closed_error()),
        }
    }

    fn close(&self) -> std::io::Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        // Taking the listener drops it, releasing the port.
        let mut guard = self.listener.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
        Ok(())
    }
}

fn listener_closed_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::NotConnected, "use of closed listener")
}

// --- callback server --------------------------------------------------------

/// Hand-rolled replacement for the Go `http.Server` in login.go: one route
/// (`/auth/callback`), one request per connection, graceful shutdown with a
/// bounded grace period.
struct CallbackServer {
    listener: Arc<OnceCloseListener>,
    handle: tokio::runtime::Handle,
    session: Arc<LoginSession>,
    shutting_down: AtomicBool,
    accept_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    connections: Mutex<Vec<Arc<AtomicBool>>>,
}

impl CallbackServer {
    fn new(
        listener: Arc<OnceCloseListener>,
        handle: tokio::runtime::Handle,
        session: Arc<LoginSession>,
    ) -> Self {
        Self {
            listener,
            handle,
            session,
            shutting_down: AtomicBool::new(false),
            accept_thread: Mutex::new(None),
            connections: Mutex::new(Vec::new()),
        }
    }

    /// Go `http.Server.Serve` in a goroutine: accept loop that fails the
    /// session on unexpected accept errors.
    fn serve(self: Arc<Self>) {
        let this = self.clone();
        let thread = std::thread::spawn(move || loop {
            match this.listener.inner.accept() {
                Ok(stream) => {
                    let slot = Arc::new(AtomicBool::new(false));
                    this.connections
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(slot.clone());
                    let session = this.session.clone();
                    let handle = this.handle.clone();
                    std::thread::spawn(move || {
                        handle.block_on(session.handle_connection(stream));
                        slot.store(true, Ordering::SeqCst);
                    });
                }
                Err(e) => {
                    if this.shutting_down.load(Ordering::SeqCst) || is_listener_closed(&e) {
                        return;
                    }
                    let session = this.session.clone();
                    let handle = this.handle.clone();
                    handle.block_on(async move {
                        session
                            .settle_error(Error::wrapped(
                                "callback server failed",
                                Error::Message(e.to_string()),
                            ))
                            .await;
                    });
                    return;
                }
            }
        });
        *self.accept_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(thread);
    }

    /// Go `http.Server.Shutdown`: close the listener, then wait for
    /// in-flight connections to finish within the grace budget.
    async fn shutdown_server(&self) -> Result<(), Error> {
        self.shutting_down.store(true, Ordering::SeqCst);
        let _ = self.listener.close();
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        // Bounded join of the accept thread: closing the listener makes
        // accept fail, so the thread exits on its own.
        let thread = self
            .accept_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(thread) = thread {
            while !thread.is_finished() && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        // Wait for active connections within the same grace budget (Go's
        // Shutdown waits for idle connections until the context deadline).
        loop {
            let pending = {
                let connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
                connections
                    .iter()
                    .filter(|slot| !slot.load(Ordering::SeqCst))
                    .count()
            };
            if pending == 0 {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::Message(format!(
                    "ChatGPT login callback server did not shut down within {}s",
                    SHUTDOWN_GRACE.as_secs()
                )));
            }
            // Go's Shutdown returns as soon as its context is done: an
            // immediate close cancels shutdownCtx (closeListenerNow), so
            // Close unblocks instead of waiting out the grace period, and
            // the closedNow flag suppresses the ctx error (login.go
            // shutdownServer: `if !s.closedNow.Load() { closeErr = err }`).
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                _ = self.session.shutdown_ctx.cancelled() => {
                    if self.session.closed_now.load(Ordering::SeqCst) {
                        return Ok(());
                    }
                    return Err(Error::Cancelled);
                }
            }
        }
    }

    /// Go `http.Server.Close`: immediate teardown.
    fn close_now(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let _ = self.listener.close();
    }
}

fn is_listener_closed(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::NotConnected | std::io::ErrorKind::BrokenPipe
    ) || err.to_string().contains("use of closed")
}

// --- tests --------------------------------------------------------------------

#[cfg(test)]
mod tests {
    //! Port of docker-agent `pkg/chatgpt/login_test.go` (23 test functions
    //! plus subtests) and the coordinator-required login-timeout test. All
    //! HTTP is mocked (fake issuer + ephemeral callback ports); every
    //! credential/seam test holds `crate::test_lock` via `TempCreds` because
    //! the seams are process-global.

    use std::sync::atomic::AtomicI32;
    use std::sync::Arc;

    use chrono::{Duration as ChronoDuration, Utc};
    use serde_json::json;

    use super::super::claims::{chatgpt_claims, make_jwt};
    use super::super::error::{is_cancelled, is_credentials_changed};
    use super::super::test_support::{
        fake_browser, gated_listener_factory, join_callback, os_file_lock_available, parse_form,
        save_with_file_lock_for_tests, timeout_context, trigger_callback, wait_settled, FakeIssuer,
        Gate, GatedListener, GatedState, IssuerResponse, IssuerServer, QueryMutator, SeamStack,
        TempCreds,
    };
    use super::*;

    /// Go `existing` fixture shared by the cancel-preservation tests.
    fn existing_credentials() -> Credentials {
        Credentials {
            access_token: "existing-access-token".into(),
            refresh_token: "existing-refresh-token".into(),
            account_id: "acc_existing".into(),
            email: "existing@example.com".into(),
            plan: "plus".into(),
            expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
            ..Default::default()
        }
    }

    /// Go `TestLogin_EndToEnd`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn login_end_to_end() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();

        let mut id_claims = chatgpt_claims("acc_7", "plus");
        id_claims["email"] = json!("user@example.com");
        let access_token = make_jwt(&chatgpt_claims("acc_7", "plus"));
        let id_token = make_jwt(&id_claims);

        let issuer = FakeIssuer::start(&access_token, &id_token);
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));
        stack.push(seams::set_browser_opener_for_tests(fake_browser(None)));

        let ctx = timeout_context(Duration::from_secs(10));
        let mut out: Vec<u8> = Vec::new();
        let (result, wait_err) = login(&ctx, &mut out).await.expect("login succeeds");
        assert!(wait_err.is_none(), "wait error: {wait_err:?}");
        let result = result.expect("committed result");

        assert_eq!(result.email, "user@example.com");
        assert_eq!(result.plan, "plus");
        assert_eq!(result.account_id, "acc_7");
        let out_text = String::from_utf8_lossy(&out);
        assert!(
            out_text.contains("/oauth/authorize"),
            "the authorization URL is printed for manual use"
        );

        assert_eq!(issuer.get("grant_type"), "authorization_code");
        assert_eq!(issuer.get("code"), "auth-code-1");
        assert!(!issuer.get("code_verifier").is_empty());

        let creds = store::load().await.expect("load");
        assert_eq!(creds.access_token, access_token);
        assert_eq!(creds.refresh_token, "refresh-1");
        assert_eq!(creds.account_id, "acc_7");
        assert_eq!(creds.email, "user@example.com");
        let expires = creds.expires_at.expect("expiry");
        let target = Utc::now() + ChronoDuration::hours(1);
        assert!(
            (expires - target).num_seconds().abs() <= 5,
            "expiry within 5s of now+1h: {}",
            expires
        );
    }

    /// Go `TestLogin_StateMismatchIsRejected`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn login_state_mismatch_is_rejected() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();

        let issuer = FakeIssuer::start(&make_jwt(&chatgpt_claims("acc", "plus")), "");
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));
        let mutate: QueryMutator = Arc::new(|callback| {
            callback.insert("state".to_string(), "forged".to_string());
        });
        stack.push(seams::set_browser_opener_for_tests(fake_browser(Some(
            mutate,
        ))));

        let ctx = timeout_context(Duration::from_secs(10));
        let mut out: Vec<u8> = Vec::new();
        let (_, wait_err) = login(&ctx, &mut out).await.expect("login ran");
        let err = wait_err.expect("state mismatch error");
        assert!(err.to_string().contains("state mismatch"), "got: {err}");
        assert!(!store::logged_in().await);
    }

    /// Go `TestLogin_AuthorizationErrorIsSurfaced`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn login_authorization_error_is_surfaced() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();

        let issuer = FakeIssuer::start("unused", "");
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));
        let mutate: QueryMutator = Arc::new(|cb| {
            cb.remove("code");
            cb.insert("error".to_string(), "access_denied".to_string());
            cb.insert(
                "error_description".to_string(),
                "the user cancelled".to_string(),
            );
        });
        stack.push(seams::set_browser_opener_for_tests(fake_browser(Some(
            mutate,
        ))));

        let ctx = timeout_context(Duration::from_secs(10));
        let mut out: Vec<u8> = Vec::new();
        let (_, wait_err) = login(&ctx, &mut out).await.expect("login ran");
        let err = wait_err.expect("authorization error");
        assert!(err.to_string().contains("access_denied"), "got: {err}");
        assert!(!store::logged_in().await);
    }

    /// Go `TestStartLogin_ManualURLWithoutBrowserAndReLoginReplacesCredentials`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_manual_url_without_browser_and_relogin_replaces_credentials() {
        let creds_store = TempCreds::new().await;

        // Seed existing credentials to verify re-login replacement behavior.
        creds_store
            .write(&Credentials {
                access_token: "old-access-token".into(),
                refresh_token: "old-refresh-token".into(),
                account_id: "acc_old".into(),
                email: "old@example.com".into(),
                plan: "plus".into(),
                expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
                ..Default::default()
            })
            .await;

        let browser_calls = Arc::new(AtomicI32::new(0));
        let calls = Arc::clone(&browser_calls);
        let mut stack = SeamStack::default();
        stack.push(seams::set_browser_opener_for_tests(Arc::new(
            move |_ctx, _url| {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(Error::Message("browser unavailable in sandbox".into()))
            },
        )));

        let mut id_claims = chatgpt_claims("acc_new", "pro");
        id_claims["email"] = json!("new@example.com");
        let new_access = make_jwt(&chatgpt_claims("acc_new", "pro"));
        let new_id = make_jwt(&id_claims);
        let issuer = FakeIssuer::start(&new_access, &new_id);
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let ctx = Context::background();
        let session = start_login(&ctx).await.expect("start login");

        // StartLogin must never auto-launch a browser; manual URL usage works.
        assert_eq!(browser_calls.load(Ordering::SeqCst), 0);
        assert!(session.auth_url.contains("/oauth/authorize"));

        // Even if the user attempts OpenBrowser and it fails, the flow stays usable.
        let open_err = session.open_browser(&ctx).await.expect_err("browser fails");
        assert!(open_err.to_string().contains("browser unavailable"));
        assert_eq!(browser_calls.load(Ordering::SeqCst), 1);

        let cb = trigger_callback(&session.auth_url, None);

        let ctx = timeout_context(Duration::from_secs(10));
        let (result, wait_err) = session.wait(&ctx).await;
        join_callback(cb).await.expect("callback completes");
        assert!(wait_err.is_none(), "wait error: {wait_err:?}");
        let result = result.expect("committed result");
        assert_eq!(result.email, "new@example.com");
        assert_eq!(result.plan, "pro");
        assert_eq!(result.account_id, "acc_new");

        let creds = store::load().await.expect("load");
        assert_eq!(creds.access_token, new_access);
        assert_eq!(creds.account_id, "acc_new");
        assert_eq!(creds.email, "new@example.com");

        // Go's deferred session.Close(); wait() already shut the server down.
        let _ = session.close().await;
    }

    /// Go `TestStartLogin_CancelPreservesExistingCredentials/cancel_via_context`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_cancel_preserves_existing_credentials_via_context() {
        let creds_store = TempCreds::new().await;
        let existing = existing_credentials();
        creds_store.write(&existing).await;

        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let ctx = Context::background();
        let session = start_login(&ctx).await.expect("start login");

        let wait_ctx = Context::background();
        wait_ctx.cancel.cancel();
        let (result, err) = session.wait(&wait_ctx).await;
        assert!(result.is_none());
        let err = err.expect("cancelled error");
        assert!(is_cancelled(&err), "got: {err}");

        let creds = store::load().await.expect("load");
        assert_eq!(creds.access_token, existing.access_token);
        assert_eq!(creds.email, existing.email);

        let _ = session.close().await;
    }

    /// Go `TestStartLogin_CancelPreservesExistingCredentials/cancel via Close unblocks Wait and keeps credentials`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_cancel_via_close_unblocks_wait_and_keeps_credentials() {
        let creds_store = tokio::time::timeout(Duration::from_secs(5), TempCreds::new())
            .await
            .expect("TempCreds did not acquire the crate test lock within 5s");
        let existing = existing_credentials();
        tokio::time::timeout(Duration::from_secs(5), creds_store.write(&existing))
            .await
            .expect("write credentials within 5s");

        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let ctx = Context::background();
        let session = tokio::time::timeout(Duration::from_secs(5), start_login(&ctx))
            .await
            .expect("start login within 5s")
            .expect("start login");

        let waiter = Arc::clone(&session);
        let wait_task = tokio::spawn(async move { waiter.wait(&Context::background()).await });

        tokio::time::timeout(Duration::from_secs(5), session.close())
            .await
            .expect("close within 5s")
            .expect("close ok");

        let (result, err) = tokio::time::timeout(Duration::from_secs(5), wait_task)
            .await
            .expect("Wait did not unblock after Close")
            .expect("wait task panicked");
        assert!(result.is_none());
        let err = err.expect("cancelled error");
        assert!(is_cancelled(&err), "got: {err}");

        let creds = tokio::time::timeout(Duration::from_secs(5), store::load())
            .await
            .expect("store load within 5s")
            .expect("load");
        assert_eq!(creds.access_token, existing.access_token);
        assert_eq!(creds.account_id, existing.account_id);
    }

    /// Go `TestStartLogin_CancelDuringTokenExchangePreservesExistingCredentials`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_cancel_during_token_exchange_preserves_existing_credentials() {
        let creds_store = TempCreds::new().await;
        let existing = existing_credentials();
        creds_store.write(&existing).await;

        let gate = Arc::new(Gate::new());
        // Panic-safe: unblock the issuer handler if the test unwinds before
        // the explicit release (Go's t.Cleanup(unblock)).
        let _gate_guard = GateGuard(Arc::clone(&gate));
        let issuer_gate = Arc::clone(&gate);
        let issuer = IssuerServer::start(Arc::new(move |_request, stream| {
            issuer_gate.entered();
            // Go: select { <-releaseExchange; <-r.Context().Done() }.
            issuer_gate.wait_release(stream);
            IssuerResponse {
                status: 200,
                body: "{\"access_token\":\"should-not-be-saved\",\"refresh_token\":\"should-not-be-saved-refresh\",\"expires_in\":3600}".into(),
            }
        }));

        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let ctx = Context::background();
        let session = start_login(&ctx).await.expect("start login");

        let waiter = Arc::clone(&session);
        let wait_task = tokio::spawn(async move { waiter.wait(&Context::background()).await });

        let cb = trigger_callback(&session.auth_url, None);

        let entered = Arc::clone(&gate);
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .expect("token exchange never started");

        // Cancel while the token exchange is in flight.
        let _ = session.close().await;
        gate.release();

        let (result, err) = tokio::time::timeout(Duration::from_secs(5), wait_task)
            .await
            .expect("Wait did not return after cancellation during exchange")
            .expect("wait task panicked");
        let _ = join_callback(cb).await;

        assert!(result.is_none());
        assert!(err.is_some(), "wait must report an error");

        let creds = store::load().await.expect("load");
        assert_eq!(creds.access_token, existing.access_token);
        assert_eq!(creds.email, existing.email);
    }

    /// Go `TestStartLogin_FailuresPreserveExistingCredentials` (4-case table).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_failures_preserve_existing_credentials() {
        let creds_store = TempCreds::new().await;
        let existing = existing_credentials();
        creds_store.write(&existing).await;

        let failing_issuer = IssuerServer::start(Arc::new(|_request, _stream| IssuerResponse {
            status: 400,
            body: "invalid_grant".into(),
        }));
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&failing_issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        type Mutate = QueryMutator;
        let cases: Vec<(&str, Option<Mutate>, &str)> = vec![
            (
                "state mismatch",
                Some(Arc::new(|v: &mut HashMap<String, String>| {
                    v.insert("state".to_string(), "wrong-state".to_string());
                })),
                "state mismatch",
            ),
            (
                "authorization denied",
                Some(Arc::new(|v: &mut HashMap<String, String>| {
                    v.remove("code");
                    v.insert("error".to_string(), "access_denied".to_string());
                    v.insert(
                        "error_description".to_string(),
                        "cancelled by user".to_string(),
                    );
                })),
                "access_denied",
            ),
            (
                "missing code",
                Some(Arc::new(|v: &mut HashMap<String, String>| {
                    v.remove("code");
                })),
                "no authorization code",
            ),
            ("token exchange HTTP failure", None, "HTTP 400"),
        ];

        for (name, mutate, want_err) in cases {
            let ctx = Context::background();
            let session = start_login(&ctx).await.expect("start login");

            let cb = trigger_callback(&session.auth_url, mutate);
            let ctx = timeout_context(Duration::from_secs(10));
            let (_, err) = session.wait(&ctx).await;
            join_callback(cb).await.expect("callback completes");
            let err = err.expect("failure error");
            assert!(err.to_string().contains(want_err), "{name}: got {err}");

            let creds = store::load().await.expect("load");
            assert_eq!(creds.access_token, existing.access_token, "{name}");
            assert_eq!(creds.refresh_token, existing.refresh_token, "{name}");
            assert_eq!(creds.email, existing.email, "{name}");

            let _ = session.close().await;
        }
    }

    /// Go `TestStartLogin_PortAlreadyInUsePreservesCredentials`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_port_already_in_use_preserves_credentials() {
        let creds_store = TempCreds::new().await;
        let existing = Credentials {
            access_token: "existing-access-token".into(),
            email: "existing@example.com".into(),
            expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
            ..Default::default()
        };
        creds_store.write(&existing).await;

        let occupied = std::net::TcpListener::bind("127.0.0.1:0").expect("bind occupied");
        let occupied_addr = occupied.local_addr().expect("occupied addr").to_string();

        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests(&occupied_addr));

        let err = match start_login(&Context::background()).await {
            Ok(_) => panic!("port in use must fail"),
            Err(e) => e,
        };
        assert!(
            err.to_string()
                .contains("is another sign-in already in progress"),
            "got: {err}"
        );

        let creds = store::load().await.expect("load");
        assert_eq!(creds.access_token, existing.access_token);
        drop(occupied);
    }

    /// Go `TestStartLogin_SaveFailureReturnsHTTPErrorToBrowser`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_save_failure_returns_http_error_to_browser() {
        // Point credentials path under a regular file so the save fails
        // deterministically regardless of user privileges. The seam is
        // process-global, so hold the crate-wide lock for the whole test.
        let _guard = crate::test_lock::lock().await;
        let dir = tempfile::TempDir::new().expect("tempdir");
        let blocker = dir.path().join("not-a-dir");
        let creds_path = blocker.join("chatgpt-auth.json");

        let mut stack = SeamStack::default();
        stack.push(seams::set_credentials_path_for_tests(&creds_path));

        let access = make_jwt(&chatgpt_claims("acc_fail_save", "plus"));
        let issuer = FakeIssuer::start(&access, "");
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let ctx = Context::background();
        let session = start_login(&ctx).await.expect("start login");
        // start_login's create_dir_all made the blocker a directory; replace
        // it with a regular file so the commit's lock/save fails (ENOTDIR).
        std::fs::remove_dir_all(&blocker).expect("remove blocker dir");
        std::fs::write(&blocker, b"x").expect("write blocker file");

        let cb = trigger_callback(&session.auth_url, None);
        let ctx = timeout_context(Duration::from_secs(10));
        let (_, wait_err) = session.wait(&ctx).await;
        assert!(wait_err.is_some(), "wait must fail");

        let (status, body) = join_callback(cb).await.expect("callback completes");
        assert_eq!(status, 500);
        assert!(body.contains("Sign-in failed"), "body: {body}");
        assert!(!body.contains("Signed in to ChatGPT"), "body: {body}");

        let _ = session.close().await;
    }

    /// Go `TestCancelPreservesSettledLoginFailure`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancel_preserves_settled_login_failure() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");
        let failure = Error::Message("authorization failed".into());
        session.settle_error_for_tests(failure.clone()).await;

        let (result, cancel_err) = session.cancel().await;
        assert!(result.is_none());
        let cancel_err = cancel_err.expect("cancel error");
        assert_eq!(cancel_err.to_string(), failure.to_string());

        let wait_ctx = Context::background();
        wait_ctx.cancel.cancel();
        let (_, wait_err) = session.wait(&wait_ctx).await;
        let wait_err = wait_err.expect("wait error");
        assert_eq!(wait_err.to_string(), failure.to_string());

        let _ = session.close().await;
    }

    /// Go `TestStartLogin_CancelAfterCommitReportsCommittedResult`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_cancel_after_commit_reports_committed_result() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();

        let mut id_claims = chatgpt_claims("acc_commit", "pro");
        id_claims["email"] = json!("committed@example.com");
        let access = make_jwt(&chatgpt_claims("acc_commit", "pro"));
        let id_tok = make_jwt(&id_claims);
        let issuer = FakeIssuer::start(&access, &id_tok);
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        // Complete the browser callback before Wait or Cancel runs.
        let cb = trigger_callback(&session.auth_url, None);
        join_callback(cb).await.expect("callback completes");

        // Cancel now races after persistence already succeeded: it must
        // report the committed result instead of falsely claiming
        // cancellation.
        let (committed, err) = session.cancel().await;
        assert!(err.is_none(), "cancel error: {err:?}");
        let committed = committed.expect("committed result");
        assert_eq!(committed.email, "committed@example.com");

        let (wait_result, wait_err) = session.wait(&Context::background()).await;
        assert!(wait_err.is_none(), "wait error: {wait_err:?}");
        let wait_result = wait_result.expect("wait result");
        assert_eq!(wait_result.email, "committed@example.com");

        let _ = session.close().await;
    }

    /// Go `TestLoadSnapshot_DoesNotBlockBehindTokenRefresh`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn load_snapshot_does_not_block_behind_token_refresh() {
        let creds_store = TempCreds::new().await;
        creds_store
            .write(&Credentials {
                access_token: "expired-access".into(),
                refresh_token: "refresh-token".into(),
                email: "snap@example.com".into(),
                plan: "plus".into(),
                expires_at: Some(Utc::now() - ChronoDuration::hours(1)),
                ..Default::default()
            })
            .await;

        let gate = Arc::new(Gate::new());
        // Panic-safe: unblock the issuer handler if the test unwinds before
        // the explicit release (Go's t.Cleanup(unblock)).
        let _gate_guard = GateGuard(Arc::clone(&gate));
        let refresh_gate = Arc::clone(&gate);
        let issuer = IssuerServer::start(Arc::new(move |_request, stream| {
            refresh_gate.entered();
            refresh_gate.wait_release(stream);
            IssuerResponse {
                status: 200,
                body: "{\"access_token\":\"refreshed-access\",\"expires_in\":3600}".into(),
            }
        }));
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));

        let refresh_ctx = Context::background();
        let refresh_task =
            tokio::spawn(async move { super::super::token::access_token(&refresh_ctx).await });

        let entered = Arc::clone(&gate);
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .expect("token refresh never started");

        // While access_token holds storeMu across the in-flight HTTP
        // refresh, load_snapshot must return immediately without blocking.
        let snap = tokio::time::timeout(Duration::from_secs(2), store::load_snapshot())
            .await
            .expect("load_snapshot blocked behind in-flight token refresh")
            .expect("snapshot load");
        assert_eq!(snap.email, "snap@example.com");

        gate.release();
        refresh_task
            .await
            .expect("refresh task")
            .expect("refresh ok");
    }

    /// Coordinator-required addition (no Go counterpart): the wait loop's
    /// timeout path, including the Go duration formatting of the message.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_wait_times_out_and_formats_go_duration() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));
        stack.push(seams::set_login_timeout_for_tests(Duration::from_secs(2)));

        // Go time.Duration.String formatting used in the timeout message.
        assert_eq!(go_duration_string(Duration::from_secs(600)), "10m0s");
        assert_eq!(go_duration_string(Duration::from_secs(2)), "2s");

        let session = start_login(&Context::background())
            .await
            .expect("start login");
        let start = Instant::now();
        let (result, err) = session.wait(&Context::background()).await;
        assert!(result.is_none());
        let err = err.expect("timeout error");
        assert!(
            err.to_string()
                .contains("timed out after 2s waiting for the browser sign-in to complete"),
            "got: {err}"
        );
        assert!(
            start.elapsed() >= Duration::from_secs(2),
            "waited the full timeout"
        );

        let _ = session.close().await;
    }

    /// Go `TestStartLogin_CancelWhileCallbackBlockedBehindTokenRefresh`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_cancel_while_callback_blocked_behind_token_refresh() {
        let creds_store = TempCreds::new().await;
        creds_store
            .write(&Credentials {
                access_token: "expired-existing-access".into(),
                refresh_token: "existing-refresh-token".into(),
                email: "existing@example.com".into(),
                plan: "plus".into(),
                expires_at: Some(Utc::now() - ChronoDuration::hours(1)),
                ..Default::default()
            })
            .await;

        let refresh_gate = Arc::new(Gate::new());
        // Panic-safe: unblock the issuer handler if the test unwinds before
        // the explicit release (Go's t.Cleanup(unblock)).
        let _gate_guard = GateGuard(Arc::clone(&refresh_gate));
        let (exchanged_tx, exchanged_rx) = std::sync::mpsc::channel::<()>();
        let new_access = make_jwt(&chatgpt_claims("acc_cancelled_login", "pro"));
        let handler_refresh_gate = Arc::clone(&refresh_gate);
        let handler_exchanged_tx = exchanged_tx.clone();
        let issuer = IssuerServer::start(Arc::new(move |request, stream| {
            if request.content_type.contains("application/json") {
                // Refresh grant from access_token (holds storeMu).
                handler_refresh_gate.entered();
                handler_refresh_gate.wait_release(stream);
                return IssuerResponse {
                    status: 200,
                    body: "{\"access_token\":\"refreshed-existing-access\",\"refresh_token\":\"existing-refresh-token\",\"expires_in\":3600}".into(),
                };
            }
            // Authorization-code exchange from the new login callback.
            let body = serde_json::json!({
                "access_token": new_access,
                "refresh_token": "cancelled-login-refresh",
                "expires_in": 3600,
            });
            let _ = handler_exchanged_tx.send(());
            IssuerResponse {
                status: 200,
                body: body.to_string(),
            }
        }));

        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        // Start a refresh so storeMu is held across the HTTP call.
        let refresh_ctx = Context::background();
        let refresh_task =
            tokio::spawn(async move { super::super::token::access_token(&refresh_ctx).await });
        let entered = Arc::clone(&refresh_gate);
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .expect("token refresh never started");

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        let waiter = Arc::clone(&session);
        let wait_task = tokio::spawn(async move { waiter.wait(&Context::background()).await });

        // Trigger the OAuth callback; it exchanges its code and then blocks
        // on storeMu inside commit_credentials behind the in-flight refresh.
        let cb = trigger_callback(&session.auth_url, None);
        tokio::task::spawn_blocking(move || exchanged_rx.recv_timeout(Duration::from_secs(5)))
            .await
            .expect("join")
            .expect("authorization code exchange never completed");

        // Cancel must return immediately without waiting for storeMu or the
        // 5s HTTP server shutdown, and must settle cancellation before save
        // runs.
        let canceller = Arc::clone(&session);
        let cancel_task = tokio::spawn(async move { canceller.cancel().await });
        let (result, cancel_err) = tokio::time::timeout(Duration::from_secs(2), cancel_task)
            .await
            .expect("Cancel blocked behind in-flight token refresh")
            .expect("cancel task panicked");
        assert!(result.is_none());
        let cancel_err = cancel_err.expect("cancel error");
        assert!(
            is_cancelled(&cancel_err),
            "cancel must win before commit_credentials acquires storeMu: got {cancel_err}"
        );

        // Now let the refresh finish and release storeMu.
        refresh_gate.release();
        refresh_task
            .await
            .expect("refresh task")
            .expect("refresh ok");
        let _ = join_callback(cb).await;

        let (result, err) = tokio::time::timeout(Duration::from_secs(5), wait_task)
            .await
            .expect("Wait did not return after Cancel")
            .expect("wait task panicked");
        assert!(result.is_none());
        let err = err.expect("cancelled error");
        assert!(is_cancelled(&err), "got: {err}");

        // Credentials on disk must reflect the refreshed existing login,
        // NOT the cancelled new login.
        let creds = store::load().await.expect("load");
        assert_eq!(creds.access_token, "refreshed-existing-access");
        assert_eq!(creds.email, "existing@example.com");
    }

    /// Go `TestStartLogin_CancelDoesNotBlockBehindGracefulShutdown`.
    ///
    /// Adapted: the Rust server has no injectable `http.ServeMux` handler,
    /// so the in-flight connection is held by the `on_before_commit`
    /// session hook instead of a stuck `/test-stuck` route — the same
    /// unsettled-session + blocked-graceful-shutdown state the Go test
    /// asserts on (documented in `docs/port/platform-chatgpt.md`). The
    /// hook only runs after a successful token exchange, so unlike the Go
    /// test this variant needs a fake issuer for the callback to reach
    /// the stall point.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_cancel_does_not_block_behind_graceful_shutdown() {
        let _creds = TempCreds::new().await;
        let issuer = FakeIssuer::start(
            &make_jwt(&chatgpt_claims("acc_stuck", "pro")),
            &make_jwt(&chatgpt_claims("acc_stuck", "pro")),
        );
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        let gate = Arc::new(Gate::new());
        // Panic-safe: an unwinding test must not leave the callback thread
        // blocked in the hook (it would hold the session and the port).
        let _guard = HookGuard::new(Arc::clone(&gate), Arc::clone(&session));
        let hook_gate = Arc::clone(&gate);
        *session
            .on_before_commit
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            hook_gate.entered();
            hook_gate.wait_release_blocking();
        }));

        let cb = trigger_callback(&session.auth_url, None);
        let entered = Arc::clone(&gate);
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .expect("stuck handler was never entered");

        let closer = Arc::clone(&session);
        let close_task = tokio::spawn(async move { closer.close().await });

        // Give Close time to enter the graceful shutdown waiting for the
        // stuck connection, then Cancel must abort immediately rather than
        // blocking behind the 5s grace period, and must interrupt Shutdown.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let start = Instant::now();
        let (result, cancel_err) =
            match tokio::time::timeout(Duration::from_secs(2), session.cancel()).await {
                Ok(res) => res,
                Err(_) => {
                    gate.release();
                    panic!("Cancel blocked behind graceful shutdown");
                }
            };
        assert!(result.is_none());
        let cancel_err = cancel_err.expect("cancel error");
        assert!(is_cancelled(&cancel_err), "got: {cancel_err}");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "Cancel blocked behind graceful shutdown"
        );

        let close_result = tokio::time::timeout(Duration::from_secs(2), close_task)
            .await
            .expect("Close did not unblock after Cancel interrupted graceful shutdown")
            .expect("close task panicked");
        assert!(close_result.is_ok(), "close: {close_result:?}");

        gate.release();
        let _ = tokio::time::timeout(Duration::from_secs(5), join_callback(cb))
            .await
            .expect("callback within 5s");
    }

    /// Go `TestStartLogin_OverlappingCallbacksSettleAtomically/failure settled first prevents concurrent callback from saving`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn overlapping_callbacks_failure_settled_first_prevents_saving() {
        let creds_store = TempCreds::new().await;
        creds_store
            .write(&Credentials {
                access_token: "existing-access".into(),
                email: "existing@example.com".into(),
                expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
                ..Default::default()
            })
            .await;

        let issuer = FakeIssuer::start("should-not-overwrite", "");
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        let gate = Arc::new(Gate::new());
        // Panic-safe: an unwinding test must not leave the callback thread
        // blocked in the hook while it holds STORE_MU + the store file lock.
        let _guard = HookGuard::new(Arc::clone(&gate), Arc::clone(&session));
        let hook_gate = Arc::clone(&gate);
        *session
            .on_before_commit
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            hook_gate.entered();
            hook_gate.wait_release_blocking();
        }));

        let waiter = Arc::clone(&session);
        let wait_task = tokio::spawn(async move { waiter.wait(&Context::background()).await });

        // Trigger callback 2 with a valid code and capture its HTTP response
        // so we prove it reached commit_credentials and was rejected there
        // (400 "Sign-in cancelled"), not aborted during token exchange.
        let cb2 = trigger_callback(&session.auth_url, None);
        let entered = Arc::clone(&gate);
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .expect("callback 2 did not finish code exchange and reach commit_credentials");

        // Callback 1 arrives with an OAuth error and immediately settles the
        // session under the state mutex.
        let error_mutate: QueryMutator = Arc::new(|v| {
            v.remove("code");
            v.insert("error".to_string(), "access_denied".to_string());
            v.insert("error_description".to_string(), "denied".to_string());
        });
        let cb1 = trigger_callback(&session.auth_url, Some(error_mutate));
        let _ = tokio::time::timeout(Duration::from_secs(5), join_callback(cb1))
            .await
            .expect("callback 1 within 5s");

        assert!(
            wait_settled(&session, Duration::from_secs(5)).await,
            "callback 1 did not settle session failure"
        );

        // Release callback 2 into commit_credentials: the settled failure
        // must block persistence atomically.
        gate.release();
        let (status, body) = tokio::time::timeout(Duration::from_secs(5), join_callback(cb2))
            .await
            .expect("callback 2 within 5s")
            .expect("callback 2 response");
        assert_eq!(
            status, 400,
            "callback 2 must be rejected at commit_credentials, not during code exchange"
        );
        assert!(body.contains("Sign-in cancelled"), "body: {body}");
        assert!(!body.contains("Signed in to ChatGPT"), "body: {body}");

        let (result, err) = tokio::time::timeout(Duration::from_secs(5), wait_task)
            .await
            .expect("Wait did not return failure")
            .expect("wait task panicked");
        assert!(result.is_none());
        let err = err.expect("failure error");
        assert!(err.to_string().contains("access_denied"), "got: {err}");

        // Because settle_error settled atomically under the mutex, existing
        // credentials were NOT overwritten.
        let creds = tokio::time::timeout(Duration::from_secs(5), store::load())
            .await
            .expect("store load within 5s")
            .expect("load");
        assert_eq!(creds.access_token, "existing-access");
        assert_eq!(creds.email, "existing@example.com");

        let _ = tokio::time::timeout(Duration::from_secs(5), session.close())
            .await
            .expect("close within 5s");
    }

    /// Go `TestStartLogin_OverlappingCallbacksSettleAtomically/commit winning before error Wait returns committed result`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn overlapping_callbacks_commit_winning_returns_committed_result() {
        let _creds = tokio::time::timeout(Duration::from_secs(5), TempCreds::new())
            .await
            .expect("TempCreds did not acquire the crate test lock within 5s");
        let mut stack = SeamStack::default();

        let mut id_claims = chatgpt_claims("acc_winner", "pro");
        id_claims["email"] = json!("winner@example.com");
        let issuer = FakeIssuer::start(
            &make_jwt(&chatgpt_claims("acc_winner", "pro")),
            &make_jwt(&id_claims),
        );
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session =
            tokio::time::timeout(Duration::from_secs(5), start_login(&Context::background()))
                .await
                .expect("start login within 5s")
                .expect("start login");

        // Callback 1 succeeds and commits while Wait is not yet reading; a
        // later error callback must not overwrite the committed outcome.
        let cb1 = trigger_callback(&session.auth_url, None);
        tokio::time::timeout(Duration::from_secs(5), join_callback(cb1))
            .await
            .expect("callback 1 within 5s")
            .expect("callback 1");

        let error_mutate: QueryMutator = Arc::new(|v| {
            v.remove("code");
            v.insert("error".to_string(), "access_denied".to_string());
        });
        let cb2 = trigger_callback(&session.auth_url, Some(error_mutate));
        let cb2_result = tokio::time::timeout(Duration::from_secs(5), join_callback(cb2))
            .await
            .expect("callback 2 within 5s");
        // Go does not inspect this response, only that the callback
        // completes; the server now answers a malformed request with a 400
        // instead of a bare close, so a hang here names the real cause
        // (previously an opaque zero-byte "no status line" EOF).
        let (_status, _body) = cb2_result.expect("callback 2 response");

        let (result, err) =
            tokio::time::timeout(Duration::from_secs(5), session.wait(&Context::background()))
                .await
                .expect("wait within 5s");
        assert!(err.is_none(), "wait error: {err:?}");
        let result = result.expect("committed result");
        assert_eq!(result.email, "winner@example.com");

        let _ = tokio::time::timeout(Duration::from_secs(5), session.close())
            .await
            .expect("close within 5s");
    }

    /// Go `assertRebindable`: the listener must be released and rebindable.
    ///
    /// Bounded retry: a concurrent test's ephemeral bind can transiently take
    /// the port (a LISTEN socket blocks bind even with SO_REUSEADDR), so a
    /// single attempt flakes. Retrying for up to 2s absorbs that window
    /// without hiding a real leak — a port held longer still fails, with the
    /// last error and the suspicion named.
    fn assert_rebindable(addr: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        let last_err = loop {
            match std::net::TcpListener::bind(addr) {
                Ok(listener) => {
                    drop(listener);
                    return;
                }
                Err(e) => {
                    if Instant::now() >= deadline {
                        break e;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        };
        panic!(
            "listener on {addr} must be released and rebindable: {last_err:?} \
             (still bound after 2s of retries — a leaked listener or a \
             concurrent test holding the port)"
        );
    }

    /// Unblocks a [`Gate`] when the test unwinds (Go's `t.Cleanup(unblock)`):
    /// an orphaned handler thread blocked in [`Gate::wait_release_blocking`]
    /// would otherwise hold its locks (STORE_MU, the store file lock, a
    /// callback port) forever and hang every test queued behind it.
    struct GateGuard(Arc<Gate>);

    impl Drop for GateGuard {
        fn drop(&mut self) {
            // Each blocked hook entry consumes one release message; a few
            // extra cover overlapping callbacks (buffered, harmless).
            for _ in 0..4 {
                self.0.release();
            }
        }
    }

    /// [`GateGuard`] plus session teardown for tests that install a blocking
    /// hook on a live session: on unwind it releases the gate, drops the
    /// hooks so no late callback re-enters a now-unblocked hook, and releases
    /// the listener port synchronously. Declared before the hook install so
    /// it exists even if the install or a later assert panics.
    struct HookGuard {
        gate: Arc<Gate>,
        session: Arc<LoginSession>,
    }

    impl HookGuard {
        fn new(gate: Arc<Gate>, session: Arc<LoginSession>) -> Self {
            Self { gate, session }
        }
    }

    impl Drop for HookGuard {
        fn drop(&mut self) {
            for _ in 0..4 {
                self.gate.release();
            }
            // Synchronous: cancel contexts, stop the accept loop, release
            // the port. Idempotent via the session's close_once.
            self.session.close_listener_now();
            for hook in [
                &self.session.on_before_commit,
                &self.session.on_before_revalidate,
                &self.session.on_after_commit,
            ] {
                *hook.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
    }

    /// Go `TestStartLogin_ListenerFreedImmediatelyOnCancelCloseErrorSuccess/cancel`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn listener_freed_immediately_on_cancel() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");
        let addr = session.listener_addr().expect("listener addr");

        let (result, cancel_err) = session.cancel().await;
        assert!(result.is_none());
        let cancel_err = cancel_err.expect("cancel error");
        assert!(is_cancelled(&cancel_err), "got: {cancel_err}");
        assert_rebindable(&addr);
    }

    /// Go `TestStartLogin_ListenerFreedImmediatelyOnCancelCloseErrorSuccess/close`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn listener_freed_immediately_on_close() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");
        let addr = session.listener_addr().expect("listener addr");

        session.close().await.expect("close ok");
        assert_rebindable(&addr);
    }

    /// Go `TestStartLogin_ListenerFreedImmediatelyOnCancelCloseErrorSuccess/error`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn listener_freed_immediately_on_error() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");
        let addr = session.listener_addr().expect("listener addr");

        let error_mutate: QueryMutator = Arc::new(|v| {
            v.remove("code");
            v.insert("error".to_string(), "access_denied".to_string());
        });
        let cb = trigger_callback(&session.auth_url, Some(error_mutate));
        let (_, wait_err) = session.wait(&Context::background()).await;
        let _ = join_callback(cb).await;
        let wait_err = wait_err.expect("wait error");
        assert!(
            wait_err.to_string().contains("access_denied"),
            "got: {wait_err}"
        );
        assert_rebindable(&addr);
    }

    /// Go `TestStartLogin_ListenerFreedImmediatelyOnCancelCloseErrorSuccess/success`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn listener_freed_immediately_on_success() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        let issuer = FakeIssuer::start(&make_jwt(&chatgpt_claims("acc_ok", "plus")), "");
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");
        let addr = session.listener_addr().expect("listener addr");

        let cb = trigger_callback(&session.auth_url, None);
        let (_, wait_err) = session.wait(&Context::background()).await;
        let _ = join_callback(cb).await;
        assert!(wait_err.is_none(), "wait error: {wait_err:?}");
        assert_rebindable(&addr);
    }

    /// Go `TestStartLogin_ListenerFreedImmediatelyOnCancelCloseErrorSuccess/committed cancel waits for shared listener close while Wait shuts down and 200 OK completes`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn committed_cancel_waits_for_shared_listener_close() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();

        let mut id_claims = chatgpt_claims("acc_comm_cancel", "pro");
        id_claims["email"] = json!("commcancel@example.com");
        let issuer = FakeIssuer::start(
            &make_jwt(&chatgpt_claims("acc_comm_cancel", "pro")),
            &make_jwt(&id_claims),
        );
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let state = GatedState::new(None);
        stack.push(seams::set_callback_listener_for_tests(
            gated_listener_factory(Arc::clone(&state)),
        ));

        let session = start_login(&Context::background())
            .await
            .expect("start login");
        let addr = session.listener_addr().expect("listener addr");

        // Hold the winning 200 OK handler in flight: Go used a stuck mux
        // handler + RegisterOnShutdown; the on_after_commit hook runs inside
        // the connection handler before the response is written.
        let response_gate = Arc::new(Gate::new());
        // Panic-safe: an unwinding test must not leave the winning handler
        // blocked in the hook (it would hold the session and the port).
        let _guard = HookGuard::new(Arc::clone(&response_gate), Arc::clone(&session));
        let hook_gate = Arc::clone(&response_gate);
        *session
            .on_after_commit
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            hook_gate.entered();
            hook_gate.wait_release_blocking();
        }));

        let waiter = Arc::clone(&session);
        let wait_task = tokio::spawn(async move { waiter.wait(&Context::background()).await });

        let cb = trigger_callback(&session.auth_url, None);

        let entered = Arc::clone(&response_gate);
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .expect("callback did not commit credentials");

        // Wait wakes on commit and its deferred close enters the graceful
        // shutdown, which closes the shared listener and pauses inside the
        // gated underlying close while the winning 200 OK handler is paused.
        let gated_state = Arc::clone(&state);
        tokio::task::spawn_blocking(move || gated_state.wait_entered())
            .await
            .expect("join");

        // Cancel while Shutdown's underlying listener close is still in
        // progress and the 200 OK response is still in flight: Cancel must
        // wait for the shared once-close listener to finish closing.
        let canceller = Arc::clone(&session);
        let cancel_task = tokio::spawn(async move { canceller.cancel().await });

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !cancel_task.is_finished(),
            "Cancel returned before underlying listener Close finished"
        );
        assert!(!state.finished(), "underlying Close must still be blocked");
        assert_eq!(
            state.calls(),
            1,
            "underlying Close must only be entered once"
        );

        state.release();

        let (committed, err) = tokio::time::timeout(Duration::from_secs(5), cancel_task)
            .await
            .expect("Cancel did not return after underlying listener Close finished")
            .expect("cancel task panicked");
        assert!(err.is_none(), "cancel error: {err:?}");
        let committed = committed.expect("committed result");
        assert_eq!(committed.email, "commcancel@example.com");
        assert!(
            state.finished(),
            "underlying listener must be fully closed before Cancel returns"
        );
        assert_eq!(
            state.calls(),
            1,
            "underlying listener Close must run exactly once"
        );

        assert_rebindable(&addr);

        // The graceful shutdown proceeded past listener close and was still
        // awaiting the in-flight 200 OK handler rather than aborting it.
        response_gate.release();
        let (status, body) = tokio::time::timeout(Duration::from_secs(5), join_callback(cb))
            .await
            .expect("callback within 5s")
            .expect("callback response");
        assert_eq!(status, 200, "body: {body}");
        assert!(body.contains("Signed in to ChatGPT"), "body: {body}");

        let (result, wait_err) = tokio::time::timeout(Duration::from_secs(5), wait_task)
            .await
            .expect("Wait did not return after response completed")
            .expect("wait task panicked");
        assert!(wait_err.is_none(), "wait error: {wait_err:?}");
        let result = result.expect("wait result");
        assert_eq!(result.email, "commcancel@example.com");
    }

    /// Go `TestStartLogin_ListenerFreedImmediatelyOnCancelCloseErrorSuccess/losing overlapping token exchange does not delay Wait after commit`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn losing_overlapping_token_exchange_does_not_delay_wait_after_commit() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();

        let mut id_claims = chatgpt_claims("acc_fast", "pro");
        id_claims["email"] = json!("fast@example.com");
        let access_token = make_jwt(&chatgpt_claims("acc_fast", "pro"));
        let id_token = make_jwt(&id_claims);

        let slow_gate = Arc::new(Gate::new());
        // Panic-safe: unblock the issuer handler if the test unwinds before
        // the explicit release (Go's t.Cleanup(unblock)).
        let _gate_guard = GateGuard(Arc::clone(&slow_gate));
        let (slow_cancelled_tx, slow_cancelled_rx) = std::sync::mpsc::channel::<()>();
        let handler_gate = Arc::clone(&slow_gate);
        let handler_cancelled_tx = slow_cancelled_tx.clone();
        let issuer = IssuerServer::start(Arc::new(move |request, stream| {
            let form = parse_form(&request.body);
            if form.get("code").map(String::as_str) == Some("slow-code") {
                handler_gate.entered();
                // Go: <-r.Context().Done() — fires when the losing
                // exchange's client is aborted by the shutdown.
                handler_gate.wait_release(stream);
                let _ = handler_cancelled_tx.send(());
                return IssuerResponse {
                    status: 400,
                    body: String::new(),
                };
            }
            let body = serde_json::json!({
                "access_token": access_token,
                "refresh_token": "refresh-fast",
                "id_token": id_token,
                "expires_in": 3600,
            });
            IssuerResponse {
                status: 200,
                body: body.to_string(),
            }
        }));

        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        // Start a losing callback whose token exchange hangs until its
        // client is aborted.
        let slow_mutate: QueryMutator = Arc::new(|v| {
            v.insert("code".to_string(), "slow-code".to_string());
        });
        let slow_done = trigger_callback(&session.auth_url, Some(slow_mutate));
        let entered = Arc::clone(&slow_gate);
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .expect("slow exchange never started");

        // Second callback completes quickly and commits.
        let fast_done = trigger_callback(&session.auth_url, None);

        let start = Instant::now();
        let (result, wait_err) = session.wait(&Context::background()).await;
        assert!(wait_err.is_none(), "wait error: {wait_err:?}");
        let result = result.expect("committed result");
        assert_eq!(result.email, "fast@example.com");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "Wait must not block for 5s shutdown timeout behind losing exchange"
        );

        let _ = join_callback(fast_done).await;
        // The losing exchange's client was aborted by the shutdown.
        tokio::task::spawn_blocking(move || slow_cancelled_rx.recv_timeout(Duration::from_secs(5)))
            .await
            .expect("join")
            .expect("losing exchange was not cancelled");
        let _ = join_callback(slow_done).await;
    }

    /// Go `TestStartLogin_CancelPromptlyWhileExternalFileLockHeld`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_cancel_promptly_while_external_file_lock_held() {
        if !os_file_lock_available() {
            return; // Go `requireOSFileLock` skip.
        }
        let creds_store = TempCreds::new().await;

        let issuer = FakeIssuer::start(&make_jwt(&chatgpt_claims("acc_new", "pro")), "");
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        // Hold the cross-process lock externally so commitCredentials
        // blocks in acquire_store_file_lock rather than finishing
        // immediately.
        let lock_path = super::super::lock::lock_path_for(&creds_store.path);
        let external_lock =
            super::super::lock::try_acquire_file_lock(&lock_path).expect("external file lock");

        let (contended_tx, contended_rx) = std::sync::mpsc::channel::<()>();
        stack.push(seams::set_on_file_lock_contended(Arc::new(move || {
            let _ = contended_tx.send(());
        })));

        let cb = trigger_callback(&session.auth_url, None);
        tokio::task::spawn_blocking(move || contended_rx.recv_timeout(Duration::from_secs(5)))
            .await
            .expect("join")
            .expect("commitCredentials did not reach file-lock contention");

        // Cancel must return immediately without blocking on the 5s
        // file-lock wait.
        let start = Instant::now();
        let canceller = Arc::clone(&session);
        let cancel_task = tokio::spawn(async move { canceller.cancel().await });
        let cancel_outcome = match tokio::time::timeout(Duration::from_secs(1), cancel_task).await {
            Ok(res) => res.expect("cancel task panicked"),
            Err(_) => {
                drop(external_lock);
                let _ = tokio::time::timeout(Duration::from_secs(2), join_callback(cb)).await;
                panic!("Cancel blocked while commitCredentials waited on the cross-process lock");
            }
        };
        let (result, cancel_err) = cancel_outcome;
        assert!(result.is_none());
        let cancel_err = cancel_err.expect("cancel error");
        assert!(is_cancelled(&cancel_err), "got: {cancel_err}");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "Cancel must not block while commitCredentials waits on the cross-process lock"
        );

        // Wait for the callback handler to unwind after reqCtx
        // cancellation, then release the external lock and verify no
        // credentials were persisted.
        tokio::time::timeout(Duration::from_secs(2), join_callback(cb))
            .await
            .expect("callback handler did not unwind after Cancel")
            .expect("callback response");
        drop(external_lock);
        assert!(
            !store::logged_in().await,
            "cancelled login must not persist credentials after external lock releases"
        );
        let _ = session.close().await;
    }

    /// Go `TestStartLogin_RequiresRemovalOfUnreadableEntry`. Symlink
    /// creation requires Unix-like privileges, matching Go's Windows skip.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_requires_removal_of_unreadable_entry() {
        let creds_store = TempCreds::new().await;
        let other = tempfile::TempDir::new().expect("tempdir");
        let target = other.path().join("missing");
        std::os::unix::fs::symlink(&target, &creds_store.path).expect("symlink");

        let err = match start_login(&Context::background()).await {
            Ok(_) => panic!("unreadable entry must be rejected"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("remove it manually"), "got: {err}");

        let link = std::fs::read_link(&creds_store.path).expect("readlink");
        assert_eq!(link, target);
    }

    /// Go `TestStartLogin_CrossProcessCASPreventsResurrectionAndClobber/does not resurrect credentials after cross-process logout`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cas_does_not_resurrect_credentials_after_cross_process_logout() {
        let creds_store = TempCreds::new().await;
        creds_store
            .write(&Credentials {
                access_token: "old-A".into(),
                login_id: "login-1".into(),
                account_id: "acc_A".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
                ..Default::default()
            })
            .await;

        let mut id_claims = chatgpt_claims("acc_A", "pro");
        id_claims["email"] = json!("alice@example.com");
        let issuer = FakeIssuer::start(
            &make_jwt(&chatgpt_claims("acc_A", "pro")),
            &make_jwt(&id_claims),
        );
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        // Another process signs out while this login is pending.
        let rm_ctx = Context::background();
        let removed = store::remove_credentials_file(Some(&rm_ctx), None)
            .await
            .expect("remove credentials");
        assert!(removed, "logout must report the removed file");

        let cb = trigger_callback(&session.auth_url, None);
        let _ = join_callback(cb).await;

        let (_, wait_err) = session.wait(&Context::background()).await;
        let wait_err = wait_err.expect("wait error");
        assert!(is_credentials_changed(&wait_err), "got: {wait_err}");
        assert!(
            !store::has_credentials_file(),
            "stale login must not resurrect credentials removed by another process"
        );
        let _ = session.close().await;
    }

    /// Go `TestStartLogin_CrossProcessCASPreventsResurrectionAndClobber/rejects stale callback when credentials appeared and were removed`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cas_rejects_stale_callback_when_credentials_appeared_and_were_removed() {
        let _creds = tokio::time::timeout(Duration::from_secs(5), TempCreds::new())
            .await
            .expect("TempCreds did not acquire the crate test lock within 5s");
        let issuer = FakeIssuer::start(&make_jwt(&chatgpt_claims("acc_A", "pro")), "");
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session =
            tokio::time::timeout(Duration::from_secs(5), start_login(&Context::background()))
                .await
                .expect("start login within 5s")
                .expect("start login");

        tokio::time::timeout(
            Duration::from_secs(5),
            save_with_file_lock_for_tests(&Credentials {
                access_token: "another-login".into(),
                login_id: "another-generation".into(),
                ..Default::default()
            }),
        )
        .await
        .expect("save with file lock within 5s");
        let rm_ctx = Context::background();
        let removed = tokio::time::timeout(
            Duration::from_secs(5),
            store::remove_credentials_file(Some(&rm_ctx), None),
        )
        .await
        .expect("remove credentials within 5s")
        .expect("remove credentials");
        assert!(removed);

        let cb = trigger_callback(&session.auth_url, None);
        let _ = tokio::time::timeout(Duration::from_secs(5), join_callback(cb))
            .await
            .expect("callback within 5s");
        let (_, wait_err) =
            tokio::time::timeout(Duration::from_secs(5), session.wait(&Context::background()))
                .await
                .expect("wait within 5s");
        let wait_err = wait_err.expect("wait error");
        assert!(is_credentials_changed(&wait_err), "got: {wait_err}");
        assert!(!store::has_credentials_file());
        let _ = tokio::time::timeout(Duration::from_secs(5), session.close())
            .await
            .expect("close within 5s");
    }

    /// Go `TestStartLogin_CrossProcessCASPreventsResurrectionAndClobber/does not clobber newer login committed by another process`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cas_does_not_clobber_newer_login_committed_by_another_process() {
        let _creds = TempCreds::new().await;
        let mut id_claims = chatgpt_claims("acc_old", "plus");
        id_claims["email"] = json!("old@example.com");
        let issuer = FakeIssuer::start(
            &make_jwt(&chatgpt_claims("acc_old", "plus")),
            &make_jwt(&id_claims),
        );
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        // Another process commits a newer login while this login is pending.
        save_with_file_lock_for_tests(&Credentials {
            access_token: "newer-B".into(),
            login_id: "login-B".into(),
            account_id: "acc_B".into(),
            email: "bob@example.com".into(),
            expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
            ..Default::default()
        })
        .await;

        let cb = trigger_callback(&session.auth_url, None);
        let _ = join_callback(cb).await;

        let (_, wait_err) = session.wait(&Context::background()).await;
        let wait_err = wait_err.expect("wait error");
        assert!(is_credentials_changed(&wait_err), "got: {wait_err}");

        let stored = store::load().await.expect("load");
        assert_eq!(
            stored.access_token, "newer-B",
            "stale login must not overwrite newer credentials"
        );
        assert_eq!(stored.email, "bob@example.com");
        let _ = session.close().await;
    }

    /// Go `TestStartLogin_CrossProcessCASPreventsResurrectionAndClobber`
    /// table subtests: "new login ID" and "changed legacy credentials".
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cas_rejects_stale_callback_replacing_generation() {
        for (name, initial_id, replacement_id) in [
            ("new login ID", "login-gen-1", "login-gen-2"),
            ("changed legacy credentials", "", ""),
        ] {
            let creds_store = tokio::time::timeout(Duration::from_secs(5), TempCreds::new())
                .await
                .expect("TempCreds did not acquire the crate test lock within 5s");
            tokio::time::timeout(
                Duration::from_secs(5),
                creds_store.write(&Credentials {
                    access_token: "access-A-gen1".into(),
                    login_id: initial_id.into(),
                    account_id: "acc_A".into(),
                    email: "alice@example.com".into(),
                    expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
                    ..Default::default()
                }),
            )
            .await
            .expect("write credentials within 5s");

            let mut id_claims = chatgpt_claims("acc_A", "plus");
            id_claims["email"] = json!("alice@example.com");
            let issuer = FakeIssuer::start(
                &make_jwt(&chatgpt_claims("acc_A", "plus")),
                &make_jwt(&id_claims),
            );
            let mut stack = SeamStack::default();
            stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
            stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

            let session =
                tokio::time::timeout(Duration::from_secs(5), start_login(&Context::background()))
                    .await
                    .expect("start login within 5s")
                    .expect("start login");

            // Another sign-in to the same account completes before this callback.
            tokio::time::timeout(
                Duration::from_secs(5),
                save_with_file_lock_for_tests(&Credentials {
                    access_token: "access-A-newer-signin".into(),
                    login_id: replacement_id.into(),
                    account_id: "acc_A".into(),
                    email: "alice@example.com".into(),
                    expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
                    ..Default::default()
                }),
            )
            .await
            .expect("save with file lock within 5s");

            let cb = trigger_callback(&session.auth_url, None);
            let _ = tokio::time::timeout(Duration::from_secs(5), join_callback(cb))
                .await
                .expect("callback within 5s");

            let (_, wait_err) =
                tokio::time::timeout(Duration::from_secs(5), session.wait(&Context::background()))
                    .await
                    .expect("wait within 5s");
            let wait_err = wait_err.expect("wait error");
            assert!(is_credentials_changed(&wait_err), "{name}: got {wait_err}");

            let stored = tokio::time::timeout(Duration::from_secs(5), store::load())
                .await
                .expect("store load within 5s")
                .expect("load");
            assert_eq!(
                stored.access_token, "access-A-newer-signin",
                "{name}: stale callback must not overwrite newer same-account sign-in"
            );
            assert_eq!(stored.login_id, replacement_id, "{name}");

            let _ = tokio::time::timeout(Duration::from_secs(5), session.close())
                .await
                .expect("close within 5s");
            drop(stack);
            drop(creds_store);
        }
    }

    /// Go `TestStartLogin_CrossProcessCASPreventsResurrectionAndClobber/allows commit after routine same-account token refresh`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cas_allows_commit_after_routine_same_account_token_refresh() {
        let creds_store = TempCreds::new().await;
        creds_store
            .write(&Credentials {
                access_token: "access-A-1".into(),
                login_id: "login-gen-1".into(),
                account_id: "acc_A".into(),
                email: "alice@example.com".into(),
                expires_at: Some(Utc::now() + ChronoDuration::minutes(1)),
                ..Default::default()
            })
            .await;

        let mut id_claims = chatgpt_claims("acc_B", "pro");
        id_claims["email"] = json!("bob@example.com");
        let issuer = FakeIssuer::start(
            &make_jwt(&chatgpt_claims("acc_B", "pro")),
            &make_jwt(&id_claims),
        );
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        // Routine background refresh of Account A preserves LoginID while
        // the user signs into Account B.
        save_with_file_lock_for_tests(&Credentials {
            access_token: "access-A-refreshed".into(),
            login_id: "login-gen-1".into(),
            account_id: "acc_A".into(),
            email: "alice@example.com".into(),
            expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
            ..Default::default()
        })
        .await;

        let cb = trigger_callback(&session.auth_url, None);
        let _ = join_callback(cb).await;

        let (res, wait_err) = session.wait(&Context::background()).await;
        assert!(wait_err.is_none(), "wait error: {wait_err:?}");
        let res = res.expect("committed result");
        assert_eq!(res.email, "bob@example.com");

        let stored = store::load().await.expect("load");
        assert!(!stored.login_id.is_empty());
        assert_ne!(
            stored.login_id, "login-gen-1",
            "fresh sign-in must stamp a new LoginID"
        );
        let _ = session.close().await;
    }

    /// Go `TestStartLogin_CancelReturnsPromptlyWhileRevalidatePaused`.
    ///
    /// Adapted: Rust has no injectable `http.Client`; the stalled disk
    /// revalidation is modelled by the `on_before_revalidate` session hook
    /// (documented in `docs/port/platform-chatgpt.md`).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_cancel_returns_promptly_while_revalidate_paused() {
        let _creds = TempCreds::new().await;
        let issuer = FakeIssuer::start(&make_jwt(&chatgpt_claims("acc_new", "pro")), "");
        let mut stack = SeamStack::default();
        stack.push(seams::set_auth_base_url_for_tests(&issuer.uri()));
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");
        let addr = session.listener_addr().expect("listener addr");

        let gate = Arc::new(Gate::new());
        // Panic-safe: an unwinding test must not leave the callback thread
        // blocked in the hook while it holds STORE_MU + the store file lock.
        let _guard = HookGuard::new(Arc::clone(&gate), Arc::clone(&session));
        let hook_gate = Arc::clone(&gate);
        *session
            .on_before_revalidate
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            hook_gate.entered();
            hook_gate.wait_release_blocking();
        }));

        let cb = trigger_callback(&session.auth_url, None);
        let entered = Arc::clone(&gate);
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .expect("commitCredentials did not reach onBeforeRevalidate");

        // Cancel must return promptly without waiting for stalled disk
        // revalidation and must release the callback port immediately.
        let start = Instant::now();
        let canceller = Arc::clone(&session);
        let cancel_task = tokio::spawn(async move { canceller.cancel().await });
        let (result, cancel_err) =
            match tokio::time::timeout(Duration::from_secs(1), cancel_task).await {
                Ok(res) => res.expect("cancel task panicked"),
                Err(_) => {
                    gate.release();
                    let _ = tokio::time::timeout(Duration::from_secs(5), join_callback(cb)).await;
                    panic!("Cancel blocked while commitCredentials revalidated on disk");
                }
            };
        assert!(result.is_none());
        let cancel_err = cancel_err.expect("cancel error");
        assert!(is_cancelled(&cancel_err), "got: {cancel_err}");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "Cancel must not block while commitCredentials revalidates on disk"
        );

        // The callback port must be immediately rebindable after Cancel.
        assert_rebindable(&addr);

        // Unblocking revalidation must not save credentials after
        // cancellation.
        gate.release();
        let (status, body) = tokio::time::timeout(Duration::from_secs(5), join_callback(cb))
            .await
            .expect("callback within 5s")
            .expect("callback response");
        assert_eq!(status, 400, "body: {body}");
        assert!(body.contains("Sign-in cancelled"), "body: {body}");

        assert!(
            !tokio::time::timeout(Duration::from_secs(5), store::logged_in())
                .await
                .expect("logged_in within 5s"),
            "cancelled login must not persist credentials after stalled revalidation resumes"
        );
        let _ = tokio::time::timeout(Duration::from_secs(5), session.close())
            .await
            .expect("close within 5s");
    }

    /// Go `TestOnceCloseListener_ConcurrentCloseWaitsForUnderlyingClose`
    /// (2 subtests).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn once_close_listener_concurrent_close_waits_for_underlying_close() {
        // Subtest: "waits for underlying close to finish and releases port once".
        {
            let state = GatedState::new(None);
            // This test binds raw listeners outside the session seams; take
            // the crate test lock only around the bind so a concurrent
            // test's ephemeral bind cannot transiently take the port.
            // Release it before the gated-close waits below: the
            // choreography can take seconds while every other path budgets
            // ~5s for `crate::test_lock` (TempCreds), so holding the lock
            // across the waits starves them — the lock-order cascade hang.
            // `assert_rebindable`'s bounded retry absorbs any residual
            // port steal after release.
            let raw = {
                let _bind_lock = crate::test_lock::lock().await;
                std::net::TcpListener::bind("127.0.0.1:0").expect("bind raw")
            };
            let addr = raw.local_addr().expect("raw addr").to_string();
            let gated = GatedListener::new(
                Arc::new(super::ProductionListener::new(raw)),
                Arc::clone(&state),
            );
            let l = Arc::new(super::OnceCloseListener::new(gated));

            let (tx, rx) = std::sync::mpsc::channel();
            let l1 = Arc::clone(&l);
            std::thread::spawn(move || {
                let _ = tx.send(l1.close());
            });
            let st = Arc::clone(&state);
            tokio::task::spawn_blocking(move || st.wait_entered())
                .await
                .expect("join");

            let (tx2, rx2) = std::sync::mpsc::channel();
            let l2 = Arc::clone(&l);
            std::thread::spawn(move || {
                let _ = tx2.send(l2.close());
            });
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                rx2.try_recv().is_err(),
                "second Close returned before underlying listener Close finished"
            );
            assert!(!state.finished());
            assert_eq!(state.calls(), 1);

            state.release();
            rx.recv_timeout(Duration::from_secs(5))
                .expect("first close result")
                .expect("first close");
            rx2.recv_timeout(Duration::from_secs(5))
                .expect("second close result")
                .expect("second close");
            assert!(state.finished());
            assert_eq!(state.calls(), 1, "underlying Close ran more than once");

            l.close().expect("third close");
            assert_eq!(state.calls(), 1);
            assert_rebindable(&addr);
        }

        // Subtest: "propagates underlying close error to concurrent callers".
        {
            let want = "underlying close failed";
            let state = GatedState::new(Some(std::io::Error::other(want)));
            // Same lock scoping as the first subtest: lock only for the raw
            // bind, released before the gated-close waits.
            let raw = {
                let _bind_lock = crate::test_lock::lock().await;
                std::net::TcpListener::bind("127.0.0.1:0").expect("bind raw")
            };
            let gated = GatedListener::new(
                Arc::new(super::ProductionListener::new(raw)),
                Arc::clone(&state),
            );
            let l = Arc::new(super::OnceCloseListener::new(gated));

            let (tx, rx) = std::sync::mpsc::channel();
            let l1 = Arc::clone(&l);
            std::thread::spawn(move || {
                let _ = tx.send(l1.close());
            });
            let st = Arc::clone(&state);
            tokio::task::spawn_blocking(move || st.wait_entered())
                .await
                .expect("join");

            let (tx2, rx2) = std::sync::mpsc::channel();
            let l2 = Arc::clone(&l);
            std::thread::spawn(move || {
                let _ = tx2.send(l2.close());
            });
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                rx2.try_recv().is_err(),
                "second Close returned before underlying listener Close finished"
            );

            state.release();
            let first_err = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first close result")
                .expect_err("first close must fail");
            assert_eq!(first_err.to_string(), want);
            let second_err = rx2
                .recv_timeout(Duration::from_secs(5))
                .expect("second close result")
                .expect_err("second close must fail");
            assert_eq!(second_err.to_string(), want);
            let third_err = l.close().expect_err("third close must fail");
            assert_eq!(third_err.to_string(), want);
            assert!(state.finished());
            assert_eq!(state.calls(), 1);
        }
    }

    /// Go `TestStartLogin_SanitizesAndBoundsUntrustedCallbackError`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_sanitizes_and_bounds_untrusted_callback_error() {
        let _creds = TempCreds::new().await;
        let mut stack = SeamStack::default();
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let session = start_login(&Context::background())
            .await
            .expect("start login");

        let evil_code = format!("access_denied\x1b[31m{}", "x".repeat(200));
        let evil_desc = format!(
            "denied\x1b]52;c;ZXZpbA==\x07\r\n\u{009b}2J{}",
            "y".repeat(1000)
        );
        let error_mutate: QueryMutator = Arc::new(move |v| {
            v.remove("code");
            v.insert("error".to_string(), evil_code.clone());
            v.insert("error_description".to_string(), evil_desc.clone());
        });
        let cb = trigger_callback(&session.auth_url, Some(error_mutate));
        let (_, wait_err) = session.wait(&Context::background()).await;
        let _ = join_callback(cb).await;
        let wait_err = wait_err.expect("error");
        let msg = wait_err.to_string();

        assert!(msg.contains("access_denied"), "got: {msg}");
        assert!(msg.contains("..."), "truncation marker missing: {msg}");
        assert!(
            msg.len() < 600,
            "untrusted callback error must be bounded: {}",
            msg.len()
        );
        for r in msg.chars() {
            assert!(
                !(r < '\u{20}' || ('\u{7f}'..='\u{9f}').contains(&r)),
                "error must not contain raw terminal control character {r:?}: {msg:?}"
            );
        }
        let _ = session.close().await;
    }

    /// Go `TestStartLoginSnapshotsAfterCancelledLogoutRollsBack`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn start_login_snapshots_after_cancelled_logout_rolls_back() {
        if !os_file_lock_available() {
            return; // Go `requireOSFileLock` skip.
        }
        let creds_store = TempCreds::new().await;
        creds_store
            .write(&Credentials {
                access_token: "before".into(),
                login_id: "existing".into(),
                ..Default::default()
            })
            .await;
        store::write_logout_generation(&creds_store.path, "prior-generation")
            .await
            .expect("write prior generation");

        let mut stack = SeamStack::default();
        // Go leaves the default callback address here; Rust tests bind an
        // ephemeral port to stay parallel-safe (documented deviation).
        stack.push(seams::set_callback_addr_for_tests("127.0.0.1:0"));

        let (gen_tx, gen_rx) = std::sync::mpsc::channel::<()>();
        let logout_gate = Arc::new(Gate::new());
        // Panic-safe: unblock the logout hook if the test unwinds before the
        // explicit release — an orphaned logout would hold the file lock.
        let _gate_guard = GateGuard(Arc::clone(&logout_gate));
        let hook_gate = Arc::clone(&logout_gate);
        stack.push(seams::set_on_before_remove_credentials(Arc::new(
            move || {
                let _ = gen_tx.send(());
                hook_gate.entered();
                hook_gate.wait_release_blocking();
            },
        )));
        let (cont_tx, cont_rx) = std::sync::mpsc::channel::<()>();
        stack.push(seams::set_on_file_lock_contended(Arc::new(move || {
            let _ = cont_tx.send(());
        })));

        let logout_ctx = Context::background();
        let logout_ctx_task = logout_ctx.clone();
        let logout_task =
            tokio::spawn(async move { store::logout_context(&logout_ctx_task).await.map(|_| ()) });
        tokio::task::spawn_blocking(move || gen_rx.recv_timeout(Duration::from_secs(5)))
            .await
            .expect("join")
            .expect("logout did not write the provisional generation");

        let login_task = tokio::spawn(async {
            let ctx = Context::background();
            start_login(&ctx).await
        });
        tokio::task::spawn_blocking(move || cont_rx.recv_timeout(Duration::from_secs(5)))
            .await
            .expect("join")
            .expect("login did not wait for the pending logout");

        // Cancel the pending logout: its hook unblocks, the generation is
        // rolled back, and the file lock is released for the login.
        logout_ctx.cancel.cancel();
        logout_gate.release();
        let logout_err = tokio::time::timeout(Duration::from_secs(5), logout_task)
            .await
            .expect("logout task within 5s")
            .expect("logout task")
            .expect_err("logout must fail with cancellation");
        assert!(is_cancelled(&logout_err), "got: {logout_err}");

        let session = tokio::time::timeout(Duration::from_secs(5), login_task)
            .await
            .expect("login task within 5s")
            .expect("join")
            .expect("start login");
        assert_eq!(session.logout_generation, "prior-generation");
        assert_eq!(session.initial_fp.login_id, "existing");
        let _ = tokio::time::timeout(Duration::from_secs(5), session.close())
            .await
            .expect("close within 5s");
    }
}
