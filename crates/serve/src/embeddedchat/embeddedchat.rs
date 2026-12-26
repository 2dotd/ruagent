//! Port of docker-agent `pkg/embeddedchat/embeddedchat.go`: a small headless
//! chat wrapper around the agent runtime for embedders that drive an agent
//! from their own UI instead of running docker-agent's Bubble Tea application.
//!
//! Wire-level mappings:
//! - Go `context.Context` / `context.WithCancel` → [`ruagent_core::Context`];
//!   a run's cancellable scope is `ctx.child()` (whose doc comment cites
//!   `context.WithCancel`), cancelled through its public `cancel` token.
//! - Go `runtimeRunner` (the runtime subset the headless session needs) →
//!   [`RuntimeRunner`], implemented for [`LocalRuntime`] by delegation to the
//!   `Runtime` trait. Tests drive the wrapper through a fake implementation
//!   exactly like Go's `fakeRuntime`.
//! - Go `<-chan Event` → `tokio::sync::mpsc::Receiver<Event>`; the forwarding
//!   goroutine → a `tokio::spawn`ed task.
//! - Go sentinel errors (`errors.New` + `errors.Is`) → [`Error`]; they travel
//!   as `anyhow::Error` and tests downcast to the enum.
//! - Go `session.Opt` (`func(*Session)`) → [`SessionOpt`] (a boxed closure).
//!
//! Pending seams (rows in docs/port/serve-embeddedchat.md): the teamloader
//! `LoadWithConfig` path, the runtime MCPApps surface (`Config::mcp_apps`,
//! `ReadMCPApp`, `CallMCPAppTool`, `ForgetMCPApps`), and the
//! `WithWorkingDir` / `WithModelsDevFallback` runtime options (no
//! `LocalRuntimeBuilder` counterpart yet).

use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Result, anyhow};
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};
use ruagent_core::Context;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_runtime::runtime::{
    ElicitationAction, Event as RuntimeEvent, LocalRuntime, LocalRuntimeBuilder, ResumeRequest,
    Runtime,
};
use ruagent_runtime::session::store::InMemorySessionStore;
use ruagent_runtime::session::{
    Message, SafetyPolicy, Session as RuntimeSession, SharedSession,
};
use ruagent_runtime::team::Team;
use tokio::sync::mpsc;

/// Go `defaultEventBuffer`.
const DEFAULT_EVENT_BUFFER: usize = 32;

/// Go's sentinel errors (`ErrAgentSourceRequired`, `ErrRegistriesRequired`,
/// `ErrNotInitialized`, `ErrRunActive`, `ErrClosed`); messages are verbatim so
/// `errors.Is`-style downcast tests and log greps carry over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("embeddedchat: an agent source or a team is required")]
    AgentSourceRequired,
    #[error("embeddedchat: LoadOpts is required with AgentSource (e.g. embeddedchat/defaults.Opts())")]
    RegistriesRequired,
    #[error("embeddedchat: session is not initialized")]
    NotInitialized,
    #[error("embeddedchat: a run is already active")]
    RunActive,
    #[error("embeddedchat: session is closed")]
    Closed,
}

/// Go `dagentcfg.Source` (the embedder-supplied agent definition). The full
/// `teamloader.LoadWithConfig` path is not ported yet, so the source is
/// carried opaquely; only its presence feeds the portable validation errors.
#[derive(Debug, Clone, Default)]
pub struct AgentSource {
    pub filename: String,
    /// Go `NewBytesSource` payloads; `None` for path-backed sources.
    pub bytes: Option<Vec<u8>>,
}

impl AgentSource {
    /// Go `dagentcfg.NewBytesSource(name, bytes)`.
    pub fn bytes_source(filename: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            filename: filename.into(),
            bytes: Some(bytes),
        }
    }
}

/// Go `teamloader.Opt`. The loader option surface is not ported yet; the
/// marker exists so `Config`'s shape matches until the teamloader wave lands.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoadOpt;

/// Go `teamloader.ToolsetRegistry`. Not ported yet; placeholder only.
#[derive(Debug, Clone, Copy, Default)]
pub struct ToolsetRegistry;

/// Go `dagentruntime.Opt`. The Rust runtime is configured through
/// [`LocalRuntimeBuilder`] methods rather than first-class options, so an
/// embedder opt mutates the builder; opts are applied after the standard ones
/// (mirroring Go, where `cfg.RuntimeOptions` are appended last and win).
pub type RuntimeOpt = Arc<dyn Fn(&mut LocalRuntimeBuilder) + Send + Sync>;

/// Go `session.Opt` (`func(*Session)`), applied to every conversation session
/// in [`reset_conversation`] order: the captured workspace root first, then
/// these, so an embedder-supplied option still wins.
pub type SessionOpt = Arc<dyn Fn(&mut RuntimeSession) + Send + Sync>;

/// Go `session.WithWorkingDir`.
pub fn with_working_dir(working_dir: impl Into<String>) -> SessionOpt {
    let working_dir: String = working_dir.into();
    Arc::new(move |s: &mut RuntimeSession| {
        s.working_dir = working_dir.clone();
    })
}

/// Go `session.WithSafetyPolicy`: set the policy and sync `tools_approved`
/// (Go: `s.ToolsApproved = policy == SafetyPolicyAutonomous`). Rust's
/// `SafetyPolicy` is a closed enum, so Go's empty-string normalization has no
/// counterpart.
pub fn with_safety_policy(policy: SafetyPolicy) -> SessionOpt {
    Arc::new(move |s: &mut RuntimeSession| {
        s.safety_policy = policy;
        s.tools_approved = policy == SafetyPolicy::Autonomous;
    })
}

/// Go `Config` — describes an embedded agent session.
#[derive(Default)]
pub struct Config {
    /// Go `Team`: a pre-built team. Embedders that assemble their agents in
    /// code use it instead of `agent_source`: no YAML loading happens, and —
    /// the point — docker-agent's full toolset and provider registries are
    /// never linked into their binary. Takes precedence over `agent_source`.
    pub team: Option<Arc<Team>>,
    /// Go `AgentSource`: the agent/team definition to load. Bytes sources are
    /// a good fit for embedders that ship a pinned agent in their binary.
    /// Requires `load_opts` (see [`Error::RegistriesRequired`]).
    pub agent_source: Option<AgentSource>,
    /// Go `RuntimeConfig`: passed to the team loader. When `None`, a zero
    /// runtime config is used.
    pub runtime_config: Option<RuntimeConfig>,
    /// Go `LoadOpts`: configures the team loader for the `agent_source` path,
    /// most importantly the toolset and provider registries. SEAM: the
    /// teamloader option surface is not ported yet (marker type).
    pub load_opts: Vec<LoadOpt>,
    /// Go `ToolsetRegistry`: resolves toolsets declared by `agent_source`;
    /// appended to `load_opts` as a convenience. SEAM: not ported yet.
    pub toolset_registry: Option<ToolsetRegistry>,
    /// Go `RuntimeOptions`: appended when constructing the runtime.
    pub runtime_options: Vec<RuntimeOpt>,
    /// Go `SessionOptions`: appended when constructing each conversation
    /// session.
    pub session_options: Vec<SessionOpt>,
    /// Go `InitialSession`: when set, used as the first conversation instead
    /// of a fresh one — e.g. a conversation restored from a session store.
    /// `restart` still replaces it with a fresh session.
    pub initial_session: Option<SharedSession>,
    /// Go `EventBuffer`: controls the capacity of the channel returned by
    /// `send`. When zero, a small default buffer is used.
    pub event_buffer: usize,
    /// Go `NonLocal`: skips capturing the process working directory as the
    /// conversations' workspace provenance, for hosts without a meaningful
    /// local filesystem (e.g. wasm). Conversations then have no working dir
    /// unless `session_options` set one.
    pub non_local: bool,
    /// Go `ForwardElicitation`: surfaces elicitation requests as
    /// `Event::elicitation` and leaves the runtime blocked until
    /// `respond_to_elicitation` is called. When false, requests are declined
    /// automatically.
    pub forward_elicitation: bool,
    /// Go `MCPApps`: opts into experimental MCP Apps for a dedicated team.
    /// SEAM: the runtime MCPApps surface is not ported yet; setting this
    /// returns a pending error rather than silently ignoring the request.
    pub mcp_apps: bool,
    /// Go `ForwardAllEvents`: also delivers runtime events the compact
    /// projection would drop (reasoning, handoffs, model fallback, token
    /// usage, ...) as events carrying only `runtime_event`. Events the wrapper
    /// answers itself (auto-declined elicitations, max-iterations) are still
    /// not forwarded.
    pub forward_all_events: bool,
}

/// Go `Event` — the UI-friendly form of one runtime stream event.
#[derive(Debug, Default)]
pub struct Event {
    /// Go `Text`: an assistant text delta.
    pub text: String,
    /// Go `Tool`: a tool call starting, awaiting confirmation, or finishing.
    pub tool: Option<ToolActivity>,
    /// Go `Err`: a user-facing runtime error.
    pub err: Option<anyhow::Error>,
    /// Go `Done`: marks a clean end of the reply stream.
    pub done: bool,
    /// Go `Elicitation`: a pending MCP elicitation request (`forward_elicitation`
    /// only). The runtime is blocked until `respond_to_elicitation` is called
    /// with its elicitation id. Rust runtime events are enum variants rather
    /// than Go's per-event structs, so this mirrors `runtime_event`.
    pub elicitation: Option<RuntimeEvent>,
    /// Go `App`: an MCP Apps UI event. SEAM: never populated until the
    /// runtime MCPApps surface lands (the translation still projects the
    /// event variants).
    pub app: Option<RuntimeEvent>,
    /// Go `AppResult`: an MCP Apps tool result event. See `app`.
    pub app_result: Option<RuntimeEvent>,
    /// Go `RuntimeEvent`: the original runtime event. Without
    /// `forward_all_events` only projected events are forwarded; callers that
    /// need the full raw stream can also use [`Session::runtime`] directly.
    pub runtime_event: Option<RuntimeEvent>,
}

impl Event {
    /// The compact form helpers all build on: carry the source event, nothing
    /// else projected (Go's zero `Event` has a nil `RuntimeEvent` interface,
    /// hence the `Option`).
    fn from_runtime(runtime_event: RuntimeEvent) -> Self {
        Self {
            runtime_event: Some(runtime_event),
            ..Self::default()
        }
    }
}

/// Go `ToolActivity` — one tool call surfaced by the runtime.
#[derive(Debug, Default)]
pub struct ToolActivity {
    pub call: ToolCall,
    pub def: Tool,
    /// Go `Output`: an incremental output line streamed by the running call
    /// (empty for lifecycle events).
    pub output: String,
    pub finished: bool,
    pub is_error: bool,
    /// Go `Response`: the finished call's textual result.
    pub response: String,
    /// Go `Result`: the finished call's structured result (none when
    /// unavailable).
    pub result: Option<ToolCallResult>,
    /// Go `NeedsConfirmation`: true when the runtime is blocked until
    /// `confirm` is called with the user's decision.
    pub needs_confirmation: bool,
}

/// Go `runtimeRunner` — the subset of `runtime.Runtime` the headless session
/// needs. Kept narrow so tests (and embedders) can fake it without the full
/// runtime surface; [`LocalRuntime`] implements it by delegation.
pub trait RuntimeRunner: Send + Sync {
    /// Go `RunStream`: emits runtime events until the run stops.
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<RuntimeEvent>;
    /// Go `Resume`: answers the pending confirmation, if any.
    fn resume(&self, ctx: &Context, req: ResumeRequest);
    /// Go `ResumeElicitation`; `content` mirrors Go's nil-able map and
    /// `elicitation_id` mirrors Go's variadic tail (one optional id).
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Option<serde_json::Map<String, serde_json::Value>>,
        elicitation_id: Option<&str>,
    ) -> Result<()>;
    /// Go `Close`: releases runtime resources.
    fn close(&self) -> Result<()>;
}

impl RuntimeRunner for LocalRuntime {
    fn run_stream(
        &self,
        ctx: &Context,
        sess: SharedSession,
    ) -> mpsc::UnboundedReceiver<RuntimeEvent> {
        <LocalRuntime as Runtime>::run_stream(self, ctx, sess)
    }

    fn resume(&self, ctx: &Context, req: ResumeRequest) {
        <LocalRuntime as Runtime>::resume(self, ctx, req)
    }

    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Option<serde_json::Map<String, serde_json::Value>>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        // The `Runtime` trait surfaces `ruagent_core::Error`; this seam
        // speaks `anyhow` so the wrapper's single error channel stays.
        <LocalRuntime as Runtime>::resume_elicitation(
            self,
            ctx,
            action,
            content.unwrap_or_default(),
            elicitation_id,
        )
        .map_err(anyhow::Error::new)
    }

    fn close(&self) -> Result<()> {
        <LocalRuntime as Runtime>::close(self).map_err(anyhow::Error::new)
    }
}

struct Inner {
    /// The runtime the forwarder drives (confirmations, elicitations, close).
    rt: Option<Arc<dyn RuntimeRunner>>,
    /// Go `Runtime()`'s type assertion to the full `runtime.Runtime`: only
    /// real runtimes populate it (the Go fake does not implement the full
    /// interface, so `Runtime()` returns nil for it).
    rt_full: Option<Arc<dyn Runtime>>,
    session: Option<SharedSession>,
    /// Go `activeCancel`: the active run's cancellable scope. Kept set after
    /// `cancel_active` (Go never nils it in `cancelActiveLocked`) until the
    /// forwarder's cleanup runs, so a restarted-away run still blocks `send`.
    active_cancel: Option<Context>,
    active_run: u64,
    closed: bool,
}

/// Go `Session` — owns one embedded runtime and one mutable conversation
/// session.
pub struct Session {
    session_options: Vec<SessionOpt>,
    event_buffer: usize,
    // pub(crate): the Go tests flip these directly (same package).
    pub(crate) forward_elicitation: bool,
    pub(crate) forward_all_events: bool,

    welcome: String,
    /// Go `workingDir`: the absolute workspace root captured once at
    /// [`new`]; every conversation session persists it as its workspace
    /// provenance.
    working_dir: String,

    inner: Arc<Mutex<Inner>>,
}

// Go's `*Session` is a plain pointer; the Rust port keeps identity via
// `Arc`/`Arc::ptr_eq` in tests, so a non-exhaustive Debug (never prints the
// runtime handles) is enough for `unwrap_err` and friends in tests.
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("event_buffer", &self.event_buffer)
            .finish_non_exhaustive()
    }
}

/// Go `New` — builds the runtime for the configured team (or loads
/// `agent_source`) and creates the first conversation session.
pub fn new(ctx: &Context, cfg: Config) -> Result<Session> {
    if cfg.team.is_none() && cfg.agent_source.is_none() {
        return Err(Error::AgentSourceRequired.into());
    }
    // Go threads ctx through teamloader.LoadWithConfig and runtime.New; the
    // Rust builder takes no ctx yet (the load path is a pending seam).
    let _ = ctx;
    let run_config = cfg.runtime_config.unwrap_or_default();

    if cfg.mcp_apps {
        // SEAM: Go `dagentruntime.WithMCPApps`; the runtime MCPApps surface
        // is not ported yet (ledger).
        return Err(anyhow!(
            "embeddedchat: MCP Apps are not available yet (runtime MCPApps surface pending)"
        ));
    }

    let team: Team = match cfg.team {
        Some(team) => (*team).clone(),
        None => {
            // Go: clone LoadOpts, append the ToolsetRegistry opt, and require
            // a non-empty result.
            let mut load_opts = cfg.load_opts;
            if cfg.toolset_registry.is_some() {
                load_opts.push(LoadOpt);
            }
            if load_opts.is_empty() {
                return Err(Error::RegistriesRequired.into());
            }
            // SEAM: teamloader.LoadWithConfig is not ported yet
            // (docs/port/serve-embeddedchat.md).
            return Err(anyhow!(
                "embeddedchat: load agent: teamloader LoadWithConfig is not ported yet"
            ));
        }
    };

    // Go reads the welcome message off the team's default agent; the builder
    // consumes the team, so read it first (order is unobservable).
    let welcome = team
        .default_agent()
        .map(|root| root.welcome_message().to_string())
        .unwrap_or_default();

    let mut builder =
        LocalRuntime::builder(team).with_session_store(Arc::new(InMemorySessionStore::new()));
    // Go's WithWorkingDir / WithModelsDevFallback have no builder counterpart
    // yet (ledger seam rows); embedder opts are applied last, like Go's
    // appended cfg.RuntimeOptions.
    for opt in cfg.runtime_options {
        opt(&mut builder);
    }
    let local = builder
        .build()
        .map_err(|e| anyhow!("embeddedchat: create runtime: {e}"))?;
    let local: Arc<LocalRuntime> = Arc::new(local);
    let rt: Arc<dyn RuntimeRunner> = local.clone();
    let rt_full: Arc<dyn Runtime> = local;

    let mut session = Session {
        session_options: cfg.session_options,
        event_buffer: cfg.event_buffer,
        forward_elicitation: cfg.forward_elicitation,
        forward_all_events: cfg.forward_all_events,
        welcome,
        working_dir: String::new(),
        inner: Arc::new(Mutex::new(Inner {
            rt: Some(rt),
            rt_full: Some(rt_full),
            session: None,
            active_cancel: None,
            active_run: 0,
            closed: false,
        })),
    };

    if !cfg.non_local {
        // Capture the embedder's workspace root once, at initialization: a
        // later process chdir must not change which workspace owns the
        // conversations.
        session.working_dir = crate::mcp::server::capture_local_working_dir(&run_config.config.working_dir)
            .map_err(|e| anyhow!("embeddedchat: capture working dir: {e}"))?;
    }
    match cfg.initial_session {
        Some(initial) => {
            session.inner.lock().unwrap().session = Some(initial);
        }
        None => reset_conversation(&session),
    }
    Ok(session)
}

impl Session {
    /// Go `WelcomeMessage`: the loaded agent's welcome message.
    pub fn welcome_message(&self) -> &str {
        &self.welcome
    }

    /// Go `Runtime`: the underlying runtime for advanced embedders. Returns
    /// `None` only for sessions not created by [`new`] (and for fakes that do
    /// not implement the full `Runtime` interface, like Go's type assertion).
    pub fn runtime(&self) -> Option<Arc<dyn Runtime>> {
        self.inner.lock().unwrap().rt_full.clone()
    }

    /// Go `Conversation`: the underlying session.
    ///
    /// The returned handle is mutable and may be replaced by `restart`.
    /// Callers that mutate it directly are responsible for coordinating with
    /// `send`/`restart`.
    pub fn conversation(&self) -> Option<SharedSession> {
        self.inner.lock().unwrap().session.clone()
    }

    /// Go `Restart` — cancels any active run and replaces the conversation
    /// with a fresh session, preserving the runtime and loaded agent.
    pub fn restart(&self) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return Err(Error::Closed.into());
        }
        // Go `cancelActiveLocked`: cancel but keep `activeCancel` set until
        // the forwarder's cleanup runs, so a restarted-away run still blocks
        // `send` with ErrRunActive.
        if let Some(run_ctx) = inner.active_cancel.clone() {
            run_ctx.cancel.cancel();
        }
        // SEAM: Go calls `rt.ForgetMCPApps()` for a LocalRuntime; the runtime
        // MCPApps surface is not ported yet (ledger).
        reset_conversation_inner(&mut inner, &self.working_dir, &self.session_options);
        Ok(())
    }

    /// Go `Close` — cancels any active run and releases runtime resources.
    pub fn close(&self) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return Ok(());
        }
        inner.closed = true;
        if let Some(run_ctx) = inner.active_cancel.clone() {
            run_ctx.cancel.cancel();
        }
        let rt = inner.rt.clone();
        drop(inner);
        match rt {
            Some(rt) => rt.close(),
            None => Ok(()),
        }
    }

    /// Go `Send` — appends `prompt` to the conversation and streams the
    /// assistant reply. The returned channel closes when the runtime stream
    /// stops. A clean stream emits a final done event first; a stream that
    /// reports an error emits one err event, suppresses later projected
    /// events, then keeps draining until the runtime stops. If `ctx` is
    /// cancelled, the runtime stream is drained until it stops, but no further
    /// events are delivered to the caller.
    pub fn send(&self, ctx: &Context, prompt: &str) -> Result<mpsc::Receiver<Event>> {
        let prompt = prompt.to_string();
        self.start(ctx, move |run_ctx, rt, sess| {
            sess.write().unwrap().add_message(Message::user(prompt.clone()));
            Ok(rt.run_stream(run_ctx, sess))
        })
    }

    // Go `ReadMCPApp` / `CallMCPAppTool`: SEAM — the runtime MCPApps surface
    // (ReadMCPApp/CallMCPAppTool on the runtime) is not ported yet; both Go
    // methods degrade to `tools.ErrMCPAppUnavailable` without it (ledger).

    /// Go `Confirm` — answers the pending tool confirmation, if any.
    pub fn confirm(&self, ctx: &Context, req: ResumeRequest) -> Result<()> {
        let inner = self.inner.lock().unwrap();
        if inner.closed {
            return Err(Error::Closed.into());
        }
        let rt = inner.rt.clone();
        drop(inner);
        match rt {
            Some(rt) => {
                rt.resume(ctx, req);
                Ok(())
            }
            None => Err(Error::NotInitialized.into()),
        }
    }

    /// Go `RespondToElicitation` — answers the elicitation request identified
    /// by `elicitation_id` (`forward_elicitation`). The error is the runtime's,
    /// e.g. when no such request is pending anymore.
    pub fn respond_to_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Option<serde_json::Map<String, serde_json::Value>>,
        elicitation_id: &str,
    ) -> Result<()> {
        let inner = self.inner.lock().unwrap();
        if inner.closed {
            return Err(Error::Closed.into());
        }
        let rt = inner.rt.clone();
        drop(inner);
        match rt {
            Some(rt) => rt.resume_elicitation(ctx, action, content, Some(elicitation_id)),
            None => Err(Error::NotInitialized.into()),
        }
    }

    /// Go `start` — the shared launch path behind `send` (and, once ported,
    /// `CallMCPAppTool`). `run` receives the run's cancellable scope plus the
    /// session's runtime/conversation snapshots and returns the runtime event
    /// stream.
    fn start(
        &self,
        ctx: &Context,
        run: impl FnOnce(
            &Context,
            Arc<dyn RuntimeRunner>,
            SharedSession,
        ) -> Result<mpsc::UnboundedReceiver<RuntimeEvent>>,
    ) -> Result<mpsc::Receiver<Event>> {
        let mut inner = self.inner.lock().unwrap();
        if inner.rt.is_none() || inner.session.is_none() {
            return Err(Error::NotInitialized.into());
        }
        if inner.closed {
            return Err(Error::Closed.into());
        }
        if inner.active_cancel.is_some() {
            return Err(Error::RunActive.into());
        }
        // Go `context.WithCancel(ctx)`: cancelling the run scope never
        // cancels the caller's.
        let run_ctx = ctx.child();
        let rt = inner.rt.clone().expect("rt checked above");
        let sess = inner.session.clone().expect("session checked above");
        let events = match run(&run_ctx, rt.clone(), sess) {
            Ok(events) => events,
            Err(e) => {
                run_ctx.cancel.cancel();
                return Err(e);
            }
        };
        inner.active_cancel = Some(run_ctx.clone());
        inner.active_run += 1;
        let run_id = inner.active_run;
        let (out_tx, out_rx) = mpsc::channel(event_buffer_size(self.event_buffer));
        let forwarder_inner = self.inner.clone();
        let forward_elicitation = self.forward_elicitation;
        let forward_all_events = self.forward_all_events;
        drop(inner);
        // Go `go s.forwardEvents(...)`.
        tokio::spawn(async move {
            forward_events(
                rt,
                run_ctx,
                events,
                out_tx,
                forwarder_inner,
                run_id,
                forward_elicitation,
                forward_all_events,
            )
            .await;
        });
        Ok(out_rx)
    }
}

/// Go `resetConversationLocked` — the captured root goes first so an
/// embedder-supplied `with_working_dir` in `session_options` still wins.
fn reset_conversation(s: &Session) {
    let mut inner = s.inner.lock().unwrap();
    reset_conversation_inner(&mut inner, &s.working_dir, &s.session_options);
}

fn reset_conversation_inner(
    inner: &mut Inner,
    working_dir: &str,
    session_options: &[SessionOpt],
) {
    let mut session = RuntimeSession::new();
    if !working_dir.is_empty() {
        session.working_dir = working_dir.to_string();
    }
    for opt in session_options {
        opt(&mut session);
    }
    inner.session = Some(Arc::new(RwLock::new(session)));
}

/// Go `forwardEvents` — translates the runtime stream into the compact event
/// shape, answering confirmations/elicitations/max-iterations itself and
/// closing `out` when the stream stops.
#[allow(clippy::too_many_arguments)]
async fn forward_events(
    rt: Arc<dyn RuntimeRunner>,
    run_ctx: Context,
    mut events: mpsc::UnboundedReceiver<RuntimeEvent>,
    out: mpsc::Sender<Event>,
    inner: Arc<Mutex<Inner>>,
    run_id: u64,
    forward_elicitation: bool,
    forward_all_events: bool,
) {
    async {
        let mut err_sent = false;
        while let Some(event) = events.recv().await {
            // Go: a cancelled run keeps draining but delivers nothing.
            if run_ctx.is_cancelled() {
                continue;
            }

            match &event {
                RuntimeEvent::ToolCallConfirmation {
                    tool_call,
                    tool_definition,
                    ..
                } => {
                    if err_sent {
                        rt.resume(&run_ctx, ResumeRequest::reject("The run was aborted."));
                        continue;
                    }
                    let mut projected = Event::from_runtime(event.clone());
                    projected.tool = Some(ToolActivity {
                        call: tool_call.clone(),
                        def: tool_definition.clone(),
                        needs_confirmation: true,
                        ..ToolActivity::default()
                    });
                    if !emit_event(&out, &run_ctx, projected).await {
                        rt.resume(&run_ctx, ResumeRequest::reject("The run was aborted."));
                    }
                }
                RuntimeEvent::ElicitationRequest { elicitation_id, .. } => {
                    // Without forward_elicitation this headless wrapper has no
                    // elicitation UI, so decline rather than let the run hang
                    // forever. Forwarded requests are declined too once the run
                    // errored or was cancelled.
                    let emitted = !err_sent
                        && forward_elicitation
                        && {
                            let mut projected = Event::from_runtime(event.clone());
                            projected.elicitation = Some(event.clone());
                            emit_event(&out, &run_ctx, projected).await
                        };
                    if !emitted {
                        let _ = rt.resume_elicitation(
                            &run_ctx,
                            ElicitationAction::Decline,
                            None,
                            Some(elicitation_id),
                        );
                    }
                }
                RuntimeEvent::MaxIterationsReached { .. } => {
                    rt.resume(&run_ctx, ResumeRequest::reject(""));
                }
                RuntimeEvent::Error { error, .. } => {
                    if err_sent {
                        continue;
                    }
                    let mut projected = Event::from_runtime(event.clone());
                    projected.err = Some(anyhow!(error.clone()));
                    if !emit_event(&out, &run_ctx, projected).await {
                        return;
                    }
                    err_sent = true;
                }
                _ => {
                    if err_sent {
                        continue;
                    }
                    let (mut projected, mut ok) = translate_runtime_event(&event);
                    if !ok && forward_all_events {
                        projected = Event::from_runtime(event.clone());
                        ok = true;
                    }
                    if ok && !emit_event(&out, &run_ctx, projected).await {
                        return;
                    }
                }
            }
        }
        if !err_sent && !run_ctx.is_cancelled() {
            let _ = emit_event(
                &out,
                &run_ctx,
                Event {
                    done: true,
                    ..Event::default()
                },
            )
            .await;
        }
    }
    .await;

    // Go's deferred cleanups, in their reverse-registration order: clear the
    // active run (only if a newer run has not taken over), cancel the run
    // scope, then close `out` (dropping the sender does that).
    {
        let mut guard = inner.lock().unwrap();
        if guard.active_run == run_id {
            guard.active_cancel = None;
        }
    }
    run_ctx.cancel.cancel();
    drop(out);
}

/// Go `emit`: deliver one event, or give up when the run scope is cancelled.
async fn emit_event(out: &mpsc::Sender<Event>, run_ctx: &Context, event: Event) -> bool {
    tokio::select! {
        sent = out.send(event) => sent.is_ok(),
        _ = run_ctx.cancel.cancelled() => false,
    }
}

/// Go `eventBufferSize`.
fn event_buffer_size(configured: usize) -> usize {
    if configured > 0 {
        configured
    } else {
        DEFAULT_EVENT_BUFFER
    }
}

/// Go `TranslateRuntimeEvent` — translates content-bearing runtime events into
/// the compact `Event` shape used by embedded chat UIs. The second element is
/// Go's `ok`: false means the event carries nothing for UIs (empty deltas,
/// lifecycle noise).
pub fn translate_runtime_event(event: &RuntimeEvent) -> (Event, bool) {
    match event {
        RuntimeEvent::McpApp { .. } => {
            let mut projected = Event::from_runtime(event.clone());
            projected.app = Some(event.clone());
            (projected, true)
        }
        RuntimeEvent::McpAppResult { .. } => {
            let mut projected = Event::from_runtime(event.clone());
            projected.app_result = Some(event.clone());
            (projected, true)
        }
        RuntimeEvent::AgentChoice { content, .. } => {
            if content.is_empty() {
                return (Event::default(), false);
            }
            let mut projected = Event::from_runtime(event.clone());
            projected.text = content.clone();
            (projected, true)
        }
        RuntimeEvent::ToolCall {
            tool_call,
            tool_definition,
            ..
        } => {
            let mut projected = Event::from_runtime(event.clone());
            projected.tool = Some(ToolActivity {
                call: tool_call.clone(),
                def: tool_definition.clone(),
                ..ToolActivity::default()
            });
            (projected, true)
        }
        RuntimeEvent::ToolCallOutput {
            tool_call_id,
            tool_definition,
            output,
            ..
        } => {
            if output.is_empty() {
                return (Event::default(), false);
            }
            let mut projected = Event::from_runtime(event.clone());
            projected.tool = Some(ToolActivity {
                call: ToolCall {
                    id: tool_call_id.clone(),
                    ..ToolCall::default()
                },
                def: tool_definition.clone(),
                output: output.clone(),
                ..ToolActivity::default()
            });
            (projected, true)
        }
        RuntimeEvent::ToolCallResponse {
            tool_call_id,
            tool_definition,
            response,
            result,
            ..
        } => {
            let mut projected = Event::from_runtime(event.clone());
            projected.tool = Some(ToolActivity {
                call: ToolCall {
                    id: tool_call_id.clone(),
                    ..ToolCall::default()
                },
                def: tool_definition.clone(),
                finished: true,
                is_error: result.as_ref().is_some_and(|r| r.is_error),
                response: response.clone(),
                result: result.clone(),
                ..ToolActivity::default()
            });
            (projected, true)
        }
        _ => (Event::default(), false),
    }
}

// ---------------------------------------------------------------------------
// Test-only constructors: the Go tests build `&Session{...}` literals directly
// (same package); the Rust test module is a sibling, so it gets these.
// ---------------------------------------------------------------------------

/// Go `newTestSession(rt)`: `&Session{rt: rt, session: session.New()}`.
#[cfg(test)]
pub(crate) fn for_test(rt: Arc<dyn RuntimeRunner>) -> Session {
    Session {
        session_options: Vec::new(),
        event_buffer: 0,
        forward_elicitation: false,
        forward_all_events: false,
        welcome: String::new(),
        working_dir: String::new(),
        inner: Arc::new(Mutex::new(Inner {
            rt: Some(rt),
            rt_full: None,
            session: Some(Arc::new(RwLock::new(RuntimeSession::new()))),
            active_cancel: None,
            active_run: 0,
            closed: false,
        })),
    }
}

/// Go `&Session{}` — the zero session (no runtime, no conversation).
#[cfg(test)]
pub(crate) fn empty_for_test() -> Session {
    Session {
        session_options: Vec::new(),
        event_buffer: 0,
        forward_elicitation: false,
        forward_all_events: false,
        welcome: String::new(),
        working_dir: String::new(),
        inner: Arc::new(Mutex::new(Inner {
            rt: None,
            rt_full: None,
            session: None,
            active_cancel: None,
            active_run: 0,
            closed: false,
        })),
    }
}
