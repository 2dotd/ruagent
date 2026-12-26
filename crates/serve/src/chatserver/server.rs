//! Port of `pkg/chatserver/server.go` (docker-agent, read-only): the
//! OpenAI-compatible HTTP surface — router, middlewares, and the chat
//! completion handlers — plus [`run`], the startup entry point.
//!
//! Go serves through echo; this port serves through axum. The observable
//! contract (status codes, error envelopes, SSE frame order, lock/commit
//! ordering) is preserved 1:1; the transport mechanics differ and every
//! difference is recorded in `docs/port/serve-chatserver.md`:
//!
//! - Go gates writes at the `http.ResponseWriter` (tests install a
//!   `terminalWriter`); axum handlers finish before the body streams, so
//!   the gate is awaited *inside* the handler — on SSE terminal frames
//!   (via [`SseStream`]'s hook) and on the final non-stream JSON bytes.
//!   [`TerminalGate`] is the test seam replacing Go's ResponseWriter
//!   injection.
//! - Go's timeout middleware wraps the request context; this port inserts
//!   a [`Context`] per request and cancels it from a spawned deadline
//!   task (aborted when the handler returns, mirroring `defer cancel()`).
//! - Go's `Run` loads the team through `serveteam.Load`; that pipeline is
//!   pending in `ruagent-teamloader`, so [`run`] performs the safety
//!   pre-check (reproducing `TestRun_RejectsAutonomousYAMLSafety`) and
//!   returns a documented pending error otherwise.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use futures::future::BoxFuture;

use ruagent_core::{Context, Error, Result};
use ruagent_runtime::session::{SafetyPolicy, SharedSession};
use ruagent_teamloader::servesafety;

use crate::chatserver::agent::{
    append_latest_user, build_session, run_agent_loop, session_usage, AgentEmit, AgentPolicy,
};
use crate::chatserver::conversation_lock::ConversationLockSet;
use crate::chatserver::conversations::ConversationStore;
use crate::chatserver::cors::{cors_middleware_config, CorsConfig};
use crate::chatserver::openapi::handle_openapi;
use crate::chatserver::runtime_pool::{RuntimePool, RuntimeRunner};
use crate::chatserver::sse::SseStream;
use crate::chatserver::types::{
    err_type_for, new_chat_id, validate_sampling_params, ChatCompletionMessage,
    ChatCompletionRequest, ChatCompletionResponse, ChatCompletionStreamDelta, ErrorResponse, Model,
    ModelsResponse, ToolCallReference,
};

/// Go `defaultMaxRequestBytes`: 32 MiB.
const DEFAULT_MAX_REQUEST_BYTES: i64 = 32 << 20;
/// Go `defaultRequestTimeout`: 5 minutes.
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Go `defaultConversationTTL`: 30 minutes.
const DEFAULT_CONVERSATION_TTL: Duration = Duration::from_secs(30 * 60);

/// Go's `terminalWriter` test double, as a trait object seam.
///
/// Go tests inject a gated `http.ResponseWriter` and observe that the run
/// finalises (commit + runtime return + lock release) *before* the terminal
/// bytes leave the handler. axum handlers complete before the body streams,
/// so the port awaits the gate inside the handler: SSE terminal frames via
/// [`SseStream`], and every non-stream response body via [`respond_json`].
///
/// `before_terminal` returns false when the "write" failed (Go's error
/// mode: the frame never reaches the recorder); panics propagate (Go's
/// panic mode: the panic unwinds through `ServeHTTP`).
pub trait TerminalGate: Send + Sync {
    fn before_terminal(&self, bytes: &[u8]) -> BoxFuture<'_, bool>;
}

/// Go `chatserver.Options`. Field semantics match the Go doc comments;
/// `RunConfig` is omitted until the team-load pipeline lands (see [`run`]).
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Pins the single agent to expose. Empty exposes every agent in the
    /// team and uses the team's default as the fallback.
    pub agent_name: String,
    /// CLI safety selection (`--safety`), as the raw flag string. Empty
    /// defers to agent/runtime YAML, then the restricted default.
    pub cli_safety: String,
    /// Allowed `Access-Control-Allow-Origin` spec: comma-separated
    /// literals, the `*` wildcard, or `~`-prefixed Go-regex patterns.
    /// Empty disables the CORS middleware entirely.
    pub cors_origin: String,
    /// Static bearer token; empty disables authentication.
    pub api_key: String,
    /// Request body cap; zero means [`DEFAULT_MAX_REQUEST_BYTES`].
    pub max_request_bytes: i64,
    /// Per-request lifetime cap; zero means [`DEFAULT_REQUEST_TIMEOUT`].
    pub request_timeout: Duration,
    /// `X-Conversation-Id` LRU size; `> 0` enables the header.
    pub conversations_max_sessions: i64,
    /// Conversation idle eviction; zero means [`DEFAULT_CONVERSATION_TTL`].
    pub conversation_ttl: Duration,
    /// Idle runtimes pooled per agent; zero disables pooling.
    pub max_idle_runtimes: i64,
}

/// Go `conversationTTL(opts)`.
pub fn conversation_ttl(opts: &Options) -> Duration {
    if opts.conversation_ttl > Duration::ZERO {
        opts.conversation_ttl
    } else {
        DEFAULT_CONVERSATION_TTL
    }
}

/// Go `chatserver.server`. Shared across requests behind an `Arc` (axum
/// State). Tests construct it field-by-field — Go does the same with a
/// struct literal — including the [`TerminalGate`] seam, which is `None`
/// in production.
pub struct Server {
    pub policy: AgentPolicy,
    pub safety: SafetyPolicy,
    pub conversations: ConversationStore,
    pub conversation_locks: ConversationLockSet,
    pub runtimes: RuntimePool,
    /// The server's absolute workspace root, captured once at startup
    /// (Go: `session.CaptureLocalWorkingDir`); every request session
    /// persists it as workspace provenance. Empty until the team-load
    /// pipeline lands.
    pub working_dir: String,
    /// Test seam: Go injects a gated `ResponseWriter` per request; this
    /// port consults an optional gate instead (see [`TerminalGate`]).
    pub terminal_gate: Option<Arc<dyn TerminalGate>>,
}

impl Server {
    /// Go `resolveSession`: decides whether to start fresh or continue an
    /// existing conversation. When `X-Conversation-Id` maps to a cached
    /// session, the run works on a deep copy and appends only the latest
    /// user message (the prior history is already in the session); the
    /// cached session stays untouched until [`commit`](RequestGuard::finish)
    /// stores the working copy back. Otherwise a brand-new session is built
    /// from the full request history.
    ///
    /// Errors when the request carries no usable user message, in which
    /// case the caller rejects rather than replaying the prior turn.
    pub(crate) fn resolve_session(
        &self,
        id: &str,
        msgs: &[ChatCompletionMessage],
    ) -> std::result::Result<SharedSession, String> {
        if !id.is_empty() {
            if let Some(existing) = self.conversations.get(id) {
                let mut working = existing.read().unwrap().clone();
                if !append_latest_user(&mut working, msgs) {
                    return Err("no user message provided".to_string());
                }
                working.safety_policy =
                    servesafety::resume_ceiling(working.safety_policy, self.safety);
                return Ok(Arc::new(RwLock::new(working)));
            }
        }
        let mut sess = build_session(msgs, &self.working_dir).ok_or("no user message provided")?;
        sess.safety_policy = self.safety;
        Ok(Arc::new(RwLock::new(sess)))
    }

    /// Go `commitConversation`: persists the working copy after a run.
    /// Skips empty conversation ids and failed runs; on success always
    /// Puts, so a conversation evicted while the request was in flight is
    /// restored. (Go also skips a nil store; the Rust `Server` owns its
    /// store by value, so that branch does not exist here.)
    pub(crate) fn commit_conversation(
        &self,
        conversation_id: &str,
        sess: &SharedSession,
        run_err: Option<&Error>,
    ) {
        if conversation_id.is_empty() || run_err.is_some() {
            return;
        }
        self.conversations.put(conversation_id, sess.clone());
    }
}

/// Per-request finalisation guard: Go's `release := sync.OnceFunc(...)`
/// plus `finish := func(runErr error) {...}` and `defer release()`.
///
/// The once-semantics are load-bearing (lifecycle tests):
/// - "old defer must not return an active runtime twice" — the explicit
///   [`release`](Self::release) consumes the once; `Drop` is a no-op after.
/// - "old defer must not release the new owner" — same reason: by the time
///   the handler's `Drop` runs (possibly after a new request acquired the
///   lock), the release has already happened exactly once.
/// - A panic before the run drains (`run_finished == false`) discards the
///   runtime instead of recycling it (Go: `TestChatCompletionRunPanicDiscardsRuntime`).
struct RequestGuard {
    server: Arc<Server>,
    conversation_id: String,
    agent_name: String,
    inner: Mutex<GuardInner>,
    run_finished: AtomicBool,
    released: AtomicBool,
}

struct GuardInner {
    rt: Option<Arc<dyn RuntimeRunner>>,
}

impl RequestGuard {
    fn new(server: Arc<Server>, conversation_id: String, agent_name: String) -> Self {
        Self {
            server,
            conversation_id,
            agent_name,
            inner: Mutex::new(GuardInner { rt: None }),
            run_finished: AtomicBool::new(false),
            released: AtomicBool::new(false),
        }
    }

    fn set_runtime(&self, rt: Arc<dyn RuntimeRunner>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.rt = Some(rt);
    }

    /// Go `release` (the `sync.OnceFunc` body): return the runtime to the
    /// pool when the run drained, then release the conversation lock.
    fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.run_finished.load(Ordering::SeqCst) {
            let rt = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .rt
                .take();
            self.server.runtimes.put(&self.agent_name, rt);
        }
        self.server
            .conversation_locks
            .release(&self.conversation_id);
    }

    /// Go `finish`: mark the run finished, commit the session (success
    /// only), then release. Response values are captured *before* this in
    /// the handlers, so a later mutation of the same cached session (the
    /// snapshot test) cannot leak into the in-flight response.
    fn finish(&self, sess: &SharedSession, run_err: Option<&Error>) {
        self.run_finished.store(true, Ordering::SeqCst);
        // Go `commitConversation`: skip empty id / failed runs; the store
        // is never nil here (axum State owns it by value). Always Put on
        // success so an in-flight eviction is healed.
        self.server
            .commit_conversation(&self.conversation_id, sess, run_err);
        self.release();
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Go `newRouter`. Layer execution order mirrors echo's middleware chain:
/// body limit → request timeout → bearer auth → CORS → routes.
pub fn new_router(server: Arc<Server>, opts: &Options) -> Router {
    let max_bytes = if opts.max_request_bytes <= 0 {
        DEFAULT_MAX_REQUEST_BYTES
    } else {
        opts.max_request_bytes
    };
    let timeout = if opts.request_timeout.is_zero() {
        DEFAULT_REQUEST_TIMEOUT
    } else {
        opts.request_timeout
    };

    let mut app = Router::new()
        .route("/openapi.json", get(handle_openapi))
        .route("/v1/models", get(handle_models))
        .route("/v1/chat/completions", post(handle_chat_completions))
        .with_state(server);

    // Registered innermost-first so the execution order matches Go:
    // CORS (outermost of these) → bearer → timeout → body limit.
    if !opts.cors_origin.is_empty() {
        match cors_middleware_config(&opts.cors_origin) {
            Ok(cfg) => {
                app = app.layer(middleware::from_fn_with_state(
                    Arc::new(cfg),
                    cors_middleware,
                ));
            }
            Err(e) => {
                // Go: bad config is reported via the request log; the
                // middleware is simply not registered (safest default).
                tracing::error!(error = %e, "Invalid --cors-origin, CORS disabled");
            }
        }
    }
    if !opts.api_key.is_empty() {
        app = app.layer(middleware::from_fn_with_state(
            opts.api_key.clone(),
            bearer_auth,
        ));
    }
    app.layer(middleware::from_fn_with_state(timeout, request_timeout))
        .layer(DefaultBodyLimit::max(
            usize::try_from(max_bytes).unwrap_or(usize::MAX),
        ))
}

/// Go `requestTimeoutMiddleware`: caps each request's lifetime. The
/// per-request [`Context`] is inserted as a request extension; a spawned
/// deadline task cancels it after `timeout`, and is aborted when the
/// handler returns (Go: `defer cancel()`).
pub(crate) async fn request_timeout(
    State(timeout): State<Duration>,
    mut req: Request,
    next: Next,
) -> Response {
    let ctx = Context::background();
    let token = ctx.cancel.clone();
    let handle = tokio::spawn(async move {
        tokio::time::sleep(timeout).await;
        token.cancel();
    });
    req.extensions_mut().insert(ctx);
    let res = next.run(req).await;
    handle.abort();
    res
}

/// Go `bearerAuthMiddleware`: static `Authorization: Bearer <token>` with
/// a constant-time comparison. OPTIONS (CORS preflight) and the
/// `/openapi.json` schema route are exempt.
///
/// Deviation: the 401 envelope bypasses the [`TerminalGate`] (middleware
/// responses are not gated in Go's lifecycle tests, which never combine a
/// gated writer with `APIKey`).
async fn bearer_auth(State(expected): State<String>, req: Request, next: Next) -> Response {
    if req.method() == axum::http::Method::OPTIONS || req.uri().path() == "/openapi.json" {
        return next.run(req).await;
    }
    let ok = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|got| constant_time_eq(got.as_bytes(), expected.as_bytes()));
    if !ok {
        return json_response(
            StatusCode::UNAUTHORIZED,
            &ErrorResponse::new("missing or invalid bearer token", err_type_for(401)),
        );
    }
    next.run(req).await
}

/// `crypto/subtle.ConstantTimeCompare` semantics: length mismatch is an
/// immediate miss (Go returns 0 the same way), otherwise constant-time
/// XOR accumulation.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// CORS middleware for the configured origin spec (echo's
/// `middleware.CORSWithConfig` semantics). Only registered when
/// [`cors_middleware_config`] parses — which awaits `ruagent_support::httpsec`.
///
/// - Preflight (OPTIONS + `Access-Control-Request-Method`): 204 No Content;
///   CORS headers only when the Origin matched (unmatched/absent Origin →
///   bare 204).
/// - Normal request with a matched Origin: `Access-Control-Allow-Origin`
///   (+ `Vary: Origin` unless the literal `*` wildcard) and pass-through.
async fn cors_middleware(
    State(cfg): State<Arc<CorsConfig>>,
    req: Request,
    next: Next,
) -> Response {
    let origin = req
        .headers()
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let preflight = req.method() == axum::http::Method::OPTIONS
        && req.headers().contains_key("access-control-request-method");
    let allowed = origin.as_deref().is_some_and(|o| origin_allowed(&cfg, o));

    if preflight {
        let mut res = Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(axum::body::Body::empty())
            .expect("static response");
        if allowed {
            if let Some(o) = origin.as_deref() {
                set_cors_headers(&mut res, &cfg, o);
            }
        }
        return res;
    }
    let mut res = next.run(req).await;
    if let (true, Some(o)) = (allowed, origin.as_deref()) {
        set_cors_headers(&mut res, &cfg, o);
    }
    res
}

fn origin_allowed(cfg: &CorsConfig, origin: &str) -> bool {
    // Go: echo ignores `AllowOrigins` once `AllowOriginFunc` is set (i.e.
    // when patterns exist), so with patterns configured only patterns
    // match — `cors::effective_match` mirrors that exactly.
    crate::chatserver::cors::effective_match(cfg, origin)
}

fn set_cors_headers(res: &mut Response, cfg: &CorsConfig, origin: &str) {
    use axum::http::header::{
        ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
        ACCESS_CONTROL_MAX_AGE, VARY,
    };
    let h = res.headers_mut();
    let wildcard = cfg.matcher.literals().iter().any(|l| l == "*");
    if wildcard {
        h.insert(
            ACCESS_CONTROL_ALLOW_ORIGIN,
            axum::http::HeaderValue::from_static("*"),
        );
    } else if let Ok(v) = axum::http::HeaderValue::from_str(origin) {
        h.insert(ACCESS_CONTROL_ALLOW_ORIGIN, v);
        h.append(VARY, axum::http::HeaderValue::from_static("Origin"));
    }
    if let Ok(v) = axum::http::HeaderValue::from_str(&cfg.allow_methods.join(", ")) {
        h.insert(ACCESS_CONTROL_ALLOW_METHODS, v);
    }
    if let Ok(v) = axum::http::HeaderValue::from_str(&cfg.allow_headers.join(", ")) {
        h.insert(ACCESS_CONTROL_ALLOW_HEADERS, v);
    }
    h.insert(
        ACCESS_CONTROL_MAX_AGE,
        axum::http::HeaderValue::from_str(&cfg.max_age.to_string()).expect("numeric header value"),
    );
}

/// Go `handleModels`: one entry per exposed agent.
async fn handle_models(State(server): State<Arc<Server>>) -> Response {
    let data: Vec<Model> = server
        .policy
        .exposed
        .iter()
        .map(|name| Model::new(name.clone()))
        .collect();
    respond_json(
        &server,
        StatusCode::OK,
        &ModelsResponse {
            object: "list",
            data,
        },
    )
    .await
}

/// Go `handleChatCompletions`. The full ordering is load-bearing (see the
/// lifecycle tests): decode → empty-messages → sampling validation →
/// conversation lock (409) → resolveSession (400) → pool Get (500) → run →
/// finish (commit + release) → terminal response.
async fn handle_chat_completions(
    State(server): State<Arc<Server>>,
    Extension(ctx): Extension<Context>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Go: json.NewDecoder(...).Decode — the port decodes the buffered body
    // strictly (trailing garbage 400s here where Go ignores it; no Go test
    // covers the difference, ledger deviation 7).
    let req: ChatCompletionRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return respond_json(
                &server,
                StatusCode::BAD_REQUEST,
                &ErrorResponse::new(e.to_string(), err_type_for(400)),
            )
            .await
        }
    };
    if req.messages.is_empty() {
        return respond_json(
            &server,
            StatusCode::BAD_REQUEST,
            &ErrorResponse::new("at least one message is required", err_type_for(400)),
        )
        .await;
    }
    if let Err(e) = validate_sampling_params(&req) {
        return respond_json(
            &server,
            StatusCode::BAD_REQUEST,
            &ErrorResponse::new(e, err_type_for(400)),
        )
        .await;
    }

    let conversation_id = headers
        .get("x-conversation-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !server.conversation_locks.try_acquire(&conversation_id) {
        return respond_json(
            &server,
            StatusCode::CONFLICT,
            &ErrorResponse::new(
                "another request is already in flight for this conversation id",
                err_type_for(409),
            ),
        )
        .await;
    }

    let agent_name = server.policy.pick(&req.model).to_string();
    let guard = RequestGuard::new(
        Arc::clone(&server),
        conversation_id.clone(),
        agent_name.clone(),
    );

    let sess = match server.resolve_session(&conversation_id, &req.messages) {
        Ok(s) => s,
        Err(e) => {
            guard.release();
            return respond_json(
                &server,
                StatusCode::BAD_REQUEST,
                &ErrorResponse::new(e, err_type_for(400)),
            )
            .await;
        }
    };

    let rt = match server.runtimes.get(&agent_name) {
        Ok(rt) => rt,
        Err(e) => {
            guard.release();
            return respond_json(
                &server,
                StatusCode::INTERNAL_SERVER_ERROR,
                &ErrorResponse::new(format!("failed to acquire runtime: {e}"), err_type_for(500)),
            )
            .await;
        }
    };
    guard.set_runtime(Arc::clone(&rt));

    // Echo back the requested model verbatim when set, so clients matching
    // on the model field stay happy. Otherwise expose the actual agent.
    let model = if req.model.is_empty() {
        agent_name
    } else {
        req.model
    };

    if req.stream {
        stream_chat_completion(
            &server,
            &ctx,
            &guard,
            sess,
            model,
            req.stream_options.include_usage,
            &rt,
        )
        .await
    } else {
        chat_completion(&server, &ctx, &guard, sess, model, rt).await
    }
}

/// Go `chatCompletion`: run to completion, reply with one non-streaming
/// ChatCompletion. Response fields are captured *before* [`RequestGuard::finish`]
/// commits the run and releases its runtime and conversation; transport
/// errors do not roll back a successful run.
async fn chat_completion(
    server: &Arc<Server>,
    ctx: &Context,
    guard: &RequestGuard,
    sess: SharedSession,
    model: String,
    rt: Arc<dyn RuntimeRunner>,
) -> Response {
    let tool_calls: Arc<Mutex<Vec<ToolCallReference>>> = Arc::new(Mutex::new(Vec::new()));
    let emit = AgentEmit {
        on_content: None,
        on_tool_call: Some(Box::new({
            // Go's closure appends to the captured slice by reference; the
            // port shares the vec through a mutex so the handler can read
            // it after the run loop consumes `emit`.
            let tool_calls = Arc::clone(&tool_calls);
            move |tc: ToolCallReference| {
                tool_calls
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(tc)
            }
        })),
    };
    match run_agent_loop(ctx, rt.as_ref(), &sess, emit).await {
        Err(e) => {
            let message = format!("agent execution failed: {e}");
            guard.finish(&sess, Some(&e));
            respond_json(
                server,
                StatusCode::INTERNAL_SERVER_ERROR,
                &ErrorResponse::new(message, err_type_for(500)),
            )
            .await
        }
        Ok(()) => {
            // Owned snapshot: captured before finish, so a concurrent run
            // mutating the same cached session cannot change this response.
            let content = sess.read().unwrap().get_last_assistant_message_content();
            let usage = session_usage(&sess);
            let tool_calls = std::mem::take(
                &mut *tool_calls
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()),
            );
            let response = ChatCompletionResponse {
                id: new_chat_id(),
                object: "chat.completion",
                created: chrono::Utc::now().timestamp(),
                model,
                choices: vec![crate::chatserver::types::ChatCompletionChoice {
                    index: 0,
                    message: ChatCompletionMessage {
                        role: "assistant".to_string(),
                        content,
                        tool_calls,
                        ..Default::default()
                    },
                    finish_reason: "stop".to_string(),
                }],
                usage: Some(usage),
            };
            guard.finish(&sess, None);
            respond_json(server, StatusCode::OK, &response).await
        }
    }
}

/// Go `streamChatCompletion`: stream the run as OpenAI
/// `chat.completion.chunk` SSE events. `finish` commits the run and releases
/// ownership *before* any terminal event.
///
/// Frame order (verbatim from Go): initial role delta → run-loop content /
/// tool-call deltas → [error envelope on failure] → final chunk carrying
/// `finish_reason` → [usage chunk] → `data: [DONE]`.
async fn stream_chat_completion(
    server: &Arc<Server>,
    ctx: &Context,
    guard: &RequestGuard,
    sess: SharedSession,
    model: String,
    include_usage: bool,
    rt: &Arc<dyn RuntimeRunner>,
) -> Response {
    let (stream, rx) = SseStream::new(new_chat_id(), model, server.terminal_gate.clone());

    // Initial "role: assistant" delta so clients can start rendering.
    stream
        .send(
            ChatCompletionStreamDelta {
                role: "assistant".to_string(),
                ..Default::default()
            },
            "",
        )
        .await;

    let emit = AgentEmit {
        on_content: Some(Box::new({
            let s = stream.clone();
            move |content: String| s.send_content(content)
        })),
        on_tool_call: Some(Box::new({
            let s = stream.clone();
            move |tc: ToolCallReference| s.send_tool_call(tc)
        })),
    };
    let run_err = run_agent_loop(ctx, rt.as_ref(), &sess, emit).await.err();
    let usage = if include_usage {
        Some(session_usage(&sess))
    } else {
        None
    };
    guard.finish(&sess, run_err.as_ref());

    if let Some(e) = &run_err {
        stream.send_error(&e.to_string()).await;
    }
    let finish_reason = if run_err.is_some() { "error" } else { "stop" };
    stream
        .send(ChatCompletionStreamDelta::default(), finish_reason)
        .await;
    if include_usage {
        stream.send_usage(usage.as_ref()).await;
    }
    stream.done().await;

    // Bridge the frame channel onto the response body. The gate (if any)
    // was already awaited inside the handler on terminal frames; frames
    // buffered here flow to the client after the handler returns.
    let body = axum::body::Body::from_stream(futures::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|frame| (Ok::<Bytes, std::io::Error>(Bytes::from(frame)), rx))
    }));
    Response::builder()
        .status(StatusCode::OK)
        .header(axum::http::header::CONTENT_TYPE, "text/event-stream")
        .header(axum::http::header::CACHE_CONTROL, "no-cache")
        .header(axum::http::header::CONNECTION, "keep-alive")
        .body(body)
        .expect("static response")
}

/// Go `writeError` + `c.JSON`: the OpenAI error envelope. Every non-stream
/// body is terminal for the gate (Go: `terminal := !w.stream || ...`).
async fn respond_json(
    server: &Server,
    status: StatusCode,
    value: &impl serde::Serialize,
) -> Response {
    let Ok(data) = serde_json::to_vec(value) else {
        return Response::builder()
            .status(status)
            .body(axum::body::Body::empty())
            .expect("static response");
    };
    if let Some(gate) = &server.terminal_gate {
        if !gate.before_terminal(&data).await {
            // Go: the Write failed; the body never reaches the recorder.
            return Response::builder()
                .status(status)
                .body(axum::body::Body::empty())
                .expect("static response");
        }
    }
    json_response(status, value)
}

/// Ungated JSON response (middleware errors: body limit, bearer 401).
fn json_response(status: StatusCode, value: &impl serde::Serialize) -> Response {
    let Ok(data) = serde_json::to_vec(value) else {
        return Response::builder()
            .status(status)
            .body(axum::body::Body::empty())
            .expect("static response");
    };
    Response::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(data))
        .expect("static response")
}

/// Go `Run`: load the team once, build the router, serve until `ctx`
/// cancels.
///
/// PENDING (ledger seam 3): the full `serveteam.Load` pipeline is not ported
/// yet. This port performs the startup safety pre-check — reading the agent
/// YAML, extracting the agent/runtime `safety` values and running
/// `servesafety::resolve` — which reproduces
/// `TestRun_RejectsAutonomousYAMLSafety` ("--safety autonomous"), then
/// returns a documented pending error before any listener is bound.
pub async fn run(agent_filename: &str, opts: &Options) -> Result<()> {
    let text = std::fs::read_to_string(agent_filename)
        .map_err(|e| Error::Other(anyhow::anyhow!("read agent config: {e}")))?;
    let pinned = if opts.agent_name.is_empty() {
        None
    } else {
        Some(opts.agent_name.as_str())
    };
    let (agent_safety, runtime_safety) = probe_safety(&text, pinned);
    let _resolved = servesafety::resolve(&opts.cli_safety, &agent_safety, &runtime_safety)
        .map_err(|e| Error::Other(anyhow::anyhow!("{e}")))?;

    Err(Error::Other(anyhow::anyhow!(
        "chatserver::run: team load and HTTP serve are pending \
         (safety pre-check passed); see docs/port/serve-chatserver.md"
    )))
}

/// Minimal YAML probe for the startup safety pre-check: extracts
/// `agents.<name>.safety` and `runtime.safety` values without a YAML
/// dependency (serve has no `serde_yaml`). Block-style YAML only — enough
/// for the pre-check; the real load path (teamloader) will parse properly.
///
/// Agent selection: the pinned name, else the first `agents:` entry in file
/// order. Go's teamloader resolves the *default* agent (alphabetical order
/// over a map); deviation recorded in the ledger.
fn probe_safety(text: &str, pinned: Option<&str>) -> (String, String) {
    let mut agent_safety = String::new();
    let mut runtime_safety = String::new();
    let mut top = String::new();
    let mut current_agent = String::new();
    let mut first_agent: Option<String> = None;

    for raw in text.lines() {
        let Some((indent, content)) = split_indent(strip_comment(raw)) else {
            continue;
        };
        let Some((key, value)) = content.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = unquote(value.trim());
        if indent == 0 {
            top = key.to_string();
            current_agent.clear();
            continue;
        }
        match top.as_str() {
            "agents" if indent <= 2 => {
                current_agent = key.to_string();
                if first_agent.is_none() {
                    first_agent = Some(key.to_string());
                }
            }
            "agents" => {
                let wanted = pinned.or(first_agent.as_deref());
                if key == "safety" && wanted == Some(current_agent.as_str()) {
                    agent_safety = value.to_string();
                }
            }
            "runtime" if key == "safety" => {
                runtime_safety = value.to_string();
            }
            _ => {}
        }
    }
    (agent_safety, runtime_safety)
}

/// Split a line into (indent width, trimmed content); None for blank lines.
fn split_indent(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    Some((line.len() - trimmed.len(), trimmed))
}

/// Strip a trailing `#` comment (naive: ignores `#` inside quotes, which
/// safety values never contain).
fn strip_comment(line: &str) -> &str {
    match line.find(" #") {
        Some(i) => &line[..i],
        None => line,
    }
}

/// Remove matching surrounding quotes from a YAML scalar.
fn unquote(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &s[1..s.len() - 1];
        }
    }
    s
}
