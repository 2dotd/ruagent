//! Core AG-UI HTTP server, ported from `pkg/agui/server.go`.
//!
//! This module owns request validation, thread/run exclusivity, runtime
//! lifetime, SSE delivery, terminal events, and shutdown draining. Interrupt
//! registries and the approval/elicitation hooks live in `server/*` modules.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONNECTION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{options, post};
use axum::Router;
use futures::stream;
use ruagent_core::Context;
use ruagent_runtime::runtime::event::Event as RuntimeEvent;
use ruagent_runtime::runtime::{ElicitationAction, LocalRuntime, ResumeRequest, Runtime};
use ruagent_runtime::session::store::{is_not_found, Store};
use ruagent_runtime::session::{Message, Session, SharedSession};
use ruagent_runtime::team::Team;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use super::content::Attachments;
use super::events::Event;
use super::input::{decode_run_input, RunInput};
use super::sse::SseWriter;
use super::translator::Translator;

mod context;
mod frontend_tools;
mod state;
mod usage;

#[cfg(test)]
#[allow(clippy::unnecessary_sort_by)]
mod test_helpers;

pub const PATH: &str = "/ag-ui";
pub const SESSION_ORIGIN: &str = "ag-ui";
pub const DEFAULT_MAX_REQUEST_BYTES: usize = 32 << 20;
pub const RUN_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Default)]
pub struct RunOptions {
    pub auth_token: String,
    pub cors_origin: String,
    pub tool_approval: bool,
    pub elicitation: bool,
    pub max_request_bytes: i64,
    pub shared_state: bool,
}

/// The runtime subset the core stream drives. Keeping this narrow lets the
/// server lifecycle be tested without implementing the full runtime trait.
#[allow(dead_code)]
pub(crate) trait AguiRunner: Send + Sync {
    fn run_stream(
        &self,
        ctx: &Context,
        session: SharedSession,
    ) -> mpsc::UnboundedReceiver<RuntimeEvent>;
    fn resume(&self, _ctx: &Context, _request: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
    fn on_elicitation_request(&self, _handler: Option<Arc<dyn Fn(RuntimeEvent) + Send + Sync>>) {}
    fn on_background_event(&self, _handler: Option<Arc<dyn Fn(RuntimeEvent) + Send + Sync>>) {}
    fn close(&self) -> ruagent_core::Result<()>;
}

impl AguiRunner for LocalRuntime {
    fn run_stream(
        &self,
        ctx: &Context,
        session: SharedSession,
    ) -> mpsc::UnboundedReceiver<RuntimeEvent> {
        <Self as Runtime>::run_stream(self, ctx, session)
    }

    fn resume(&self, ctx: &Context, request: ResumeRequest) {
        <Self as Runtime>::resume(self, ctx, request);
    }

    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> ruagent_core::Result<()> {
        <Self as Runtime>::resume_elicitation(self, ctx, action, content, elicitation_id)
    }

    fn on_elicitation_request(&self, handler: Option<Arc<dyn Fn(RuntimeEvent) + Send + Sync>>) {
        <Self as Runtime>::on_elicitation_request(self, handler);
    }

    fn on_background_event(&self, handler: Option<Arc<dyn Fn(RuntimeEvent) + Send + Sync>>) {
        <Self as Runtime>::on_background_event(self, handler);
    }

    fn close(&self) -> ruagent_core::Result<()> {
        <Self as Runtime>::close(self)
    }
}

#[async_trait]
pub(crate) trait RunnerFactory: Send + Sync {
    async fn create(&self) -> Result<Arc<dyn AguiRunner>, String>;
}

struct LocalRunnerFactory {
    team: Team,
    agent_name: String,
    store: Arc<dyn Store>,
}

#[async_trait]
impl RunnerFactory for LocalRunnerFactory {
    async fn create(&self) -> Result<Arc<dyn AguiRunner>, String> {
        let runtime = LocalRuntime::builder(self.team.clone())
            .with_current_agent(self.agent_name.clone())
            .with_session_store(self.store.clone())
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(runtime))
    }
}

#[derive(Default)]
struct Lifecycle {
    closing: bool,
    active: HashMap<String, CancellationToken>,
    outstanding: usize,
}

/// One AG-UI endpoint and its active run registry.
pub struct Server {
    team: Team,
    agent_name: String,
    store: Arc<dyn Store>,
    working_dir: String,
    factory: Arc<dyn RunnerFactory>,
    lifecycle: Mutex<Lifecycle>,
    drained: Notify,
    drain_timeout: Duration,
}

impl Server {
    pub fn new(
        team: Team,
        agent_name: impl Into<String>,
        store: Arc<dyn Store>,
        working_dir: impl Into<String>,
    ) -> Result<Self, String> {
        let requested = agent_name.into();
        let selected = team
            .agent_or_default(&requested)
            .map_err(|e| format!("failed to get agent: {e}"))?
            .name()
            .to_string();
        let factory = Arc::new(LocalRunnerFactory {
            team: team.clone(),
            agent_name: selected.clone(),
            store: store.clone(),
        });
        Ok(Self {
            team,
            agent_name: selected,
            store,
            working_dir: working_dir.into(),
            factory,
            lifecycle: Mutex::new(Lifecycle::default()),
            drained: Notify::new(),
            drain_timeout: RUN_DRAIN_TIMEOUT,
        })
    }

    #[cfg(test)]
    fn with_runner_factory(
        team: Team,
        agent_name: impl Into<String>,
        store: Arc<dyn Store>,
        factory: Arc<dyn RunnerFactory>,
    ) -> Self {
        Self {
            team,
            agent_name: agent_name.into(),
            store,
            working_dir: String::new(),
            factory,
            lifecycle: Mutex::new(Lifecycle::default()),
            drained: Notify::new(),
            drain_timeout: RUN_DRAIN_TIMEOUT,
        }
    }

    pub fn router(self: &Arc<Self>, run_options: RunOptions) -> Router {
        let limit = if run_options.max_request_bytes <= 0 {
            DEFAULT_MAX_REQUEST_BYTES
        } else {
            usize::try_from(run_options.max_request_bytes).unwrap_or(usize::MAX)
        };
        let state = HandlerState {
            server: Arc::clone(self),
            options: Arc::new(run_options),
        };
        Router::new()
            .route(PATH, post(handle_run).merge(options(preflight)))
            .layer(DefaultBodyLimit::max(limit))
            .with_state(state)
    }

    /// Prevents new runs, cancels active runs, and waits for runtime cleanup.
    pub async fn close(&self) {
        let tokens = {
            let mut lifecycle = self.lifecycle.lock().unwrap();
            lifecycle.closing = true;
            lifecycle.active.values().cloned().collect::<Vec<_>>()
        };
        for token in tokens {
            token.cancel();
        }
        let wait = async {
            loop {
                if self.lifecycle.lock().unwrap().outstanding == 0 {
                    return;
                }
                self.drained.notified().await;
            }
        };
        if tokio::time::timeout(self.drain_timeout, wait)
            .await
            .is_err()
        {
            tracing::warn!("Abandoning AG-UI runs still active at shutdown");
        }
    }

    fn acquire(&self, session_id: &str) -> Result<CancellationToken, AcquireError> {
        let mut lifecycle = self.lifecycle.lock().unwrap();
        if lifecycle.closing {
            return Err(AcquireError::Closing);
        }
        if lifecycle.active.contains_key(session_id) {
            return Err(AcquireError::Busy);
        }
        let cancel = CancellationToken::new();
        lifecycle
            .active
            .insert(session_id.to_string(), cancel.clone());
        lifecycle.outstanding += 1;
        Ok(cancel)
    }

    fn release(&self, session_id: &str) {
        let mut lifecycle = self.lifecycle.lock().unwrap();
        lifecycle.active.remove(session_id);
        lifecycle.outstanding = lifecycle.outstanding.saturating_sub(1);
        let drained = lifecycle.outstanding == 0;
        drop(lifecycle);
        if drained {
            self.drained.notify_waiters();
        }
    }

    async fn resolve_session(
        &self,
        session_id: &str,
        input: &RunInput,
    ) -> Result<SharedSession, ResolveError> {
        let agent = self
            .team
            .agent_or_default(&self.agent_name)
            .map_err(|e| ResolveError::Internal(e.to_string()))?;
        let loaded = self
            .store
            .get_session_by_origin(session_id, SESSION_ORIGIN)
            .await;
        let (mut session, fresh, is_new) = match loaded {
            Ok(stored) => {
                let known: HashSet<String> = stored
                    .get_all_messages()
                    .iter()
                    .filter_map(|message| {
                        let id = &message.message.message_id;
                        (!id.is_empty()).then(|| id.clone())
                    })
                    .collect();
                let mut first = 0;
                for (index, message) in input.new_messages.iter().enumerate() {
                    if known.contains(&message.id) {
                        first = index + 1;
                    }
                }
                let fresh = &input.new_messages[first..];
                if fresh.is_empty() {
                    return Err(ResolveError::BadRequest(
                        "messages: no new user message for this thread".into(),
                    ));
                }
                (stored, fresh, false)
            }
            Err(error) if is_not_found(&error) => {
                if self.store.get_session(session_id).await.is_ok() {
                    return Err(ResolveError::Conflict("threadId is not available".into()));
                }
                if input.new_messages.is_empty() {
                    return Err(ResolveError::BadRequest(
                        "messages: no new user message for this thread".into(),
                    ));
                }
                let session = Session::new()
                    .with_id(session_id)
                    .with_origin(SESSION_ORIGIN)
                    .with_non_interactive(true)
                    .with_working_dir(self.working_dir.clone())
                    .with_max_iterations(agent.max_iterations())
                    .with_max_consecutive_tool_calls(agent.max_consecutive_tool_calls())
                    .with_max_old_tool_call_tokens(agent.max_old_tool_call_tokens())
                    .with_max_tool_result_tokens(agent.max_tool_result_tokens());
                (session, input.new_messages.as_slice(), true)
            }
            Err(error) => return Err(ResolveError::Internal(error.to_string())),
        };

        let prompt = prompt_of(fresh);
        session.add_message(prompt.clone());
        if is_new {
            self.store
                .add_session(&session)
                .await
                .map_err(|e| ResolveError::Internal(e.to_string()))?;
        } else {
            self.store
                .add_message(session_id, &prompt)
                .await
                .map_err(|e| ResolveError::Internal(e.to_string()))?;
        }
        Ok(session.shared())
    }
}

fn prompt_of(messages: &[super::input::UserMessage]) -> Message {
    let mut attachments = Attachments::default();
    for message in messages {
        attachments.add(message.index, &message.parts);
    }
    let mut prompt = Message::user(attachments.texts.join("\n\n"));
    prompt.message.message_id = messages.last().expect("non-empty prompt").id.clone();
    if let Some(parts) = attachments.multi_content() {
        prompt.message.multi_content = parts;
    }
    prompt
}

/// Owns everything a live or parked run must retain. Interrupt integration
/// can move this value into its parked-run registry; calling `finish` closes
/// the runtime and releases the active-thread/lifecycle slot.
pub(crate) struct RunOwnership {
    pub(crate) runner: Arc<dyn AguiRunner>,
    pub(crate) session: SharedSession,
    pub(crate) cancel: CancellationToken,
    pub(crate) disconnect: StreamDisconnect,
    pub(crate) state: state::RunState,
    // Retained with a parked run; runtime transforms are not wired yet.
    pub(crate) _context: context::PerRunContext,
    server: Arc<Server>,
    session_id: String,
    thread_id: String,
}

impl RunOwnership {
    pub(crate) async fn finish(self) {
        self.disconnect.disarm();
        let _keep_session_alive = self.session;
        let close_runner = self.runner;
        match tokio::task::spawn_blocking(move || close_runner.close()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(thread_id = %self.thread_id, error = %error, "Failed to close AG-UI runtime")
            }
            Err(error) => {
                tracing::warn!(thread_id = %self.thread_id, error = %error, "AG-UI runtime close task failed")
            }
        }
        self.server.release(&self.session_id);
    }
}

/// Controls whether dropping the HTTP response cancels its run. A parked run
/// disarms it before sending the interrupt's terminal frame, because the
/// parked registry, not that response, owns cancellation afterward.
#[derive(Clone)]
pub(crate) struct StreamDisconnect {
    cancel: CancellationToken,
    armed: Arc<AtomicBool>,
}

impl StreamDisconnect {
    fn new(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            armed: Arc::new(AtomicBool::new(true)),
        }
    }

    pub(crate) fn disarm(&self) {
        self.armed.store(false, Ordering::Release);
    }

    fn dropped(&self) {
        if self.armed.load(Ordering::Acquire) {
            self.cancel.cancel();
        }
    }
}

#[derive(Clone)]
struct HandlerState {
    server: Arc<Server>,
    options: Arc<RunOptions>,
}

#[derive(Debug, Clone, Copy)]
enum AcquireError {
    Closing,
    Busy,
}

#[derive(Debug)]
enum ResolveError {
    BadRequest(String),
    Conflict(String),
    Internal(String),
}

async fn handle_run(
    State(state): State<HandlerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(response) = authorize(&state.options, &headers) {
        return with_cors(response, &state.options, &headers);
    }
    if !is_json(&headers) {
        return with_cors(
            error_response(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Content-Type must be application/json",
            ),
            &state.options,
            &headers,
        );
    }
    let input = match decode_run_input(&body) {
        Ok(input) => input,
        Err(error) => {
            return with_cors(
                error_response(StatusCode::BAD_REQUEST, &error),
                &state.options,
                &headers,
            )
        }
    };
    if let Err(error) = state::validate_input_size(state.options.shared_state, input.state_size) {
        return with_cors(
            error_response(StatusCode::BAD_REQUEST, &error),
            &state.options,
            &headers,
        );
    }
    let check_context = Context::background();
    if let Err(error) = frontend_tools::check_tool_names(
        &check_context,
        &state.server.team,
        &state.server.agent_name,
        &input.tools,
        state.options.shared_state,
    )
    .await
    {
        return with_cors(
            error_response(error.status, &error.message),
            &state.options,
            &headers,
        );
    }
    if !input.resume.is_empty() && !state.options.tool_approval && !state.options.elicitation {
        return with_cors(
            error_response(
                StatusCode::BAD_REQUEST,
                "resume: no interrupt is ever raised: tool approval is disabled on this server, and so is elicitation",
            ),
            &state.options,
            &headers,
        );
    }
    if !input.tools.is_empty() {
        return with_cors(
            error_response(
                StatusCode::BAD_REQUEST,
                "tools: frontend tools are not available on this server yet",
            ),
            &state.options,
            &headers,
        );
    }
    if !input.tool_results.is_empty() {
        return with_cors(
            error_response(
                StatusCode::BAD_REQUEST,
                &format!(
                    "messages: tool call {:?} is unknown on this thread",
                    input.tool_results[0].tool_call_id
                ),
            ),
            &state.options,
            &headers,
        );
    }

    let session_id = session_id_for(&input.thread_id);
    let cancel = match state.server.acquire(&session_id) {
        Ok(cancel) => cancel,
        Err(AcquireError::Closing) => {
            return with_cors(
                error_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "the server is shutting down",
                ),
                &state.options,
                &headers,
            )
        }
        Err(AcquireError::Busy) => {
            return with_cors(
                error_response(
                    StatusCode::CONFLICT,
                    "a run is already in progress for this threadId",
                ),
                &state.options,
                &headers,
            )
        }
    };

    let session = match state.server.resolve_session(&session_id, &input).await {
        Ok(session) => session,
        Err(error) => {
            state.server.release(&session_id);
            let (status, message) = match error {
                ResolveError::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
                ResolveError::Conflict(message) => (StatusCode::CONFLICT, message),
                ResolveError::Internal(message) => {
                    tracing::error!(thread_id = %input.thread_id, error = %message, "Failed to resolve AG-UI session");
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "failed to load the thread".into(),
                    )
                }
            };
            return with_cors(error_response(status, &message), &state.options, &headers);
        }
    };
    let runner = match state.server.factory.create().await {
        Ok(runner) => runner,
        Err(error) => {
            state.server.release(&session_id);
            tracing::error!(error = %error, "Failed to create AG-UI runtime");
            return with_cors(
                error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to create runtime",
                ),
                &state.options,
                &headers,
            );
        }
    };

    let mut run_context = Context::background();
    run_context.cancel = cancel.clone();
    let events = runner.run_stream(&run_context, session.clone());
    let run_state = state::RunState::new(
        state.options.shared_state,
        input.state.clone(),
        input.state_unset,
    );
    let app_context = context::PerRunContext::new(input.context.clone());
    let disconnect = StreamDisconnect::new(cancel.clone());
    let ownership = RunOwnership {
        runner,
        session,
        cancel,
        disconnect: disconnect.clone(),
        state: run_state,
        _context: app_context,
        server: Arc::clone(&state.server),
        session_id,
        thread_id: input.thread_id.clone(),
    };
    let (tx, rx) = mpsc::channel(16);
    let run_id = input.run_id.clone();
    let input_warnings = input.warnings.clone();
    let input_warnings = {
        let mut warnings = input_warnings;
        if let Some(warning) =
            state::disabled_state_warning(state.options.shared_state, &input.state)
        {
            warnings.list.push(warning.into());
        }
        warnings
    };
    tokio::spawn(async move {
        stream_run(tx, events, ownership, run_id, input_warnings).await;
    });

    let body = Body::from_stream(stream::unfold(
        SseBodyState { rx, disconnect },
        |mut state| async move { state.rx.recv().await.map(|item| (item, state)) },
    ));
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert(CONNECTION, HeaderValue::from_static("keep-alive"));
    with_cors(response, &state.options, &headers)
}

async fn stream_run(
    tx: mpsc::Sender<Result<Bytes, Infallible>>,
    mut runtime_events: mpsc::UnboundedReceiver<RuntimeEvent>,
    ownership: RunOwnership,
    run_id: String,
    warnings: super::input::InputWarnings,
) {
    let mut translator = Translator::new(&ownership.session_id, &ownership.thread_id, &run_id);
    ownership.state.attach(&mut translator);
    for warning in warnings.list {
        translator.add_input_warning(&warning);
    }
    translator.add_omitted_input_warnings(warnings.omitted);
    let initial = translator.begin();
    if !send_events(&tx, &translator, initial).await {
        ownership.cancel.cancel();
    }
    while let Some(event) = runtime_events.recv().await {
        let translated = translator.translate(event);
        if !send_events(&tx, &translator, translated).await {
            ownership.cancel.cancel();
        }
    }
    let terminal = translator.end(ownership.cancel.is_cancelled());
    let _ = send_events(&tx, &translator, terminal).await;
    ownership.disconnect.disarm();
    drop(tx);
    ownership.finish().await;
}

async fn send_events(
    tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    translator: &Translator,
    events: Vec<Event>,
) -> bool {
    for event in events {
        let mut frame = Vec::new();
        if let Err(error) = SseWriter::new().write_event(&mut frame, &event) {
            tracing::error!(event_type = event.kind(), error = %error, "Dropped an invalid AG-UI event");
            continue;
        }
        if tx.send(Ok(Bytes::from(frame))).await.is_err() {
            return false;
        }
        translator.delivered(&event);
    }
    true
}

struct SseBodyState {
    rx: mpsc::Receiver<Result<Bytes, Infallible>>,
    disconnect: StreamDisconnect,
}

impl Drop for SseBodyState {
    fn drop(&mut self) {
        self.disconnect.dropped();
    }
}

async fn preflight(State(state): State<HandlerState>, headers: HeaderMap) -> Response {
    if state.options.cors_origin.is_empty() {
        return StatusCode::NO_CONTENT.into_response();
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    if origin_allowed(&state.options.cors_origin, &headers) {
        add_cors_headers(&mut response, &headers);
    }
    response
}

fn authorize(options: &RunOptions, headers: &HeaderMap) -> Option<Response> {
    if options.auth_token.is_empty() {
        return None;
    }
    let expected = format!("Bearer {}", options.auth_token);
    if headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        == Some(expected.as_str())
    {
        None
    } else {
        Some(error_response(StatusCode::UNAUTHORIZED, "unauthorized"))
    }
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
}

fn with_cors(mut response: Response, options: &RunOptions, request: &HeaderMap) -> Response {
    if !options.cors_origin.is_empty() && origin_allowed(&options.cors_origin, request) {
        add_cors_headers(&mut response, request);
    }
    response
}

fn origin_allowed(spec: &str, headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|value| value.to_str().ok()) else {
        return false;
    };
    spec.split(',')
        .map(str::trim)
        .any(|allowed| allowed == origin)
}

fn add_cors_headers(response: &mut Response, request: &HeaderMap) {
    if let Some(origin) = request.get("origin") {
        response
            .headers_mut()
            .insert("access-control-allow-origin", origin.clone());
    }
    response.headers_mut().insert(
        "access-control-allow-methods",
        HeaderValue::from_static("POST, OPTIONS"),
    );
    response.headers_mut().insert(
        "access-control-allow-headers",
        HeaderValue::from_static("authorization, content-type, accept"),
    );
    response
        .headers_mut()
        .insert("access-control-max-age", HeaderValue::from_static("86400"));
}

fn error_response(status: StatusCode, message: &str) -> Response {
    let mut response = json!({"error": message}).to_string().into_response();
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

pub fn session_id_for(thread_id: &str) -> String {
    let digest = Sha256::digest(thread_id.as_bytes());
    format!("{SESSION_ORIGIN}-{}", hex::encode(digest))
}

#[cfg(test)]
mod tests {
    use super::test_helpers::{read_events, render, user_input};
    use super::*;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use ruagent_runtime::agent::Agent;
    use ruagent_runtime::runtime::loop_steps::TURN_END_REASON_NORMAL;
    use ruagent_runtime::session::store::InMemorySessionStore;
    use tower::ServiceExt;

    struct ScriptedRunner;

    impl AguiRunner for ScriptedRunner {
        fn run_stream(
            &self,
            _ctx: &Context,
            session: SharedSession,
        ) -> mpsc::UnboundedReceiver<RuntimeEvent> {
            let session_id = session.read().unwrap().id.clone();
            let (tx, rx) = mpsc::unbounded_channel();
            tx.send(RuntimeEvent::stream_started(&session_id, "root"))
                .unwrap();
            tx.send(RuntimeEvent::agent_choice(
                "root",
                &session_id,
                "Hello",
                "m1",
            ))
            .unwrap();
            tx.send(RuntimeEvent::agent_choice(
                "root",
                &session_id,
                ", world",
                "m1",
            ))
            .unwrap();
            tx.send(RuntimeEvent::stream_stopped(
                &session_id,
                "root",
                TURN_END_REASON_NORMAL,
                None,
            ))
            .unwrap();
            rx
        }

        fn close(&self) -> ruagent_core::Result<()> {
            Ok(())
        }
    }

    struct ScriptedFactory;

    #[async_trait]
    impl RunnerFactory for ScriptedFactory {
        async fn create(&self) -> Result<Arc<dyn AguiRunner>, String> {
            Ok(Arc::new(ScriptedRunner))
        }
    }

    fn test_server() -> Arc<Server> {
        let team = Team::new(vec![Agent::new("root", "test")]);
        Arc::new(Server::with_runner_factory(
            team,
            "root",
            Arc::new(InMemorySessionStore::new()),
            Arc::new(ScriptedFactory),
        ))
    }

    async fn post(router: Router, body: &str) -> Response {
        router
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(PATH)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    // Go TestRun_TextOnly: one request traverses handler, runtime,
    // translator and SSE framing, ending in RUN_FINISHED.
    #[tokio::test]
    async fn run_text_only_end_to_end() {
        let server = test_server();
        let response = post(
            server.router(RunOptions::default()),
            &user_input("thread-1", "run-1", &["u1:Hi"]),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_TYPE], "text/event-stream");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let events = read_events(std::io::Cursor::new(&body), None).unwrap();
        assert_eq!(
            render(&events),
            [
                "RUN_STARTED runId=run-1 threadId=thread-1",
                "TEXT_MESSAGE_START messageId=m1 role=assistant",
                "TEXT_MESSAGE_CONTENT delta=Hello messageId=m1",
                "TEXT_MESSAGE_CONTENT delta=, world messageId=m1",
                "TEXT_MESSAGE_END messageId=m1",
                "RUN_FINISHED runId=run-1 threadId=thread-1",
            ]
        );
    }

    #[tokio::test]
    async fn handler_rejects_wrong_content_type_and_bad_input() {
        let server = test_server();
        let router = server.router(RunOptions::default());
        let wrong = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(PATH)
                    .header(CONTENT_TYPE, "text/plain")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let bad = post(router, r#"{"threadId":"t"}"#).await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn session_ids_are_safe_case_sensitive_hashes() {
        let lower = session_id_for("thread");
        let upper = session_id_for("Thread");
        assert_ne!(lower, upper);
        assert!(lower.starts_with("ag-ui-"));
        assert_eq!(lower.len(), "ag-ui-".len() + 64);
        assert!(lower
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'));
    }
}
