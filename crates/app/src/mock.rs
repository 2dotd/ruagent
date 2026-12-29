//! Port of docker-agent `pkg/app/app_test.go`'s `mockRuntime`: a minimal
//! [`Runtime`] for testing App without a real runtime. Ledger:
//! `docs/port/app.md`.
//!
//! Snapshot operations are not modeled here (Go drives them through a
//! `builtins.SnapshotController` passed via `WithSnapshotController`), so the
//! mock stays small and focused on the `runtime.Runtime` surface. Methods the
//! frozen Rust trait does not have yet (skills toolset, MCP prompts,
//! thinking levels, model catalog, …) are ledger PENDING #2 and absent here.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::Tool;
use ruagent_core::Result;
use ruagent_runtime::runtime::artifacts::{GeneratedFileRef, ResolvedGeneratedFile};
use ruagent_runtime::runtime::LiveSession;
use ruagent_runtime::runtime::{
    ContextSinkHandler, CurrentAgentInfo, ElicitationAction, Event, EventSink, QueuedMessage,
    ResumeRequest, Runtime, ERR_UNSUPPORTED,
};
use ruagent_runtime::session::{store::InMemorySessionStore, store::Store, Message, SharedSession};
use ruagent_support::effort::Level;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Skills toolset + `(name, body)` pairs served by `read_skill_content`.
type MockSkills = (
    Arc<ruagent_tools::builtin::skills::SkillsToolSet>,
    Vec<(String, String)>,
);

/// Go `liveSessionsMockRuntime` state.
struct LiveMock {
    rows: Vec<LiveSession>,
    compact_err: Option<String>,
    last_current: Mutex<Option<SharedSession>>,
    compacted_id: Mutex<String>,
}

/// Go handler shape: `func(runtime.Event)` (Start's sink registrations).
type EventHandler = Arc<dyn Fn(Event) + Send + Sync>;

/// Go splits the mocks' RunStream behaviour across separate types
/// (`mockRuntime`, `scriptedStreamMockRuntime`, `blockingRunStreamRuntime`);
/// the Rust port collapses them into one configurable mock (ledger
/// DEVIATIONS). `retryMockRuntime`'s script is ordinary `Scripted` data.
#[derive(Clone)]
enum RunStreamBehavior {
    /// Go `mockRuntime`: an already-closed channel.
    Closed,
    /// Go `scriptedStreamMockRuntime`: replays a fixed sequence of events
    /// and then closes, without appending a StreamStopped unless the script
    /// itself contains one. `cancel_after_script` fires between the last
    /// event and the close, simulating ctx being cancelled mid-stream (e.g.
    /// Esc) with the channel closing right after.
    Scripted {
        events: Vec<Event>,
        cancel_after_script: Option<CancellationToken>,
    },
    /// Go `blockingRunStreamRuntime`: blocks until `release` fires (or ctx
    /// is cancelled), letting tests observe a streamGuard held for the
    /// stream's actual duration instead of racing a fake runtime that
    /// returns immediately.
    Blocking { release: CancellationToken },
    /// Go `sessionCaptureRuntime`: records the session handed to RunStream,
    /// holds the channel open until `release` fires (or ctx is cancelled —
    /// Go blocks on `release` alone; the extra escape keeps test threads
    /// from leaking on failures), then closes without appending a
    /// StreamStopped. Lets a concurrent ReplaceSession interleave.
    Holding {
        captured: Arc<Mutex<Vec<SharedSession>>>,
        release: CancellationToken,
    },
}

/// Pause edge-case behavior for `toggle_pause` (the base Go
/// `mockRuntime.TogglePause` returns `(false, nil)` — no state).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum PauseMode {
    /// Go `mockRuntime.TogglePause`: `(false, nil)`.
    #[default]
    Inert,
    /// Flips the internal paused flag and returns the new state
    /// (pause→resume round trips).
    Flipping,
    /// Returns Go's `runtime.ErrUnsupported`.
    Unsupported,
}

pub(crate) struct MockRuntime {
    store: Arc<dyn Store>,
    /// Go `elicitationRequestMockRuntime`'s `resumedIDs`/`resumedActions`:
    /// records every `ResumeElicitation` call so tests can assert what App
    /// forwards back to the runtime.
    resumed: Mutex<Vec<(ElicitationAction, String)>>,
    behavior: Mutex<RunStreamBehavior>,
    /// Go `backgroundEventMockRuntime.handler` /
    /// `elicitationRequestMockRuntime.handler`: captures the handler
    /// App.Start registers, so tests can drive the sink directly.
    background_handler: Mutex<Option<EventHandler>>,
    elicitation_handler: Mutex<Option<EventHandler>>,
    /// Go `contextualEventsRuntime.background` / `.elicitation`: the
    /// origin-preserving sinks App.Start registers.
    background_ctx_handler: Mutex<Option<ContextSinkHandler>>,
    elicitation_ctx_handler: Mutex<Option<ContextSinkHandler>>,
    /// Counts `EmitStartupInfo` calls. The Go mock is a no-op, but App
    /// wiring (Start / reEmitStartupInfo) still invokes it; counting keeps
    /// the re-emit path observable from tests.
    startup_emits: AtomicUsize,
    /// Go `backgroundSessionCaptureRuntime`: records the session handed to
    /// `EmitStartupInfo` and holds each call until the release token fires,
    /// so a concurrent `ReplaceSession` can be interleaved.
    startup_capture: Option<(Arc<Mutex<Vec<SharedSession>>>, CancellationToken)>,
    /// Go `modelStateRuntime`: model-switching support + the error
    /// `SetAgentModel` returns (None → Ok). Arc-wrapped: the trait error is
    /// not `Clone` and Go's mock returns the same value on every call.
    supports_model_switching: bool,
    set_model_error: Mutex<Option<Arc<ruagent_core::Error>>>,
    /// Go `queueSessionRuntime`: records the messages submitted via
    /// `Steer`/`FollowUp`.
    queue_capture: Option<Arc<Mutex<Vec<QueuedMessage>>>>,
    /// `toggle_pause` behavior for the pause edge-case tests.
    pause_mode: PauseMode,
    /// Current paused state while `pause_mode` is [`PauseMode::Flipping`].
    toggle_paused: AtomicBool,
    /// Go `composedElicitationMockRuntime`: the `MirrorsElicitationOnRunStream`
    /// marker — Start's sink is the exactly-once elicitation delivery and the
    /// RunStream copy is a best-effort mirror (#3584).
    mirrors_elicitation: bool,
    /// Go `remoteRuntimeMarker.IsRemoteRuntime` for remote-shaped mocks.
    remote: bool,
    /// Skills toolset + skill bodies for `read_skill_content`.
    skills: Option<MockSkills>,
    /// Go `skillFakeRuntime.calls` / `.skipStop`: RunSkillFork recording.
    fork_calls: Mutex<Vec<(String, String)>>,
    fork_skip_stop: bool,
    /// Go `mockRuntime`'s agent info commands (command-resolution tests).
    commands: ruagent_config::types::Commands,
    /// Go `thinkingLevelsMockRuntime`: levels + resolver error text.
    thinking: Option<(Vec<Level>, Option<String>)>,
    /// Go `liveSessionsMockRuntime`.
    live: Option<LiveMock>,
    /// Go `resolvingRuntime`: the resolved file + recorded refs.
    resolver: Option<(ResolvedGeneratedFile, Mutex<Vec<GeneratedFileRef>>)>,
    /// Go `cancelingElicitationRuntime.cancelAll`: counts `CancelElicitations`
    /// calls. DEVIATION (ledger): Go splits this into a separate mock (the
    /// probe fails for the base `mockRuntime`); the Rust trait default is a
    /// no-op and App calls unconditionally, so the base mock counts too.
    cancel_elicits: AtomicUsize,
    resumed_tool_calls: Mutex<Vec<ResumeRequest>>,
    /// Go `teardownEventsRuntime`: `(started, drained)` signals for
    /// EmitStartupInfo / Summarize producers that keep emitting after ctx
    /// cancellation.
    teardown: Option<(CancellationToken, CancellationToken)>,
}

impl MockRuntime {
    pub fn new() -> Self {
        Self {
            store: Arc::new(InMemorySessionStore::new()),
            resumed: Mutex::new(Vec::new()),
            behavior: Mutex::new(RunStreamBehavior::Closed),
            background_handler: Mutex::new(None),
            elicitation_handler: Mutex::new(None),
            background_ctx_handler: Mutex::new(None),
            elicitation_ctx_handler: Mutex::new(None),
            startup_emits: AtomicUsize::new(0),
            startup_capture: None,
            supports_model_switching: false,
            set_model_error: Mutex::new(None),
            queue_capture: None,
            pause_mode: PauseMode::default(),
            toggle_paused: AtomicBool::new(false),
            mirrors_elicitation: false,
            remote: false,
            commands: Default::default(),
            skills: None,
            fork_calls: Mutex::new(Vec::new()),
            fork_skip_stop: false,
            thinking: None,
            live: None,
            resolver: None,
            cancel_elicits: AtomicUsize::new(0),
            resumed_tool_calls: Mutex::new(Vec::new()),
            teardown: None,
        }
    }

    /// A skills toolset whose `read_skill_content` returns `bodies[name]`.
    pub fn with_skills(
        mut self,
        skills: Vec<ruagent_tools::skills::Skill>,
        bodies: Vec<(String, String)>,
    ) -> Self {
        self.skills = Some((
            ruagent_tools::builtin::skills::SkillsToolSet::new(skills, "/"),
            bodies,
        ));
        self
    }

    /// Go `skillFakeRuntime.skipStop`: the fork emits no StreamStopped.
    pub fn fork_without_stop(mut self) -> Self {
        self.fork_skip_stop = true;
        self
    }

    /// Go `skillFakeRuntime.recordedCalls`: `(name, task)` per fork run.
    pub(crate) fn fork_calls(&self) -> Vec<(String, String)> {
        self.fork_calls.lock().unwrap().clone()
    }

    /// Agent slash commands reported through `current_agent_info`.
    pub fn with_commands(mut self, commands: ruagent_config::types::Commands) -> Self {
        self.commands = commands;
        self
    }

    /// Go `thinkingLevelsMockRuntime{levels, err}`.
    pub fn thinking_levels(levels: Vec<Level>, err: Option<&str>) -> Self {
        Self {
            thinking: Some((levels, err.map(str::to_string))),
            ..Self::new()
        }
    }

    /// Go `liveSessionsMockRuntime{rows, compactErr}`.
    pub fn with_live_sessions(rows: Vec<LiveSession>, compact_err: Option<&str>) -> Self {
        Self {
            live: Some(LiveMock {
                rows,
                compact_err: compact_err.map(str::to_string),
                last_current: Mutex::new(None),
                compacted_id: Mutex::new(String::new()),
            }),
            ..Self::new()
        }
    }

    pub(crate) fn live_last_current(&self) -> Option<SharedSession> {
        self.live.as_ref()?.last_current.lock().unwrap().clone()
    }

    pub(crate) fn live_compacted_id(&self) -> String {
        self.live
            .as_ref()
            .map(|l| l.compacted_id.lock().unwrap().clone())
            .unwrap_or_default()
    }

    /// Go `resolvingRuntime{resolved}`.
    pub fn resolving(resolved: ResolvedGeneratedFile) -> Self {
        Self {
            resolver: Some((resolved, Mutex::new(Vec::new()))),
            ..Self::new()
        }
    }

    pub(crate) fn resolved_refs(&self) -> Vec<GeneratedFileRef> {
        self.resolver
            .as_ref()
            .map(|(_, refs)| refs.lock().unwrap().clone())
            .unwrap_or_default()
    }

    /// Marks the mock as a remote runtime (Go `remote.Runtime`'s
    /// `IsRemoteRuntime` marker).
    pub fn remote(mut self) -> Self {
        self.remote = true;
        self
    }

    /// Go `teardownEventsRuntime`: EmitStartupInfo and Summarize signal
    /// `started`, wait for ctx cancellation, then emit 256 cleanup events
    /// and signal `drained`.
    pub fn teardown_events(started: CancellationToken, drained: CancellationToken) -> Self {
        Self {
            teardown: Some((started, drained)),
            ..Self::new()
        }
    }

    /// Go `teardownEventsRuntime.emit`.
    async fn teardown_emit(&self, ctx: &Context, sess: &SharedSession, sink: &EventSink) -> bool {
        let Some((started, drained)) = &self.teardown else {
            return false;
        };
        started.cancel();
        ctx.cancelled().await;
        let id = sess.read().expect("session lock poisoned").id.clone();
        for _ in 0..256 {
            sink.emit(Event::SessionTitle {
                ctx: ruagent_runtime::runtime::event::AgentContext::new(""),
                session_id: id.clone(),
                title: "cleanup".into(),
                version: 0,
                source: String::new(),
            });
        }
        drained.cancel();
        true
    }

    /// Go `scriptedStreamMockRuntime`: replays `events` on RunStream then
    /// closes; `cancel_after_script` (Go's mid-stream cancellation field)
    /// fires after the last event and before the close.
    pub fn scripted(events: Vec<Event>, cancel_after_script: Option<CancellationToken>) -> Self {
        Self {
            behavior: Mutex::new(RunStreamBehavior::Scripted {
                events,
                cancel_after_script,
            }),
            ..Self::new()
        }
    }

    /// Go `composedElicitationMockRuntime`: a scripted stream where every
    /// `ElicitationRequest` is ALSO delivered to the sink handler App.Start
    /// registers (LocalRuntime's `elicitationHandler`, #3584) before the
    /// RunStream mirror copy, and `mirrors_elicitation_on_run_stream`
    /// reports true. DEVIATION (ledger): Go's mock hardcodes one
    /// elicitation event in its fixed RunStream sequence; the port delivers
    /// every scripted elicitation event to the sink instead.
    pub fn composed_elicitation(events: Vec<Event>) -> Self {
        Self {
            mirrors_elicitation: true,
            ..Self::scripted(events, None)
        }
    }

    /// Go `blockingRunStreamRuntime`: RunStream blocks until `release` is
    /// cancelled (or the run ctx is cancelled), then closes.
    pub fn blocking(release: CancellationToken) -> Self {
        Self {
            behavior: Mutex::new(RunStreamBehavior::Blocking { release }),
            ..Self::new()
        }
    }

    /// Go `sessionCaptureRuntime`: returns the mock plus the capture list
    /// the runtime records on each RunStream call; the stream holds open
    /// until `release` is cancelled.
    pub fn holding(release: CancellationToken) -> (Self, Arc<Mutex<Vec<SharedSession>>>) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let mock = Self {
            behavior: Mutex::new(RunStreamBehavior::Holding {
                captured: Arc::clone(&captured),
                release,
            }),
            ..Self::new()
        };
        (mock, captured)
    }

    /// Go `backgroundSessionCaptureRuntime`: records the session handed to
    /// `EmitStartupInfo` on each call and holds until `release` is
    /// cancelled, so a concurrent `ReplaceSession` can be interleaved.
    pub fn background_session_capture(
        release: CancellationToken,
    ) -> (Self, Arc<Mutex<Vec<SharedSession>>>) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let mock = Self {
            startup_capture: Some((Arc::clone(&captured), release)),
            ..Self::new()
        };
        (mock, captured)
    }

    /// Go `mockRuntime{store: store}`: inject the session store the test
    /// asserts persistence against (App persists model overrides through
    /// `runtime.SessionStore()`).
    pub fn with_store(mut self, store: Arc<dyn Store>) -> Self {
        self.store = store;
        self
    }

    /// Go `modelStateRuntime`: the runtime supports model switching;
    /// `set_model_error` is what `SetAgentModel` returns (None → Ok).
    pub fn model_state(mut self, set_model_error: Option<ruagent_core::Error>) -> Self {
        self.supports_model_switching = true;
        *self
            .set_model_error
            .lock()
            .expect("set model error lock poisoned") = set_model_error.map(Arc::new);
        self
    }

    /// Go `queueSessionRuntime`: returns the mock plus the submission list
    /// it records on each `Steer`/`FollowUp` call.
    pub fn queue_capture() -> (Self, Arc<Mutex<Vec<QueuedMessage>>>) {
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let mock = Self {
            queue_capture: Some(Arc::clone(&submitted)),
            ..Self::new()
        };
        (mock, submitted)
    }

    /// Pause edge-case mock: `toggle_pause` flips the internal paused flag
    /// and returns the new state (first call → paused).
    pub fn pause_flipping(mut self) -> Self {
        self.pause_mode = PauseMode::Flipping;
        self
    }

    /// Pause edge-case mock: `toggle_pause` returns Go's
    /// `runtime.ErrUnsupported` (App collapses it to `(false, false)`).
    pub fn pause_unsupported(mut self) -> Self {
        self.pause_mode = PauseMode::Unsupported;
        self
    }

    /// Go `elicitationRequestMockRuntime`'s recorded resumes.
    pub(crate) fn resumed_calls(&self) -> Vec<(ElicitationAction, String)> {
        self.resumed.lock().expect("resumed lock poisoned").clone()
    }

    pub(crate) fn resumed_tool_calls(&self) -> Vec<ResumeRequest> {
        self.resumed_tool_calls
            .lock()
            .expect("resumed tool calls lock poisoned")
            .clone()
    }

    /// Go `backgroundEventMockRuntime.handler`: the background-event
    /// handler App.Start registered (None until Start runs).
    pub(crate) fn background_handler(&self) -> Option<EventHandler> {
        self.background_handler
            .lock()
            .expect("background handler lock poisoned")
            .clone()
    }

    /// Count of `EmitStartupInfo` calls (Go's mock is a no-op emitter;
    /// tests observe the re-emit wiring through this counter).
    pub(crate) fn startup_emit_count(&self) -> usize {
        self.startup_emits.load(Ordering::SeqCst)
    }

    /// Go `elicitationRequestMockRuntime.handler`: the elicitation-sink
    /// handler App.Start registered (None until Start runs).
    pub(crate) fn elicitation_handler(&self) -> Option<EventHandler> {
        self.elicitation_handler
            .lock()
            .expect("elicitation handler lock poisoned")
            .clone()
    }

    /// Go `contextualEventsRuntime.background`.
    pub(crate) fn background_ctx_handler(&self) -> Option<ContextSinkHandler> {
        self.background_ctx_handler
            .lock()
            .expect("background ctx handler lock poisoned")
            .clone()
    }

    /// Go `contextualEventsRuntime.elicitation`.
    pub(crate) fn elicitation_ctx_handler(&self) -> Option<ContextSinkHandler> {
        self.elicitation_ctx_handler
            .lock()
            .expect("elicitation ctx handler lock poisoned")
            .clone()
    }

    /// Go `cancelingElicitationRuntime.cancelAll`.
    pub(crate) fn cancel_elicit_count(&self) -> usize {
        self.cancel_elicits.load(Ordering::SeqCst)
    }
}

impl Default for MockRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runtime for MockRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo {
            description: "mock agent".into(),
            commands: self.commands.clone(),
            ..Default::default()
        }
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        "mock".to_string()
    }
    fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
        Ok(())
    }
    // Go `mockRuntime`: `SetAgentModel` returns nil and
    // `SupportsModelSwitching` returns false by default; `model_state`
    // (Go `modelStateRuntime`) configures both.
    fn set_agent_model(&self, _ctx: &Context, _agent_name: &str, _model_ref: &str) -> Result<()> {
        if let Some(err) = self
            .set_model_error
            .lock()
            .expect("set model error lock poisoned")
            .clone()
        {
            // Go returns the same error value on every call; `ruagent_core::
            // Error` is not Clone, so the message is re-wrapped (Display is
            // preserved, and `is_unsupported` compares message text).
            return Err(ruagent_core::Error::Other(anyhow::anyhow!("{err}")));
        }
        Ok(())
    }
    fn supports_model_switching(&self) -> bool {
        self.supports_model_switching
    }
    // Go `queueSessionRuntime.Steer`/`FollowUp`: record the submitted
    // message (the default mock trait methods error; the capture builder
    // turns them into recordings).
    fn steer(&self, _ctx: &Context, msg: QueuedMessage) -> Result<()> {
        if let Some(capture) = &self.queue_capture {
            capture
                .lock()
                .expect("queue capture lock poisoned")
                .push(msg);
        }
        Ok(())
    }
    fn follow_up(&self, _ctx: &Context, msg: QueuedMessage) -> Result<()> {
        if let Some(capture) = &self.queue_capture {
            capture
                .lock()
                .expect("queue capture lock poisoned")
                .push(msg);
        }
        Ok(())
    }
    // Go `mockRuntime.TogglePause`: (false, nil) — the base mock reports
    // unpaused and supported (the trait default errors, unlike Go). The
    // pause-mode builders reconfigure it for the edge-case tests.
    fn toggle_pause(&self, _ctx: &Context) -> Result<bool> {
        match self.pause_mode {
            PauseMode::Inert => Ok(false),
            PauseMode::Flipping => Ok(!self.toggle_paused.fetch_xor(true, Ordering::SeqCst)),
            PauseMode::Unsupported => {
                Err(ruagent_core::Error::Other(anyhow::anyhow!(ERR_UNSUPPORTED)))
            }
        }
    }
    async fn emit_startup_info(&self, ctx: &Context, sess: &SharedSession, events: &EventSink) {
        // Go's mock emits nothing; the counter keeps the call observable.
        self.startup_emits.fetch_add(1, Ordering::SeqCst);
        if self.teardown_emit(ctx, sess, events).await {
            return;
        }
        if let Some((captures, release)) = &self.startup_capture {
            // Go: r.started <- sess; <-r.release
            captures
                .lock()
                .expect("startup capture lock poisoned")
                .push(Arc::clone(sess));
            let _ = tokio::select! {
                _ = release.cancelled() => {}
                _ = ctx.cancelled() => {}
            };
        }
    }
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        let behavior = self
            .behavior
            .lock()
            .expect("behavior lock poisoned")
            .clone();
        match behavior {
            // Go `mockRuntime`: `ch := make(chan runtime.Event); close(ch)`
            // — drop the sender immediately.
            RunStreamBehavior::Closed => drop(tx),
            RunStreamBehavior::Scripted {
                events,
                cancel_after_script,
            } => {
                // Go `composedElicitationMockRuntime.RunStream`:
                // `if m.handler != nil { m.handler(ev) }` — the sink's
                // reliable delivery precedes the RunStream mirror copy.
                // Snapshotted here: Start registers the sink before any
                // RunStream starts (the tests drive Start first, and Go's
                // mock reads the field from the goroutine the same way).
                let elicitation_handler = if self.mirrors_elicitation {
                    self.elicitation_handler
                        .lock()
                        .expect("elicitation handler lock poisoned")
                        .clone()
                } else {
                    None
                };
                std::thread::Builder::new()
                    .name("mock-run-stream".into())
                    .spawn(move || {
                        for event in events {
                            if let Some(handler) = &elicitation_handler {
                                if matches!(event, Event::ElicitationRequest { .. }) {
                                    handler(event.clone());
                                }
                            }
                            if tx.send(event).is_err() {
                                return;
                            }
                        }
                        if let Some(cancel) = cancel_after_script {
                            cancel.cancel();
                        }
                        // Go's `defer close(ch)`: the sender drops here.
                    })
                    .expect("spawn mock run-stream thread");
            }
            RunStreamBehavior::Blocking { release } => {
                let run_cancel = ctx.cancel.clone();
                std::thread::Builder::new()
                    .name("mock-blocking-stream".into())
                    .spawn(move || {
                        // Go: select { case <-r.release: case <-ctx.Done(): }
                        // then `defer close(ch)` — the sender drops on exit.
                        let _tx = tx;
                        while !release.is_cancelled() && !run_cancel.is_cancelled() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    })
                    .expect("spawn mock blocking-stream thread");
            }
            RunStreamBehavior::Holding { captured, release } => {
                let run_cancel = ctx.cancel.clone();
                std::thread::Builder::new()
                    .name("mock-holding-stream".into())
                    .spawn(move || {
                        // Go: `r.started <- sess` (capture) then
                        // `<-r.release`, then `defer close(ch)`.
                        captured.lock().expect("captured lock poisoned").push(sess);
                        let _tx = tx;
                        while !release.is_cancelled() && !run_cancel.is_cancelled() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    })
                    .expect("spawn mock holding-stream thread");
            }
        }
        rx
    }
    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, req: ResumeRequest) {
        self.resumed_tool_calls
            .lock()
            .expect("resumed tool calls lock poisoned")
            .push(req);
    }
    // Go `backgroundEventMockRuntime` / `elicitationRequestMockRuntime`:
    // capture the handler App.Start registers so tests can drive the sink.
    fn on_background_event(&self, handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {
        *self
            .background_handler
            .lock()
            .expect("background handler lock poisoned") = handler;
    }
    fn on_elicitation_request(&self, handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {
        *self
            .elicitation_handler
            .lock()
            .expect("elicitation handler lock poisoned") = handler;
    }
    // Go `contextualEventsRuntime`: captures the origin-preserving sinks.
    fn on_background_event_with_context(&self, handler: Option<ContextSinkHandler>) {
        *self
            .background_ctx_handler
            .lock()
            .expect("background ctx handler lock poisoned") = handler;
    }
    fn on_elicitation_request_with_context(&self, handler: Option<ContextSinkHandler>) {
        *self
            .elicitation_ctx_handler
            .lock()
            .expect("elicitation ctx handler lock poisoned") = handler;
    }
    // Go `composedElicitationMockRuntime.MirrorsElicitationOnRunStream`:
    // the marker interface method (empty body in Go; the interface presence
    // IS the signal). False for every other mock — the base `mockRuntime`
    // and `remoteLikeMockRuntime` deliberately lack the marker.
    fn mirrors_elicitation_on_run_stream(&self) -> bool {
        self.mirrors_elicitation
    }
    fn is_remote_runtime(&self) -> bool {
        self.remote
    }
    fn current_agent_skills_toolset(
        &self,
    ) -> Option<Arc<ruagent_tools::builtin::skills::SkillsToolSet>> {
        self.skills.as_ref().map(|(st, _)| Arc::clone(st))
    }
    // Go `skillFakeRuntime.RunSkillFork`: records the call and (unless
    // `skipStop`) emits the fork's StreamStopped.
    async fn run_skill_fork_for_session(
        &self,
        _ctx: &Context,
        sess: &SharedSession,
        args: ruagent_tools::builtin::skills::RunSkillArgs,
        events: &EventSink,
    ) -> Result<ruagent_core::tools::ToolCallResult> {
        if self.skills.is_none() {
            return Err(ruagent_runtime::runtime::unsupported());
        }
        self.fork_calls.lock().unwrap().push((args.name, args.task));
        if !self.fork_skip_stop {
            let id = sess.read().unwrap().id.clone();
            events.emit(Event::stream_stopped(&id, "", "", None));
        }
        Ok(ruagent_core::tools::ToolCallResult::success("done"))
    }
    fn read_skill_content(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        name: &str,
    ) -> Result<String> {
        self.skills
            .as_ref()
            .and_then(|(_, bodies)| bodies.iter().find(|(n, _)| n == name))
            .map(|(_, body)| body.clone())
            .ok_or_else(|| ruagent_core::Error::Other(anyhow::anyhow!("skill not found")))
    }
    fn current_agent_thinking_levels(&self, _ctx: &Context) -> Option<Vec<Level>> {
        self.thinking.as_ref().map(|(levels, _)| levels.clone())
    }
    fn resolve_current_agent_thinking_levels(&self, _ctx: &Context) -> Option<Result<Vec<Level>>> {
        let (levels, err) = self.thinking.as_ref()?;
        Some(match err {
            Some(e) => Err(ruagent_core::Error::Other(anyhow::anyhow!(e.clone()))),
            None => Ok(levels.clone()),
        })
    }
    fn live_sessions(&self, _ctx: &Context, current: &SharedSession) -> Option<Vec<LiveSession>> {
        let live = self.live.as_ref()?;
        *live.last_current.lock().unwrap() = Some(Arc::clone(current));
        Some(live.rows.clone())
    }
    fn compact_live_session(
        &self,
        _ctx: &Context,
        session_id: &str,
        _additional_prompt: &str,
        events: EventSink,
    ) -> Option<Result<()>> {
        let live = self.live.as_ref()?;
        if let Some(e) = &live.compact_err {
            return Some(Err(ruagent_core::Error::Other(anyhow::anyhow!(e.clone()))));
        }
        *live.compacted_id.lock().unwrap() = session_id.to_string();
        events.emit(Event::session_compaction(
            session_id,
            "completed",
            "applied",
            "worker",
        ));
        Some(Ok(()))
    }
    fn can_resolve_generated_files(&self) -> bool {
        self.resolver.is_some()
    }
    async fn resolve_generated_file(
        &self,
        _ctx: &Context,
        file_ref: &GeneratedFileRef,
    ) -> Result<ResolvedGeneratedFile> {
        let Some((resolved, refs)) = &self.resolver else {
            return Err(ruagent_runtime::runtime::unsupported());
        };
        refs.lock().unwrap().push(file_ref.clone());
        Ok(resolved.clone())
    }
    // Go `cancelingElicitationRuntime.CancelElicitations`: counts the calls
    // (the base mockRuntime lacks the method; see the field's DEVIATION).
    fn cancel_elicitations(&self) {
        self.cancel_elicits.fetch_add(1, Ordering::SeqCst);
    }
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        // Go `firstOrEmpty`: the variadic id collapses to "" when absent.
        self.resumed
            .lock()
            .expect("resumed lock poisoned")
            .push((action, elicitation_id.unwrap_or_default().to_string()));
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::clone(&self.store)
    }
    async fn summarize(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        _additional_prompt: &str,
        events: &EventSink,
    ) {
        self.teardown_emit(ctx, sess, events).await;
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        sess: &SharedSession,
        title: &str,
    ) -> Result<()> {
        // Go's mock: `sess.SetTitle(title)` — the manual-title path is
        // asserted through the session (title + manual source + version
        // bump).
        sess.write()
            .expect("session lock poisoned")
            .set_title(title);
        Ok(())
    }
}

// Go: `var _ runtime.Runtime = (*mockRuntime)(nil)`.
#[allow(dead_code)]
fn _assert_runtime() -> Arc<dyn Runtime> {
    Arc::new(MockRuntime::new())
}
