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

use super::approval::{new_approval, PauseGate};
use super::content::Attachments;
use super::events::Event;
use super::input::{decode_run_input, RunInput};
use super::sse::SseWriter;
use super::translator::{PausedCalls, Translator};

mod approval;
mod context;
mod elicitation;
mod frontend_tools;
mod state;
mod usage;

use approval::{check_resume, Approvals, ParkedRunControl};
use elicitation::{
    answer_elicitations, end_elicitations, on_closed, on_elicitation, ElicitationRun,
};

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
    approvals: Arc<Approvals<LiveRun>>,
    lifecycle: Mutex<Lifecycle>,
    drained: Notify,
    drain_timeout: Duration,
    janitor_cancel: CancellationToken,
    janitor_started: AtomicBool,
    session_policy: Option<SessionPolicy>,
}

/// Go `server.safety` + `approvals.enabled`: the serve-wide safety policy
/// new sessions start with (stored sessions are capped by it, Go
/// `servesafety.ResumeCeiling`) and whether tool calls pause for approval.
/// `None` (the default) leaves sessions as the store and runtime build them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionPolicy {
    pub safety: ruagent_runtime::session::SafetyPolicy,
    pub tool_approval: bool,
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
            approvals: Arc::new(Approvals::new(true)),
            lifecycle: Mutex::new(Lifecycle::default()),
            drained: Notify::new(),
            drain_timeout: RUN_DRAIN_TIMEOUT,
            janitor_cancel: CancellationToken::new(),
            janitor_started: AtomicBool::new(false),
            session_policy: None,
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
            approvals: Arc::new(Approvals::new(true)),
            lifecycle: Mutex::new(Lifecycle::default()),
            drained: Notify::new(),
            drain_timeout: RUN_DRAIN_TIMEOUT,
            janitor_cancel: CancellationToken::new(),
            janitor_started: AtomicBool::new(false),
            session_policy: None,
        }
    }

    /// Go `Run`'s `srv.safety` / `newApprovals(options.ToolApproval)`.
    pub fn with_session_policy(mut self, policy: SessionPolicy) -> Self {
        self.session_policy = Some(policy);
        self
    }

    /// Go `server.serve`: serves until `ctx` is cancelled, then closes
    /// (cancels active runs and gives them the drain timeout).
    pub async fn serve(
        self: &Arc<Self>,
        ctx: &Context,
        listener: tokio::net::TcpListener,
        run_options: RunOptions,
    ) -> std::io::Result<()> {
        let router = self.router(run_options);
        let cancel = ctx.cancel.clone();
        let result = axum::serve(listener, router)
            .with_graceful_shutdown(async move { cancel.cancelled().await })
            .await;
        self.close().await;
        result
    }

    pub fn router(self: &Arc<Self>, run_options: RunOptions) -> Router {
        if tokio::runtime::Handle::try_current().is_ok()
            && !self.janitor_started.swap(true, Ordering::AcqRel)
        {
            let approvals = Arc::clone(&self.approvals);
            let cancel = self.janitor_cancel.clone();
            tokio::spawn(async move { approvals.janitor(cancel).await });
        }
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
        self.janitor_cancel.cancel();
        self.approvals.shutdown().await;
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

        if let Some(policy) = self.session_policy {
            let safety = if is_new {
                policy.safety
            } else {
                ruagent_teamloader::servesafety::resume_ceiling(
                    session.safety_policy,
                    policy.safety,
                )
            };
            session.set_safety_policy(safety);
            session.tool_approval = policy.tool_approval;
        }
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

/// The run object shared by a streaming request and the parked-run registry.
/// Its receiver moves between requests without moving the runtime ownership.
pub(crate) struct LiveRun {
    ownership: Mutex<Option<RunOwnership>>,
    events: Mutex<Option<mpsc::UnboundedReceiver<RuntimeEvent>>>,
    context: Context,
    session_id: String,
    thread_id: String,
    elicitations: Arc<super::elicitation::Elicitations>,
    gate: Arc<PauseGate>,
}

impl LiveRun {
    fn new(ownership: RunOwnership, context: Context) -> Arc<Self> {
        Arc::new(Self {
            session_id: ownership.session_id.clone(),
            thread_id: ownership.thread_id.clone(),
            gate: Arc::new(PauseGate::new(ownership.session_id.clone())),
            ownership: Mutex::new(Some(ownership)),
            events: Mutex::new(None),
            context,
            elicitations: Arc::new(super::elicitation::Elicitations::new()),
        })
    }

    fn runner(&self) -> Arc<dyn AguiRunner> {
        self.ownership
            .lock()
            .unwrap()
            .as_ref()
            .expect("live run still owns its runtime")
            .runner
            .clone()
    }

    fn cancel(&self) {
        if let Some(ownership) = self.ownership.lock().unwrap().as_ref() {
            ownership.cancel.cancel();
        }
    }

    fn disconnect(&self) -> StreamDisconnect {
        let cancel = self
            .ownership
            .lock()
            .unwrap()
            .as_ref()
            .expect("live run still owns its runtime")
            .cancel
            .clone();
        StreamDisconnect::new(cancel)
    }

    fn attach_state(&self, translator: &mut Translator) {
        self.ownership
            .lock()
            .unwrap()
            .as_ref()
            .expect("live run still owns its state")
            .state
            .attach(translator);
    }

    fn approvals(&self) -> Arc<Approvals<LiveRun>> {
        Arc::clone(
            &self
                .ownership
                .lock()
                .unwrap()
                .as_ref()
                .expect("live run still belongs to its server")
                .server
                .approvals,
        )
    }

    fn set_events(&self, events: mpsc::UnboundedReceiver<RuntimeEvent>) {
        *self.events.lock().unwrap() = Some(events);
    }

    fn take_events(&self) -> mpsc::UnboundedReceiver<RuntimeEvent> {
        self.events
            .lock()
            .unwrap()
            .take()
            .expect("live run event stream has one owner")
    }

    fn put_events(&self, events: mpsc::UnboundedReceiver<RuntimeEvent>) {
        *self.events.lock().unwrap() = Some(events);
    }

    async fn finish(&self) {
        let ownership = self.ownership.lock().unwrap().take();
        if let Some(ownership) = ownership {
            ownership.finish().await;
        }
    }
}

impl ElicitationRun for LiveRun {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn resume_elicitation(
        &self,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: &str,
    ) -> anyhow::Result<()> {
        self.runner()
            .resume_elicitation(
                &self.context.without_cancel(),
                action,
                content,
                Some(elicitation_id),
            )
            .map_err(anyhow::Error::from)
    }
}

#[async_trait]
impl ParkedRunControl for LiveRun {
    async fn cancel_and_drain(
        &self,
        pending_calls: Arc<Mutex<PausedCalls>>,
        elicitations: Arc<super::elicitation::Elicitations>,
    ) {
        self.cancel();
        let mut events = self.take_events();
        while let Some(event) = events.recv().await {
            on_closed(&elicitations, &event);
            pending_calls.lock().unwrap().record(&event);
        }
        end_elicitations(self, &elicitations);
        self.finish().await;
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

    if !input.resume.is_empty() {
        let response = resume_run(&state, &input).await;
        return with_cors(response, &state.options, &headers);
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
    let run_state = state::RunState::new(
        state.options.shared_state,
        input.state.clone(),
        input.state_unset,
    );
    let app_context = context::PerRunContext::new(input.context.clone());
    let disconnect = StreamDisconnect::new(cancel.clone());
    let ownership = RunOwnership {
        runner,
        session: session.clone(),
        cancel,
        disconnect: disconnect.clone(),
        state: run_state,
        _context: app_context,
        server: Arc::clone(&state.server),
        session_id,
        thread_id: input.thread_id.clone(),
    };
    let live_run = LiveRun::new(ownership, run_context.clone());
    let elicitation_run = Arc::clone(&live_run);
    let queue = Arc::clone(&live_run.elicitations);
    let elicitation_enabled = state.options.elicitation;
    live_run
        .runner()
        .on_elicitation_request(Some(Arc::new(move |event| {
            on_elicitation(
                elicitation_run.as_ref(),
                &queue,
                elicitation_enabled,
                &event,
            );
        })));
    let closed_queue = Arc::clone(&live_run.elicitations);
    live_run
        .runner()
        .on_background_event(Some(Arc::new(move |event| {
            on_closed(&closed_queue, &event);
        })));
    let events = live_run.runner().run_stream(&run_context, session);
    live_run.set_events(events);

    let mut input_warnings = input.warnings.clone();
    if let Some(warning) = state::disabled_state_warning(state.options.shared_state, &input.state) {
        input_warnings.list.push(warning.into());
    }
    let response = stream_response(
        live_run,
        input.run_id.clone(),
        input_warnings,
        state.options.tool_approval,
        state.options.elicitation,
        None,
        Some(disconnect),
    );
    with_cors(response, &state.options, &headers)
}

async fn resume_run(state: &HandlerState, input: &RunInput) -> Response {
    let Some(parked) = state.server.approvals.pending(&input.thread_id) else {
        return error_response(
            StatusCode::CONFLICT,
            "resume: no interrupt is pending on this threadId",
        );
    };
    let now = chrono::Utc::now();
    if state.server.approvals.expire_due(&parked, now) {
        parked.cancel_and_drain().await;
        return error_response(
            StatusCode::BAD_REQUEST,
            &format!(
                "resume: interrupt {} expired: its run was canceled; cancel it to continue the thread",
                parked.interrupt_ids().first().cloned().unwrap_or_default()
            ),
        );
    }
    if let Err(error) = check_resume(&parked, &input.resume) {
        let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_REQUEST);
        return error_response(status, &error.message);
    }
    let (taken, expired) = state.server.approvals.take(&parked, chrono::Utc::now());
    if !taken {
        if expired {
            parked.cancel_and_drain().await;
            return error_response(StatusCode::BAD_REQUEST, "resume: interrupt expired");
        }
        return error_response(
            StatusCode::CONFLICT,
            "resume: no interrupt is pending on this threadId",
        );
    }

    let answered = answer_elicitations(&parked, &input.resume);
    if !answered.lost.is_empty() && !answered.delivered {
        if !state.server.approvals.park(Arc::clone(&parked)) {
            parked.cancel_and_drain().await;
        }
        return error_response(
            StatusCode::BAD_REQUEST,
            &super::approval::not_answerable(&answered.lost[0]).message,
        );
    }
    if let Some(approval) = &parked.approval {
        parked.live_run.runner().resume(
            &parked.live_run.context,
            approval.resume_request(&input.resume),
        );
    }
    let resumed_call = parked
        .approval
        .as_ref()
        .map(|approval| approval.tool_call_id.clone())
        .unwrap_or_default();
    let paused_calls = parked.pending_calls.lock().unwrap().clone();
    parked.live_run.gate.resume();
    stream_response(
        Arc::clone(&parked.live_run),
        input.run_id.clone(),
        input.warnings.clone(),
        state.options.tool_approval,
        state.options.elicitation,
        Some((paused_calls, resumed_call)),
        None,
    )
}

fn stream_response(
    live_run: Arc<LiveRun>,
    run_id: String,
    warnings: super::input::InputWarnings,
    tool_approval: bool,
    elicitation_enabled: bool,
    resume: Option<(PausedCalls, String)>,
    disconnect: Option<StreamDisconnect>,
) -> Response {
    let disconnect = disconnect.unwrap_or_else(|| live_run.disconnect());
    let stream_disconnect = disconnect.clone();
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        stream_run(
            tx,
            live_run,
            run_id,
            warnings,
            tool_approval,
            elicitation_enabled,
            resume,
            stream_disconnect,
        )
        .await;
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
    response
}

#[allow(clippy::too_many_arguments)]
async fn stream_run(
    tx: mpsc::Sender<Result<Bytes, Infallible>>,
    live_run: Arc<LiveRun>,
    run_id: String,
    warnings: super::input::InputWarnings,
    tool_approval: bool,
    elicitation_enabled: bool,
    resume: Option<(PausedCalls, String)>,
    disconnect: StreamDisconnect,
) {
    live_run.gate.resume();
    let mut runtime_events = live_run.take_events();
    let mut translator = match resume {
        Some((paused, resumed)) => Translator::new_resume(
            &live_run.session_id,
            &live_run.thread_id,
            &run_id,
            paused,
            &resumed,
        ),
        None => Translator::new(&live_run.session_id, &live_run.thread_id, &run_id),
    };
    live_run.attach_state(&mut translator);
    for warning in warnings.list {
        translator.add_input_warning(&warning);
    }
    translator.add_omitted_input_warnings(warnings.omitted);
    let initial = translator.begin();
    if !send_events(&tx, &translator, initial).await {
        live_run.cancel();
    }

    let mut confirmation = None;
    let mut asked = Vec::new();
    loop {
        tokio::select! {
            event = runtime_events.recv() => {
                let Some(event) = event else {
                    break;
                };
                if matches!(event, RuntimeEvent::ElicitationRequest { .. }) {
                    continue;
                }
                on_closed(&live_run.elicitations, &event);
                if let RuntimeEvent::ToolCallConfirmation { ctx, tool_call, .. } = &event {
                    confirmation = Some((ctx.agent_name.clone(), tool_call.clone()));
                }
                let translated = translator.translate(event);
                if !send_events(&tx, &translator, translated).await {
                    live_run.cancel();
                }
            }
            _ = live_run.elicitations.wait_ready() => {}
        }

        asked.extend(live_run.elicitations.take());
        asked = live_run.elicitations.live(asked);
        if confirmation.is_none() && asked.is_empty() {
            continue;
        }
        live_run.gate.pause();
        asked.extend(live_run.elicitations.take());
        asked = live_run.elicitations.live(asked);

        if confirmation.is_some() && !tool_approval {
            live_run.runner().resume(
                &live_run.context,
                ResumeRequest::reject("tool approval is unavailable in non-interactive mode"),
            );
            for pending in asked.drain(..) {
                elicitation::decline_elicitation(live_run.as_ref(), &pending.request);
            }
            confirmation = None;
            live_run.gate.resume();
            continue;
        }
        if !elicitation_enabled {
            for pending in asked.drain(..) {
                elicitation::decline_elicitation(live_run.as_ref(), &pending.request);
            }
        }

        let approval = confirmation.take().map(|(agent, call)| {
            let wire_id = translator.wire_id(&agent, &call.id);
            new_approval(call, wire_id)
        });
        if approval.is_none() && asked.is_empty() {
            live_run.gate.resume();
            continue;
        }
        let approvals = live_run.approvals();
        let parked = approvals.new_parked_run(
            Arc::clone(&live_run),
            live_run.thread_id.clone(),
            approval,
            std::mem::take(&mut asked),
            Arc::clone(&live_run.elicitations),
            translator.paused(),
        );
        if approvals.park(Arc::clone(&parked)) {
            live_run.put_events(runtime_events);
            disconnect.disarm();
            let terminal = translator.interrupt(parked.interrupts());
            let _ = send_events(&tx, &translator, terminal).await;
            drop(tx);
            return;
        }
        live_run.cancel();
    }

    end_elicitations(live_run.as_ref(), &live_run.elicitations);
    let canceled = live_run
        .ownership
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|ownership| ownership.cancel.is_cancelled());
    let terminal = translator.end(canceled);
    let _ = send_events(&tx, &translator, terminal).await;
    disconnect.disarm();
    drop(tx);
    live_run.finish().await;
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

    /// Go `Run` (server.go:700/734): new sessions take the serve safety
    /// policy and the tool-approval flag; stored sessions are capped by it.
    #[tokio::test]
    async fn session_policy_applies_to_new_and_stored_sessions() {
        use ruagent_runtime::session::SafetyPolicy;
        let store = Arc::new(InMemorySessionStore::new());
        let team = Team::new(vec![Agent::new("root", "test")]);
        let server = Arc::new(
            Server::with_runner_factory(team, "root", store.clone(), Arc::new(ScriptedFactory))
                .with_session_policy(SessionPolicy {
                    safety: SafetyPolicy::Strict,
                    tool_approval: true,
                }),
        );
        let response = post(
            server.router(RunOptions::default()),
            &user_input("thread-p", "run-1", &["u1:Hi"]),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = response.into_body().collect().await.unwrap();
        let stored = store
            .get_session(&session_id_for("thread-p"))
            .await
            .unwrap();
        assert_eq!(stored.safety_policy, SafetyPolicy::Strict);
        assert!(stored.tool_approval);
    }
}
