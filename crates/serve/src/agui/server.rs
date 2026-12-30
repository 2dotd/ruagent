//! Core AG-UI HTTP server, ported from `pkg/agui/server.go`.
//!
//! This module owns request validation, thread/run exclusivity, runtime
//! lifetime, SSE delivery, terminal events, and shutdown draining. Interrupt
//! registries and the approval/elicitation hooks live in `server/*` modules.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::pin::Pin;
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
use ruagent_core::chat::MessageRole;
use ruagent_core::Context;
use ruagent_runtime::runtime::event::Event as RuntimeEvent;
use ruagent_runtime::runtime::local::ResponseCacheBypass;
use ruagent_runtime::runtime::loop_steps::ERROR_CODE_HOOK_BLOCKED;
use ruagent_runtime::runtime::toolexec::ClientExecutedApproval;
use ruagent_runtime::runtime::{
    ElicitationAction, LocalRuntime, ResumeRequest, ResumeType, Runtime,
};
use ruagent_runtime::session::store::{is_not_found, Store};
use ruagent_runtime::session::{Message, Session, SharedSession};
use ruagent_runtime::team::Team;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use super::approval::{bad_resume, new_approval, PauseGate, ResumeError};
use super::content::{count_media, Attachments, MAX_MEDIA_PARTS};
use super::events::Event;
use super::frontend_tools::{mark_recorded, pending_frontend_calls, turn_agent, Answers};
use super::input::{decode_run_input, RunInput, UserMessage};
use super::sse::SseWriter;
use super::transforms::{into_runtime, SharedTransform};
use super::translator::{PausedCalls, Translator};

mod approval;
mod context;
mod elicitation;
mod frontend_tools;
mod state;
mod usage;

use approval::{check_resume, Approvals, ParkedRun, ParkedRunControl};
use elicitation::{
    answer_elicitations, end_elicitations, on_closed, on_elicitation, ElicitationRun,
};

#[cfg(test)]
#[allow(clippy::unnecessary_sort_by)]
mod test_helpers;

pub const PATH: &str = "/ag-ui";
pub const SESSION_ORIGIN: &str = "ag-ui";
/// Go `batchesAttribute`: maps the ID a merged prompt keeps to the IDs of the
/// messages merged before it.
pub const BATCHES_ATTRIBUTE: &str = "ag-ui.batches";
pub const DEFAULT_MAX_REQUEST_BYTES: usize = 32 << 20;
pub const RUN_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

const ERR_THREAD_UNAVAILABLE: &str = "threadId is not available";
const ERR_NO_NEW_MESSAGE: &str = "messages: no new user message for this thread";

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

/// What a run's runtime is built with (Go `handleRun`'s `runtime.Opt`s).
#[derive(Default)]
pub(crate) struct RunSetup {
    /// Go `runtime.WithCurrentAgent(s.runAgent(answered))`.
    pub(crate) current_agent: String,
    /// Go `runtime.WithMessageTransform`, in registration order.
    pub(crate) transforms: Vec<(String, SharedTransform)>,
    /// Go `runtime.WithResponseCacheBypass(appContext.bypassCache(sess.ID))`.
    pub(crate) response_cache_bypass: Option<ResponseCacheBypass>,
}

#[async_trait]
pub(crate) trait RunnerFactory: Send + Sync {
    async fn create(&self) -> Result<Arc<dyn AguiRunner>, String>;

    /// Builds the runtime of one run; scripted factories ignore the setup.
    async fn create_for(&self, _setup: RunSetup) -> Result<Arc<dyn AguiRunner>, String> {
        self.create().await
    }
}

struct LocalRunnerFactory {
    team: Team,
    agent_name: String,
    store: Arc<dyn Store>,
}

#[async_trait]
impl RunnerFactory for LocalRunnerFactory {
    async fn create(&self) -> Result<Arc<dyn AguiRunner>, String> {
        self.create_for(RunSetup::default()).await
    }

    async fn create_for(&self, setup: RunSetup) -> Result<Arc<dyn AguiRunner>, String> {
        let agent = if setup.current_agent.is_empty() {
            self.agent_name.clone()
        } else {
            setup.current_agent
        };
        let mut builder = LocalRuntime::builder(self.team.clone())
            .with_current_agent(agent)
            .with_session_store(self.store.clone())
            // Background agents' requests are declined by the runtime, which
            // tells the model why.
            .with_foreground_elicitation_only()
            .with_tool_approval(Arc::new(ClientExecutedApproval));
        for (name, transform) in setup.transforms {
            builder = builder.with_message_transform(name, into_runtime(transform));
        }
        if let Some(bypass) = setup.response_cache_bypass {
            builder = builder.with_response_cache_bypass(bypass);
        }
        let runtime = builder.build().map_err(|e| e.to_string())?;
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

/// What `resolve_session` hands the run.
struct Resolved {
    session: SharedSession,
    answers: Answers,
}

/// The prompt of a run on a stored thread (Go `nextPrompt`'s result): a
/// fresh one, or the stored prompt a retry reuses (its item index).
enum Prompt {
    New(Box<Message>),
    Retry(usize),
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
    /// (cancels active runs and gives them the drain timeout). Without a
    /// token, a loopback listener only answers loopback Host headers (Go
    /// `routeHandler`'s `httpsec.LoopbackHost`): the DNS-rebinding guard.
    pub async fn serve(
        self: &Arc<Self>,
        ctx: &Context,
        listener: tokio::net::TcpListener,
        run_options: RunOptions,
    ) -> std::io::Result<()> {
        if !run_options.cors_origin.is_empty() {
            if let Err(error) =
                crate::chatserver::cors::cors_middleware_config(&run_options.cors_origin)
            {
                return Err(std::io::Error::other(format!(
                    "failed to create AG-UI server: invalid CORS origin: {error}"
                )));
            }
        }
        let loopback = listener
            .local_addr()
            .map(|addr| addr.ip().is_loopback())
            .unwrap_or(false);
        let guard = loopback && run_options.auth_token.is_empty();
        let mut router = self.router(run_options);
        if guard {
            router = router.layer(ruagent_support::httpsec::loopback_host());
        }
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
        let cors = if run_options.cors_origin.is_empty() {
            None
        } else {
            crate::chatserver::cors::cors_middleware_config(&run_options.cors_origin)
                .map_err(|error| tracing::error!(error = %error, "Invalid AG-UI CORS origin"))
                .ok()
        };
        let state = HandlerState {
            server: Arc::clone(self),
            options: Arc::new(run_options),
            cors: cors.map(Arc::new),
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

    fn closing(&self) -> bool {
        self.lifecycle.lock().unwrap().closing
    }

    fn busy(&self, session_id: &str) -> bool {
        self.lifecycle
            .lock()
            .unwrap()
            .active
            .contains_key(session_id)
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

    /// Go `runAgent`: the entry agent, or the agent whose turn the run
    /// continues.
    fn run_agent(&self, answers: &Answers) -> String {
        if !answers.agent.is_empty() && self.team.agent(&answers.agent).is_ok() {
            return answers.agent.clone();
        }
        self.agent_name.clone()
    }

    /// Applies the serve-wide policy (Go `ResumeCeiling` for stored threads).
    fn apply_policy(&self, session: &mut Session, is_new: bool) {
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
    }

    /// Go `resolveSession`: returns the session of the thread, ending on the
    /// prompt of the run, and creates it for an unknown threadId.
    async fn resolve_session(
        &self,
        session_id: &str,
        input: &RunInput,
    ) -> Result<Resolved, ResolveError> {
        let agent = self
            .team
            .agent_or_default(&self.agent_name)
            .map_err(|e| ResolveError::Internal(e.to_string()))?;
        // Limits follow the current agent config, not the stored session.
        let limits = |s: &mut Session| {
            s.max_iterations = agent.max_iterations();
            s.max_consecutive_tool_calls = agent.max_consecutive_tool_calls();
            s.max_old_tool_call_tokens = agent.max_old_tool_call_tokens();
            s.max_tool_result_tokens = agent.max_tool_result_tokens();
        };

        match self
            .store
            .get_session_by_origin(session_id, SESSION_ORIGIN)
            .await
        {
            Ok(mut sess) => {
                // The store hands out an owned copy: appending to it is safe.
                check_media(Some(&sess), input).map_err(ResolveError::Input)?;
                let mut answered = frontend_tools::match_tool_results(&sess, &input.tool_results)
                    .map_err(ResolveError::Input)?;
                let (prompt, warnings) = match next_prompt(&mut sess, &input.new_messages) {
                    Some((prompt, warnings)) => (Some(prompt), warnings),
                    // The results are what the run answers.
                    None if answered.given > 0 => (None, Vec::new()),
                    // A retry of a run that stored its results but no output.
                    None if answered.history
                        && answered.results.is_empty()
                        && ends_on_tool_result(&sess) =>
                    {
                        (None, Vec::new())
                    }
                    None => return Err(ResolveError::NoNewMessage),
                };
                if prompt.is_none() && answered.given == 0 {
                    // A retry: nothing to store, and nothing left unanswered.
                    answered = Answers {
                        restream: std::mem::take(&mut answered.restream),
                        ..Answers::default()
                    };
                }
                if prompt.is_none() {
                    // A handoff moved only the previous runtime's agent.
                    answered.agent = turn_agent(&sess);
                    sess.continues_turn = true;
                }
                answered.warnings.extend(warnings);
                let shared = sess.shared();
                frontend_tools::store_answers(
                    self.store.as_ref(),
                    &shared,
                    &input.thread_id,
                    &answered,
                )
                .await
                .map_err(ResolveError::StoreAnswers)?;
                let (fresh, snapshot) = {
                    let mut s = shared.write().unwrap();
                    let retry = match &prompt {
                        Some(Prompt::Retry(index)) => Some(*index),
                        _ => None,
                    };
                    // Associate stored hook errors with their prompts before
                    // moving a retry.
                    hide_rejected_prompts(&mut s, retry);
                    if let Some(index) = retry {
                        move_prompt_to_end(&mut s, index);
                    }
                    limits(&mut s);
                    self.apply_policy(&mut s, false);
                    s.non_interactive = true;
                    s.send_user_message = true;
                    s.client_tools = input.tools.clone();
                    let fresh = match prompt {
                        Some(Prompt::New(message)) => {
                            s.add_message((*message).clone());
                            Some(*message)
                        }
                        _ => None,
                    };
                    (fresh, s.clone())
                };
                if let Some(message) = fresh {
                    // The session first, so a stored prompt always has its
                    // batch (Go: the runtime stores both, in this order).
                    self.store
                        .update_session(&snapshot)
                        .await
                        .map_err(|e| ResolveError::Internal(e.to_string()))?;
                    self.store
                        .add_run_prompt(session_id, &message)
                        .await
                        .map_err(|e| ResolveError::Internal(e.to_string()))?;
                }
                Ok(Resolved {
                    session: shared,
                    answers: answered,
                })
            }
            Err(error) if is_not_found(&error) => {
                // The ID may belong to a session created through another
                // entry point.
                match self.store.get_session(session_id).await {
                    Ok(_) => return Err(ResolveError::ThreadUnavailable),
                    Err(error) if !is_not_found(&error) => {
                        return Err(ResolveError::Internal(format!(
                            "check AG-UI threadId: {error}"
                        )))
                    }
                    Err(_) => {}
                }
                if let Some(result) = input.tool_results.first() {
                    return Err(ResolveError::Input(format!(
                        "messages: tool call {:?} is unknown on this thread",
                        result.tool_call_id
                    )));
                }
                if input.new_messages.is_empty() {
                    return Err(ResolveError::NoNewMessage);
                }
                check_media(None, input).map_err(ResolveError::Input)?;
                let mut session = Session::new()
                    .with_id(session_id)
                    .with_origin(SESSION_ORIGIN)
                    .with_non_interactive(true)
                    .with_working_dir(self.working_dir.clone());
                limits(&mut session);
                self.apply_policy(&mut session, true);
                session.client_tools = input.tools.clone();
                mark_recorded(&mut session);
                remember_batch(&mut session, &input.new_messages);
                let (prompt, warnings) = prompt_of(&input.new_messages);
                session.add_message(prompt);
                self.store
                    .add_session(&session)
                    .await
                    .map_err(|e| ResolveError::Internal(e.to_string()))?;
                Ok(Resolved {
                    session: session.shared(),
                    answers: Answers {
                        warnings,
                        ..Answers::default()
                    },
                })
            }
            Err(error) => Err(ResolveError::Internal(format!(
                "look up AG-UI session: {error}"
            ))),
        }
    }

    /// Go `checkNoNewMessage`: rejects a resume that also sends a new user
    /// message.
    async fn check_no_new_message(&self, input: &RunInput) -> Result<(), ResumeError> {
        if input.new_messages.is_empty() {
            return Ok(());
        }
        let mut sess = match self
            .store
            .get_session_by_origin(&session_id_for(&input.thread_id), SESSION_ORIGIN)
            .await
        {
            Ok(sess) => sess,
            Err(error) => {
                tracing::error!(thread_id = %input.thread_id, error = %error, "Failed to load AG-UI session");
                return Err(ResumeError {
                    status: 500,
                    message: "failed to load the thread".into(),
                });
            }
        };
        // Checked first: next_prompt would materialize the new messages.
        if !fresh_messages(&sess, &input.new_messages).is_empty()
            || next_prompt(&mut sess, &input.new_messages).is_some()
        {
            return Err(bad_resume(
                "messages: a resume cannot send a new user message",
            ));
        }
        Ok(())
    }
}

/// Go `endsOnToolResult`.
fn ends_on_tool_result(sess: &Session) -> bool {
    sess.own_messages()
        .last()
        .is_some_and(|m| m.message.role == MessageRole::Tool)
}

/// Go `nextPrompt`: the prompt of a run on a stored thread, and warnings
/// about the parts it skips; `None` is Go's `errNoNewMessage`.
fn next_prompt(sess: &mut Session, trailing: &[UserMessage]) -> Option<(Prompt, Vec<String>)> {
    let fresh = fresh_messages(sess, trailing);
    if !fresh.is_empty() {
        remember_batch(sess, &fresh);
        let (prompt, warnings) = prompt_of(&fresh);
        return Some((Prompt::New(Box::new(prompt)), warnings));
    }
    // A retry reuses the stored prompt, including its attachments and identity.
    for (index, item) in sess.messages.iter().enumerate().rev() {
        if item.is_sub_session() {
            return None;
        }
        if let Some(m) = &item.message {
            if m.implicit || m.message.role != MessageRole::User {
                return None;
            }
            return Some((Prompt::Retry(index), Vec::new()));
        }
    }
    None
}

/// Go `freshMessages`: the trailing user messages the thread does not hold.
fn fresh_messages(sess: &Session, trailing: &[UserMessage]) -> Vec<UserMessage> {
    let batches = stored_batches(sess);
    let mut known = HashSet::new();
    for m in sess.get_all_messages() {
        let id = &m.message.message_id;
        if m.message.role == MessageRole::User && !id.is_empty() {
            known.insert(id.clone());
            if let Some(merged) = batches.get(id) {
                known.extend(merged.iter().cloned());
            }
        }
    }
    // What precedes the last message the thread knows is history too.
    let mut first = 0;
    for (index, m) in trailing.iter().enumerate() {
        if known.contains(&m.id) {
            first = index + 1;
        }
    }
    trailing[first..].to_vec()
}

/// Go `checkMedia`: bounds the media parts a request adds to the thread.
/// History is not counted; `None` is a new thread.
fn check_media(sess: Option<&Session>, input: &RunInput) -> Result<(), String> {
    let (fresh, pending) = match sess {
        Some(sess) => (
            fresh_messages(sess, &input.new_messages),
            pending_frontend_calls(sess).0,
        ),
        None => (input.new_messages.clone(), Vec::new()),
    };
    let mut n: usize = fresh.iter().map(|m| count_media(&m.parts)).sum();
    for m in &input.tool_results {
        if pending.iter().any(|p| p.wire == m.tool_call_id) {
            n += count_media(&m.parts);
        }
    }
    if n > MAX_MEDIA_PARTS {
        return Err(format!(
            "messages: at most {MAX_MEDIA_PARTS} media parts are accepted per request"
        ));
    }
    Ok(())
}

/// Go `storedBatches`: an ID counts only once the prompt that keeps it is
/// stored.
fn stored_batches(sess: &Session) -> HashMap<String, Vec<String>> {
    let Some(raw) = sess.attributes_snapshot().get(BATCHES_ATTRIBUTE).cloned() else {
        return HashMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_else(|error| {
        tracing::warn!(session_id = %sess.id, error = %error, "Ignoring unreadable AG-UI batches");
        HashMap::new()
    })
}

/// Go `rememberBatch`: records the IDs merged into a prompt.
fn remember_batch(sess: &mut Session, messages: &[UserMessage]) {
    if messages.len() < 2 {
        return;
    }
    let mut batches = stored_batches(sess);
    let (last, merged) = messages.split_last().expect("at least two messages");
    batches.insert(
        last.id.clone(),
        merged.iter().map(|m| m.id.clone()).collect(),
    );
    // A BTreeMap gives a stable attribute encoding.
    let ordered: std::collections::BTreeMap<_, _> = batches.into_iter().collect();
    if let Ok(raw) = serde_json::to_string(&ordered) {
        sess.set_attribute(BATCHES_ATTRIBUTE, raw);
    }
}

/// Go `hideRejectedPrompts`: keeps the prompts a hook rejected out of the
/// model's history. Only this run's copy changes: the store keeps them.
fn hide_rejected_prompts(sess: &mut Session, retry: Option<usize>) {
    let mut hidden = Vec::new();
    for (i, item) in sess.messages.iter().enumerate() {
        let Some(m) = &item.message else { continue };
        if Some(i) == retry || m.implicit || m.message.role != MessageRole::User {
            continue;
        }
        let mut blocked = false;
        let mut accepted = sess.prompt_accepted(m);
        for next in &sess.messages[i + 1..] {
            if let Some(n) = &next.message {
                if n.message.role == MessageRole::Assistant {
                    accepted = true;
                }
                break;
            }
            if next
                .error
                .as_ref()
                .is_some_and(|e| e.code == ERROR_CODE_HOOK_BLOCKED)
            {
                blocked = true;
            }
        }
        if blocked && !accepted {
            hidden.push(i);
        }
    }
    for i in hidden {
        sess.messages[i].message = None;
    }
}

/// Go `movePromptToEnd`: moving a retried prompt behind the failed run's
/// error makes it the live turn without a second copy.
fn move_prompt_to_end(sess: &mut Session, index: usize) -> bool {
    if index >= sess.messages.len() {
        return false;
    }
    let item = sess.messages.remove(index);
    sess.messages.push(item);
    true
}

/// Go `promptOf`: merges user messages into one prompt, so the hooks see all
/// of its text, and returns warnings about the parts it skips.
fn prompt_of(messages: &[UserMessage]) -> (Message, Vec<String>) {
    let mut attachments = Attachments::default();
    for message in messages {
        attachments.add(message.index, &message.parts);
    }
    let mut prompt = Message::user(attachments.texts.join("\n\n"));
    // Keeps the client ID so a resent message is recognised.
    prompt.message.message_id = messages.last().expect("non-empty prompt").id.clone();
    if let Some(parts) = attachments.multi_content() {
        prompt.message.multi_content = parts;
    }
    (prompt, attachments.warnings)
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
    pub(crate) context: context::PerRunContext,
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
    fn new(ownership: RunOwnership, context: Context, gate: Arc<PauseGate>) -> Arc<Self> {
        Arc::new(Self {
            session_id: ownership.session_id.clone(),
            thread_id: ownership.thread_id.clone(),
            gate,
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

    fn session(&self) -> SharedSession {
        self.ownership
            .lock()
            .unwrap()
            .as_ref()
            .expect("live run still owns its session")
            .session
            .clone()
    }

    fn server(&self) -> Arc<Server> {
        Arc::clone(
            &self
                .ownership
                .lock()
                .unwrap()
                .as_ref()
                .expect("live run still belongs to its server")
                .server,
        )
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

    /// Go `resumeRun`: the input is the baseline of the resumed run; the
    /// application may have changed state and context while it was paused.
    fn reset_input(&self, input: &RunInput) -> Option<String> {
        let ownership = self.ownership.lock().unwrap();
        let ownership = ownership.as_ref()?;
        ownership.context.reset(input.context.clone());
        ownership
            .state
            .reset(input.state.clone(), input.state_unset)
    }

    fn approvals(&self) -> Arc<Approvals<LiveRun>> {
        Arc::clone(&self.server().approvals)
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
    cors: Option<Arc<crate::chatserver::cors::CorsConfig>>,
}

#[derive(Debug, Clone, Copy)]
enum AcquireError {
    Closing,
    Busy,
}

#[derive(Debug)]
enum ResolveError {
    /// Go `errNoNewMessage`.
    NoNewMessage,
    /// Go `errThreadUnavailable`.
    ThreadUnavailable,
    /// Go `inputError`: input the thread's state refuses.
    Input(String),
    /// Go `errStoreAnswers`.
    StoreAnswers(String),
    Internal(String),
}

/// What a resume decides (Go `resumeRun`'s `(bool, error)`).
enum ResumeOutcome {
    Respond(Response),
    /// The resume only abandons interrupts no run waits for: a new run.
    Proceed,
}

/// Go `server.withInput`: gives `tr` the warnings about the input and the
/// run's shared state, or warns that the server ignores the client's state.
fn with_input(
    tr: &mut Translator,
    live_run: Option<&LiveRun>,
    input: &RunInput,
    shared_state: bool,
) {
    for warning in &input.warnings.list {
        tr.add_input_warning(warning);
    }
    tr.add_omitted_input_warnings(input.warnings.omitted);
    if let Some(run) = live_run {
        run.attach_state(tr);
    }
    if let Some(warning) = state::disabled_state_warning(shared_state, &input.state) {
        tr.add_warning(warning);
    }
}

/// Go `trackCalls`: reserves the wire IDs the thread used and stores the
/// run's calls with the session.
fn track_calls(
    tr: &mut Translator,
    store: &Arc<dyn Store>,
    session: &SharedSession,
    call_ids: &[String],
) {
    let reserved = {
        let s = session.read().unwrap();
        frontend_tools::reserved_wire_ids(&s, call_ids)
    };
    tr.reserve_wire_ids(reserved);
    tr.set_save_calls(frontend_tools::call_saver(
        Arc::clone(store),
        Arc::clone(session),
    ));
}

async fn handle_run(
    State(state): State<HandlerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let response = handle_run_inner(&state, &headers, body).await;
    with_cors(response, &state, &headers)
}

async fn handle_run_inner(state: &HandlerState, headers: &HeaderMap, body: Bytes) -> Response {
    if let Some(response) = authorize(&state.options, headers) {
        return response;
    }
    if !is_json(headers) {
        return error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
        );
    }
    let input = match decode_run_input(&body) {
        Ok(input) => input,
        Err(error) => return error_response(StatusCode::BAD_REQUEST, &error),
    };
    if let Err(error) = state::validate_input_size(state.options.shared_state, input.state_size) {
        return error_response(StatusCode::BAD_REQUEST, &error);
    }
    if !input.resume.is_empty() && !state.options.tool_approval && !state.options.elicitation {
        return error_response(
            StatusCode::BAD_REQUEST,
            "resume: no interrupt is ever raised: tool approval is disabled on this server, and so is elicitation",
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
        return error_response(error.status, &error.message);
    }
    if state.server.closing() {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "the server is shutting down",
        );
    }

    let mut abandoning = false;
    if !input.resume.is_empty() {
        match resume_run(state, &input).await {
            ResumeOutcome::Respond(response) => return response,
            // The interrupt is gone and the client abandons it: a new run.
            ResumeOutcome::Proceed => abandoning = true,
        }
    }

    let session_id = session_id_for(&input.thread_id);
    let cancel = match state.server.acquire(&session_id) {
        Ok(cancel) => cancel,
        Err(AcquireError::Closing) => {
            return error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "the server is shutting down",
            )
        }
        Err(AcquireError::Busy) => {
            if let Some(parked) = state.server.approvals.pending(&input.thread_id) {
                return error_response(
                    StatusCode::CONFLICT,
                    &format!(
                        "the thread is waiting for interrupt {}: send a resume",
                        parked.interrupt_ids().join(", ")
                    ),
                );
            }
            return error_response(
                StatusCode::CONFLICT,
                "a run is already in progress for this threadId",
            );
        }
    };

    let mut abandoned = PausedCalls::default();
    if abandoning {
        let (pending, unknown) = state
            .server
            .approvals
            .abandoned_of(&input.thread_id, &input.resume);
        abandoned = pending;
        for id in unknown {
            // Lost in a restart, or already abandoned: nothing waits for it.
            tracing::warn!(thread_id = %input.thread_id, interrupt_id = %id, "Ignoring a cancelled AG-UI interrupt the server does not know");
        }
    }
    if abandoning && input.new_messages.is_empty() && input.tool_results.is_empty() {
        state
            .server
            .approvals
            .drop_abandoned(&input.thread_id, &input.resume);
        state.server.release(&session_id);
        return write_abandoned(state, &input, &session_id, abandoned);
    }

    let resolved = match state.server.resolve_session(&session_id, &input).await {
        Ok(resolved) => resolved,
        Err(error) => {
            state.server.release(&session_id);
            return match error {
                ResolveError::ThreadUnavailable => {
                    error_response(StatusCode::CONFLICT, ERR_THREAD_UNAVAILABLE)
                }
                ResolveError::NoNewMessage if abandoning => {
                    state
                        .server
                        .approvals
                        .drop_abandoned(&input.thread_id, &input.resume);
                    write_abandoned(state, &input, &session_id, abandoned)
                }
                ResolveError::NoNewMessage => {
                    error_response(StatusCode::BAD_REQUEST, ERR_NO_NEW_MESSAGE)
                }
                ResolveError::Input(message) => error_response(StatusCode::BAD_REQUEST, &message),
                ResolveError::StoreAnswers(message) => {
                    error_response(StatusCode::INTERNAL_SERVER_ERROR, &message)
                }
                ResolveError::Internal(message) => {
                    tracing::error!(thread_id = %input.thread_id, error = %message, "Failed to resolve AG-UI session");
                    error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "failed to load the thread",
                    )
                }
            };
        }
    };
    let Resolved {
        session,
        answers: answered,
    } = resolved;

    let run_state = state::RunState::new(
        state.options.shared_state,
        input.state.clone(),
        input.state_unset,
    );
    run_state.install_tools(&session);
    let gate = Arc::new(PauseGate::new(session_id.clone()));
    let app_context = context::PerRunContext::new(input.context.clone());
    let mut transforms: Vec<(String, SharedTransform)> = vec![
        ("ag-ui-pause".into(), Arc::clone(&gate) as SharedTransform),
        ("ag-ui-context".into(), app_context.transform(&session_id)),
    ];
    if let Some(shared) = run_state.shared() {
        transforms.push((
            "ag-ui-state".into(),
            super::state::state_transform(shared, &session_id),
        ));
    }
    let bypass: ResponseCacheBypass = {
        let app_context = app_context.clone();
        let session_id = session_id.clone();
        Arc::new(move |candidate: &str| app_context.bypasses_cache(&session_id, candidate))
    };
    let setup = RunSetup {
        current_agent: state.server.run_agent(&answered),
        transforms,
        response_cache_bypass: Some(bypass),
    };
    let runner = match state.server.factory.create_for(setup).await {
        Ok(runner) => runner,
        Err(error) => {
            state.server.release(&session_id);
            tracing::error!(error = %error, "Failed to create AG-UI runtime");
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to create runtime",
            );
        }
    };

    let mut translator = Translator::new(&session_id, &input.thread_id, &input.run_id);
    if abandoning {
        state
            .server
            .approvals
            .drop_abandoned(&input.thread_id, &input.resume);
        translator =
            Translator::new_abandon(&session_id, &input.thread_id, &input.run_id, abandoned);
    }

    let mut run_context = Context::background();
    run_context.cancel = cancel.clone();
    let disconnect = StreamDisconnect::new(cancel.clone());
    let ownership = RunOwnership {
        runner,
        session: session.clone(),
        cancel,
        disconnect: disconnect.clone(),
        state: run_state,
        context: app_context,
        server: Arc::clone(&state.server),
        session_id,
        thread_id: input.thread_id.clone(),
    };
    let live_run = LiveRun::new(ownership, run_context.clone(), gate);
    with_input(
        &mut translator,
        Some(&live_run),
        &input,
        state.options.shared_state,
    );
    // Snapshot history before run_stream can append this run's own calls.
    track_calls(
        &mut translator,
        &state.server.store,
        &session,
        &input.call_ids,
    );
    translator.stored(&answered);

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

    stream_response(live_run, translator, &state.options, Some(disconnect))
}

/// Go `noPendingInterrupt`: answers a resume for a thread with no parked run.
/// A resume that only cancels lets the client move past an interrupt that
/// expired or was lost in a restart.
fn no_pending_interrupt(state: &HandlerState, input: &RunInput) -> ResumeOutcome {
    if input.resume.iter().all(|e| e.cancelled) {
        return ResumeOutcome::Proceed;
    }
    for e in &input.resume {
        if !e.cancelled
            && state
                .server
                .approvals
                .expired_id(&input.thread_id, &e.interrupt_id)
        {
            return ResumeOutcome::Respond(error_response(
                StatusCode::BAD_REQUEST,
                &format!(
                    "resume: interrupt {} expired: its run was canceled; cancel it to continue the thread",
                    e.interrupt_id
                ),
            ));
        }
    }
    if state.server.busy(&session_id_for(&input.thread_id)) {
        return ResumeOutcome::Respond(error_response(
            StatusCode::CONFLICT,
            "a run is already in progress for this threadId",
        ));
    }
    // Also after a restart: parked runs are held in memory only.
    ResumeOutcome::Respond(error_response(
        StatusCode::CONFLICT,
        "resume: no interrupt is pending on this threadId",
    ))
}

fn resume_error_response(error: &ResumeError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_REQUEST);
    error_response(status, &error.message)
}

/// Puts a run whose resume failed back in the registry, or cancels it.
async fn repark(state: &HandlerState, parked: &Arc<ParkedRun<LiveRun>>) {
    if !state.server.approvals.park(Arc::clone(parked)) {
        parked.cancel_and_drain().await;
    }
}

/// Go `resumeRun`: answers the interrupt of the run parked on the thread and
/// streams the rest of that run. Nothing changes until the resume is
/// validated.
async fn resume_run(state: &HandlerState, input: &RunInput) -> ResumeOutcome {
    let Some(parked) = state.server.approvals.pending(&input.thread_id) else {
        return no_pending_interrupt(state, input);
    };
    if state
        .server
        .approvals
        .expire_due(&parked, chrono::Utc::now())
    {
        // The janitor has not run yet: expires_at is the contract.
        parked.cancel_and_drain().await;
        return no_pending_interrupt(state, input);
    }
    if let Err(error) = check_resume(&parked, &input.resume) {
        return ResumeOutcome::Respond(resume_error_response(&error));
    }
    if let Err(error) = state.server.check_no_new_message(input).await {
        return ResumeOutcome::Respond(resume_error_response(&error));
    }
    let live_run = Arc::clone(&parked.live_run);
    let session = live_run.session();
    let checked = {
        let s = session.read().unwrap();
        check_media(Some(&s), input)
            .and_then(|()| frontend_tools::match_tool_results(&s, &input.tool_results))
    };
    let answered = match checked {
        Ok(answered) => answered,
        Err(error) => {
            return ResumeOutcome::Respond(error_response(StatusCode::BAD_REQUEST, &error))
        }
    };
    let (taken, expired) = state.server.approvals.take(&parked, chrono::Utc::now());
    if !taken {
        if expired {
            parked.cancel_and_drain().await;
        }
        // Expired, or resolved by a concurrent request.
        return no_pending_interrupt(state, input);
    }

    // First: the only step a replay of this resume finds done.
    if frontend_tools::store_answers(
        state.server.store.as_ref(),
        &session,
        &input.thread_id,
        &answered,
    )
    .await
    .is_err()
    {
        repark(state, &parked).await;
        return ResumeOutcome::Respond(error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to store the tool results: the interrupt is still pending, retry the resume",
        ));
    }

    // Either an elicitation answer or an approval can unblock the runtime.
    let resumed_call = parked
        .approval
        .as_ref()
        .map(|approval| approval.tool_call_id.clone())
        .unwrap_or_default();
    let paused_calls = parked.pending_calls.lock().unwrap().clone();
    let mut translator = Translator::new_resume(
        &live_run.session_id,
        &input.thread_id,
        &input.run_id,
        paused_calls,
        &resumed_call,
    );
    track_calls(
        &mut translator,
        &state.server.store,
        &session,
        &input.call_ids,
    );

    // Before the grant: a resume rejected here leaves only the answers
    // stored, which its replay finds as history.
    let elicited = answer_elicitations(&parked, &input.resume);
    if !elicited.lost.is_empty() && !elicited.delivered {
        repark(state, &parked).await;
        return ResumeOutcome::Respond(resume_error_response(&super::approval::not_answerable(
            &elicited.lost[0],
        )));
    }

    let request = parked
        .approval
        .as_ref()
        .map(|approval| approval.resume_request(&input.resume));
    if let (Some(approval), Some(request)) = (&parked.approval, &request) {
        if request.kind == ResumeType::ApproveTool {
            // The next run reloads the session from the store: the grant is
            // stored before the call runs, or the run stays parked for a retry.
            let mut stored = session.read().unwrap().clone();
            stored.append_permission_allow(&approval.grant);
            if let Err(error) = state.server.store.update_session(&stored).await {
                tracing::error!(thread_id = %input.thread_id, error = %error, "Failed to persist tool approval");
                repark(state, &parked).await;
                return ResumeOutcome::Respond(error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to store the grant: the interrupt is still pending, retry the resume",
                ));
            }
            session
                .write()
                .unwrap()
                .append_permission_allow(&approval.grant);
        }
    }
    let dropped = live_run.reset_input(input);
    if let Some(request) = request {
        live_run.runner().resume(&live_run.context, request);
    }
    with_input(
        &mut translator,
        Some(&live_run),
        input,
        state.options.shared_state,
    );
    if let Some(warning) = dropped {
        translator.add_warning(&warning);
    }
    translator.stored(&answered);
    for id in &elicited.lost {
        // Other answers were delivered: the run goes on without an entry it
        // cannot use, and warns. The tool reports its own result.
        tracing::warn!(thread_id = %input.thread_id, interrupt_id = %id, "AG-UI elicitation answer arrived after its tool stopped waiting");
        translator.add_warning(&format!(
            "interrupt {id} was answered after its tool stopped waiting: the answer was dropped"
        ));
    }
    ResumeOutcome::Respond(stream_response(live_run, translator, &state.options, None))
}

/// Go `writeAbandoned`: answers the calls an abandoned interrupt left
/// pending, in a run with nothing else to do.
fn write_abandoned(
    state: &HandlerState,
    input: &RunInput,
    session_id: &str,
    pending: PausedCalls,
) -> Response {
    let mut translator =
        Translator::new_abandon(session_id, &input.thread_id, &input.run_id, pending);
    with_input(&mut translator, None, input, state.options.shared_state);
    let mut events = translator.begin();
    events.extend(translator.finish_run());
    write_stream(events)
}

/// Go `writeStream`: streams events that no runtime produces.
fn write_stream(events: Vec<Event>) -> Response {
    let mut body = Vec::new();
    for event in &events {
        if let Err(error) = SseWriter::new().write_event(&mut body, event) {
            tracing::error!(event_type = event.kind(), error = %error, "Dropped an invalid AG-UI event");
        }
    }
    sse_response(Body::from(body))
}

fn sse_response(body: Body) -> Response {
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

fn stream_response(
    live_run: Arc<LiveRun>,
    translator: Translator,
    options: &RunOptions,
    disconnect: Option<StreamDisconnect>,
) -> Response {
    let disconnect = disconnect.unwrap_or_else(|| live_run.disconnect());
    let stream_disconnect = disconnect.clone();
    let tool_approval = options.tool_approval;
    let elicitation_enabled = options.elicitation;
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        stream_run(
            tx,
            live_run,
            translator,
            tool_approval,
            elicitation_enabled,
            stream_disconnect,
        )
        .await;
    });

    let body = Body::from_stream(stream::unfold(
        SseBodyState { rx, disconnect },
        |mut state| async move { state.rx.recv().await.map(|item| (item, state)) },
    ));
    sse_response(body)
}

/// Go `server.stream`: writes the events of the run as AG-UI events. It
/// returns once the run has stopped, or once it is parked on an interrupt.
async fn stream_run(
    tx: mpsc::Sender<Result<Bytes, Infallible>>,
    live_run: Arc<LiveRun>,
    mut translator: Translator,
    tool_approval: bool,
    elicitation_enabled: bool,
    disconnect: StreamDisconnect,
) {
    live_run.gate.resume();
    let hold_for = live_run.approvals().hold;
    let mut runtime_events = live_run.take_events();
    let initial = translator.begin();
    if !send_events(&tx, &translator, initial).await {
        live_run.cancel();
    }

    let mut confirmation = None;
    let mut asked = Vec::new();
    // hold: calls of the batch still running report their result, or ask
    // for input, before the interrupt.
    let mut hold = false;
    let mut hold_end: Option<Pin<Box<tokio::time::Sleep>>> = None;
    loop {
        let mut held = false;
        tokio::select! {
            event = runtime_events.recv() => {
                let Some(event) = event else {
                    break;
                };
                if matches!(event, RuntimeEvent::ElicitationRequest { .. }) {
                    // Already delivered through the sink.
                    continue;
                }
                on_closed(&live_run.elicitations, &event);
                if let RuntimeEvent::ToolCallConfirmation { ctx, tool_call, .. } = &event {
                    // A call the model did not ask for is asked by a running
                    // tool (a skill), which waits for the answer: hold nothing.
                    hold = translator.invocation_pending(&ctx.agent_name, &tool_call.id);
                    hold_end = Some(Box::pin(tokio::time::sleep(hold_for)));
                    confirmation = Some((ctx.agent_name.clone(), tool_call.clone()));
                }
                let translated = translator.translate(event);
                if !send_events(&tx, &translator, translated).await {
                    live_run.cancel();
                }
            }
            _ = live_run.elicitations.wait_ready() => {}
            _ = async {
                match hold_end.as_mut() {
                    Some(sleep) => sleep.await,
                    None => std::future::pending().await,
                }
            } => {
                // A running call may be a tool waiting to ask its own approval.
                held = true;
                hold_end = None;
            }
        }

        // Whatever woke the loop: a request the sink already queued joins
        // this round.
        let fresh = live_run.elicitations.take();
        if !fresh.is_empty() {
            if asked.is_empty() && confirmation.is_none() {
                hold = true;
                hold_end = Some(Box::pin(tokio::time::sleep(hold_for)));
            }
            asked.extend(fresh);
        }
        // A retired request no longer runs: it must not hold the interrupt.
        asked = live_run.elicitations.live(asked);
        if confirmation.is_none() && asked.is_empty() {
            continue;
        }
        if hold && !held {
            let (running, idle) = translator.unanswered_calls();
            // Each eliciting call runs until it is answered: fewer running
            // calls means the stream lags behind the sink.
            if running != asked.len() || (confirmation.is_none() && idle > 0) {
                continue;
            }
        }
        hold_end = None;
        // Answered while waiting, e.g. canceled.
        let confirmation_now = confirmation.take().filter(
            |(agent, call): &(String, ruagent_core::tools::ToolCall)| {
                translator.invocation_pending(agent, &call.id)
            },
        );
        // Held before the last check: a tool that stops waiting from now on
        // leaves the run paused.
        live_run.gate.pause();
        asked.extend(live_run.elicitations.take());
        asked = live_run.elicitations.live(asked);
        if confirmation_now.is_none() && asked.is_empty() {
            live_run.gate.resume();
            continue;
        }

        if confirmation_now.is_some() && !tool_approval {
            live_run.runner().resume(
                &live_run.context,
                ResumeRequest::reject("tool approval is unavailable in non-interactive mode"),
            );
            for pending in asked.drain(..) {
                elicitation::decline_elicitation(live_run.as_ref(), &pending.request);
            }
            live_run.gate.resume();
            continue;
        }
        if !elicitation_enabled {
            for pending in asked.drain(..) {
                elicitation::decline_elicitation(live_run.as_ref(), &pending.request);
            }
        }

        let approval = confirmation_now.map(|(agent, call)| {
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
            // Parked first: a client resuming on RUN_FINISHED finds the run.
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
            // Not a write failure: the client is still there.
            tracing::error!(event_type = event.kind(), error = %error, "Dropped an invalid AG-UI event");
            translator.delivered(&event);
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
    // Preflights never reach the auth check: the CORS middleware answers them.
    with_cors(StatusCode::NO_CONTENT.into_response(), &state, &headers)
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

/// Go `requireJSON`: a cross-origin browser request then needs a preflight.
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
}

/// Go `corsMiddlewareConfig` through echo's CORS middleware: literal
/// origins, the `*` wildcard, or `~regex` patterns (which then replace the
/// literals, as echo ignores `AllowOrigins` once `AllowOriginFunc` is set).
fn with_cors(mut response: Response, state: &HandlerState, request: &HeaderMap) -> Response {
    let Some(cors) = &state.cors else {
        return response;
    };
    let Some(origin) = request.get("origin").and_then(|value| value.to_str().ok()) else {
        return response;
    };
    if !crate::chatserver::cors::effective_match(cors, origin) {
        return response;
    }
    let allow = crate::chatserver::cors::allow_origin_value(cors, origin);
    if let Ok(value) = HeaderValue::from_str(&allow) {
        response
            .headers_mut()
            .insert("access-control-allow-origin", value);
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
    response
}

fn error_response(status: StatusCode, message: &str) -> Response {
    let mut response = json!({"error": message}).to_string().into_response();
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// Go `sessionIDFor`: the session ID names a directory, and some filesystems
/// compare names without their case.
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
