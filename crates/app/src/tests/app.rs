//! Ports of docker-agent `pkg/app/app_test.go`'s Start-wiring slice
//! (`TestApp_Start_ForwardsBackgroundEvents`,
//! `TestApp_Start_ForwardsElicitationRequests`,
//! `TestApp_SendEvent_DeliversElicitationWithoutDedupe`,
//! `TestApp_ResumeElicitation_ForwardsID`), the NewSession/snapshots
//! slice (`TestApp_NewSession_PreservesSafetyPolicy`,
//! `TestApp_NewSession_PreservesPriorSafetyPolicy`,
//! `TestApp_UndoLastSnapshot*`,
//! `TestApp_SnapshotsEnabled_DoesNotRequireSession`),
//! `app_working_dir_test.go`'s `TestApp_NewSession_PreservesSessionOptions`,
//! `TestApp_UpdateSessionTitle` (1/3 subtests — the nil-session subtest is
//! skipped, the title-job subtest is PENDING #3)
//! plus edge cases (the NewSession re-emit wiring, the `RunBangCommand`
//! smoke test, the agent-tools/transcript/session-store delegation smokes)
//! and
//! `session_lifecycle_test.go`'s `TestAppRunKeepsWorkScopedToOriginalSession`
//! + `TestAppRunDropsCanceledWorkWaitingForStreamGuard`.
//!
//! Ledger: `docs/port/app.md`.
//!
//! Not ported (blocked, ledger PENDING):
//! `TestAppBackgroundWorkSnapshotsSessionBeforeReplace`'s `RunSkillFork`
//! entry (the trait lacks `RunSkillFork`),
//! `TestGenerateTitleKeepsOriginalSession` (title flow, PENDING #3).
//! `TestApp_WithRecallFlagsUserMessages` (app_test.go:793) is ported
//! PARTIALLY: the queue-entry recall assertions land 1:1, but the Run
//! part's `msgs[0].Message.Recall` assertion is blocked — `chat.Message`
//! has no `recall` field (PENDING #9).
//!
//! Deviations (ledger): Go's `TestApp_NewSession_WithNilSession` builds an
//! App with `session: nil`; the Rust session field is a non-nullable
//! `RwLock<SharedSession>`, so the nil path does not exist and the test is
//! skipped. Go's `stubSnapshotController` carries an `err` field no test
//! exercises (error wrapping is covered by `undo.rs`'s unit tests); the
//! Rust stub keeps `files`/`ok` only.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::Result;
use ruagent_hooks::builtins::{AutoInjector, SnapshotController, SnapshotInfo};
use ruagent_hooks::config::Config;
use ruagent_runtime::runtime::event::{AgentContext, Usage};
use ruagent_runtime::runtime::message_queue::with_recall;
use ruagent_runtime::runtime::{ElicitationAction, Event, Runtime};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Message, SafetyPolicy, Session, TitleSource};
use ruagent_runtime::sessiontitle::Source;
use ruagent_tui::messages::Attachment;
use tokio_util::sync::CancellationToken;

use crate::app::{App, Opt, TitleGeneratingError};
use crate::mock::MockRuntime;
use crate::stream_guard::StreamGuard;
use crate::tests::support::{new_app, test_session, wait_until};
use crate::undo::ERR_NOTHING_TO_UNDO;

/// Go's `time.After(2 * time.Second)` bounds on the forwarded-event waits.
const TWO_SECONDS: Duration = Duration::from_secs(2);

/// Go `runtime.ElicitationRequest("need input", "form", nil, "", "eid-1",
/// "", "sess-1", nil, "worker")`. The Rust variant carries no `session_id`
/// field yet (ledger PENDING), and `bus::session_id_of` treats it as
/// root-scoped — matching Go's root-session request.
fn elicitation_request(message: &str, elicitation_id: &str, agent: &str) -> Event {
    Event::ElicitationRequest {
        ctx: AgentContext::new(agent),
        message: message.into(),
        mode: "form".into(),
        schema: None,
        url: String::new(),
        elicitation_id: elicitation_id.into(),
        server_elicitation_id: String::new(),
    }
}

/// Go `TestApp_Start_ForwardsBackgroundEvents`: Start must register the
/// background-event handler, and events surfaced from detached background
/// work (token usage from background agent tasks) must reach the app's
/// event stream unchanged.
#[test]
fn start_forwards_background_events() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    // Go: app := &App{runtime: rt, ...} — the typed binding coerces to the
    // trait object while `rt` stays concrete for the handler accessor.
    let runtime: Arc<dyn Runtime> = rt.clone();
    let app = App::new(&ctx, runtime, test_session(), Vec::<Opt>::new());

    // Go: app.Start(t.Context())
    app.start(&ctx);

    // Go: require.NotNil(t, rt.handler, "Start must register the
    // background-event handler")
    let Some(handler) = rt.background_handler() else {
        panic!("Start must register the background-event handler");
    };

    // Go: runtime.NewTokenUsageEvent("bg-session", "worker",
    // &runtime.Usage{ContextLength: 150, ContextLimit: 1000})
    let usage = Event::token_usage(
        "bg-session",
        "worker",
        Usage {
            context_length: 150,
            context_limit: 1000,
            ..Usage::default()
        },
    );
    handler(usage.clone());

    // Go: select { case msg := <-events: ...; case <-time.After(2s): t.Fatal }
    let Some(stamped) = app.bus_recv(TWO_SECONDS) else {
        panic!("timed out waiting for the forwarded background event");
    };
    assert_eq!(
        stamped.event, usage,
        "the background event must reach the app's event stream unchanged"
    );

    // Go's t.Context() is torn down by synctest; cancelling stops the
    // bus-owner thread Start spawned.
    ctx.cancel.cancel();
}

/// Go `TestApp_Start_ForwardsElicitationRequests` verifies Start wires the
/// runtime's OnElicitationRequest sink into the app's event stream, so
/// background-job elicitations (which have no live channel of their own
/// reaching the TUI) are surfaced (#3584).
#[test]
fn start_forwards_elicitation_requests() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();
    let app = App::new(&ctx, runtime, test_session(), Vec::<Opt>::new());

    app.start(&ctx);

    // Go: require.NotNil(t, rt.handler, "Start must register the
    // OnElicitationRequest handler")
    let Some(handler) = rt.elicitation_handler() else {
        panic!("Start must register the OnElicitationRequest handler");
    };

    let ev = elicitation_request("need input", "eid-1", "worker");
    handler(ev.clone());

    let Some(stamped) = app.bus_recv(TWO_SECONDS) else {
        panic!("timed out waiting for the forwarded elicitation request");
    };
    assert_eq!(
        stamped.event, ev,
        "the elicitation request must reach the app's event stream unchanged"
    );

    ctx.cancel.cancel();
}

/// Go `TestApp_SendEvent_DeliversElicitationWithoutDedupe` pins the #3584
/// fix that removed the App-side ElicitationID dedupe: the runtime's
/// OnElicitationRequest sink is now the single, exactly-once delivery
/// point, so sendEvent must forward every event unconditionally — including
/// two distinct events that happen to share an ElicitationID, which a
/// stateful dedupe would have incorrectly collapsed.
#[test]
fn send_event_delivers_elicitation_without_dedupe() {
    let ctx = Context::background();
    // Go: app := &App{events: make(chan tea.Msg, 16)} — no Start, no
    // runtime interaction; the raw bus is the observation point.
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        test_session(),
        Vec::<Opt>::new(),
    );

    let ev = elicitation_request("need input", "eid-dup", "worker");
    app.send_event(&ctx, ev.clone());
    // Go: require.Len(t, events, 1, "the sink's single delivery must reach
    // the app's event stream")
    let Some(stamped) = app.bus_recv(TWO_SECONDS) else {
        panic!("the sink's single delivery must reach the app's event stream");
    };
    assert_eq!(stamped.event, ev);

    // A second event that happens to carry the same ElicitationID (e.g. a
    // canceled request's ID reused later) must still go through: nothing in
    // the App layer keys off ElicitationID any more.
    app.send_event(&ctx, ev.clone());
    let Some(stamped) = app.bus_recv(TWO_SECONDS) else {
        panic!("sendEvent must not drop a delivery based on ElicitationID");
    };
    assert_eq!(stamped.event, ev);
}

/// Go `TestApp_ResumeElicitation_ForwardsID` verifies ResumeElicitation
/// passes the elicitation ID through to the runtime unchanged. There is no
/// dedupe state to clear any more (#3584): the runtime's per-request waiter
/// registry is the sole source of truth for whether an ID is still
/// answerable.
#[test]
fn resume_elicitation_forwards_id() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();
    let app = App::new(&ctx, runtime, test_session(), Vec::<Opt>::new());

    // Go: require.NoError(t, app.ResumeElicitation(t.Context(),
    // tools.ElicitationActionAccept, nil, "eid-clear"))
    app.resume_elicitation(
        &ctx,
        ElicitationAction::Accept,
        serde_json::Map::new(),
        Some("eid-clear"),
    )
    .expect("ResumeElicitation must forward without error");

    let resumed = rt.resumed_calls();
    // Go: require.Len(t, rt.resumedIDs, 1)
    assert_eq!(resumed.len(), 1);
    // Go: assert.Equal(t, "eid-clear", rt.resumedIDs[0]) +
    // assert.Equal(t, tools.ElicitationActionAccept, rt.resumedActions[0])
    assert_eq!(
        resumed[0],
        (ElicitationAction::Accept, "eid-clear".to_string())
    );
}

#[test]
fn resume_forwards_to_runtime() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();
    let app = App::new(&ctx, runtime, test_session(), Vec::<Opt>::new());

    app.resume(ruagent_runtime::runtime::ResumeRequest::approve());
    app.resume(ruagent_runtime::runtime::ResumeRequest::reject("no"));

    assert_eq!(
        rt.resumed_tool_calls(),
        vec![
            ruagent_runtime::runtime::ResumeRequest::approve(),
            ruagent_runtime::runtime::ResumeRequest::reject("no"),
        ]
    );
}

/// Go `TestAppRunKeepsWorkScopedToOriginalSession`, one entry point: Run
/// and RunWithMessage must hand the session current at spawn time to the
/// background work — never re-read the field, which races with
/// ReplaceSession (#4229). The captured session takes the run's message and
/// the synthesized stop; the replaced session stays empty.
fn run_keeps_work_scoped_case(name: &str, invoke: impl Fn(&Arc<App>, &Context)) {
    let ctx = Context::background();
    let old_session = test_session();
    let old_id = old_session
        .read()
        .expect("session lock poisoned")
        .id
        .clone();
    // Go: rt := &sessionCaptureRuntime{started: make(chan *session.Session, 1),
    // release: make(chan struct{})}
    let release = CancellationToken::new();
    let (rt, captured) = MockRuntime::holding(release.clone());
    // Go builds a raw `&App{}` (nil eventsDone); ReplaceSession cancels the
    // run ctx, which must not stop the bus.
    let app = App::new(
        &Context::background(),
        Arc::new(rt),
        Arc::clone(&old_session),
        Vec::<Opt>::new(),
    );

    invoke(&app, &ctx);

    // Go: require.Same(t, oldSession, <-rt.started) — pointer identity.
    wait_until(
        || !captured.lock().expect("captured lock poisoned").is_empty(),
        "the runtime to receive the run's session",
    );
    {
        let captured = captured.lock().expect("captured lock poisoned");
        assert!(
            Arc::ptr_eq(&captured[0], &old_session),
            "{name}: background work must run against the session current when it was spawned"
        );
    }

    // Go: ReplaceSession right away (before the stream ends), then
    // close(rt.release).
    let new_session = test_session();
    app.replace_session(&ctx, Arc::clone(&new_session));
    release.cancel();

    // Go: event := unwrappedTestEvent(<-app.events); stop, ok :=
    // event.(*runtime.StreamStoppedEvent); require.True(t, ok). The stop is
    // the #4136 synthesis (the held channel closed without one); sendEvent
    // stamps generations but drops nothing, so it reaches the raw bus even
    // though the run's generation was retired by the replacement.
    let Some(stamped) = app.bus_recv(TWO_SECONDS) else {
        panic!("{name}: timed out waiting for the stream stop");
    };
    let Event::StreamStopped { session_id, .. } = &stamped.event else {
        panic!(
            "{name}: expected a StreamStoppedEvent, got {:?}",
            stamped.event
        );
    };
    assert_eq!(
        session_id, &old_id,
        "{name}: the stop must be scoped to the original session"
    );
    // Go: assert.Equal(t, 1, oldSession.MessageCount()) +
    // assert.Zero(t, newSession.MessageCount())
    assert_eq!(
        old_session
            .read()
            .expect("session lock poisoned")
            .messages
            .len(),
        1,
        "{name}: the run's message belongs to the original session"
    );
    assert_eq!(
        new_session
            .read()
            .expect("session lock poisoned")
            .messages
            .len(),
        0,
        "{name}: the replaced session must stay empty"
    );

    ctx.cancel.cancel();
}

#[test]
fn run_keeps_work_scoped_to_original_session() {
    // Go: {name: "Run", run: app.Run(ctx, cancel, "hello", nil)}
    run_keeps_work_scoped_case("Run", |app, ctx| app.run(ctx, "hello", &[]));
    // Go: {name: "RunWithMessage", run: app.RunWithMessage(ctx, cancel,
    // session.UserMessage("hello"))}
    run_keeps_work_scoped_case("RunWithMessage", |app, ctx| {
        app.run_with_message(ctx, Message::user("hello"))
    });
}

// --- NewSession slice (Go app.go NewSession / app_test.go) ----------------

/// Go `TestApp_NewSession_PreservesSafetyPolicy`: explicit strict/balanced
/// modes leave ToolsApproved=false, so preserving them across /new matters
/// or /new silently falls back to legacy behavior.
#[test]
fn new_session_preserves_safety_policy() {
    for policy in [SafetyPolicy::Strict, SafetyPolicy::Balanced] {
        let ctx = Context::background();
        let rt = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = rt.clone();

        let initial = Session::new().with_safety_policy(policy);
        assert_eq!(initial.get_safety_policy(), policy);

        let app = App::new(&ctx, runtime, initial.shared(), Vec::<Opt>::new());

        app.new_session();

        let sess = app.session();
        let sess = sess.read().expect("session lock poisoned");
        assert_eq!(
            sess.get_safety_policy(),
            policy,
            "NewSession should preserve the safety policy"
        );
        assert!(
            !sess.is_tools_approved(),
            "non-autonomous modes must not grant blanket approval"
        );
    }
}

/// Go `TestApp_NewSession_PreservesPriorSafetyPolicy`: an autonomous
/// escalation must keep its toggle-back destination across /new, or
/// toggling yolo off afterwards drops to the legacy default instead of the
/// mode the user escalated from.
#[test]
fn new_session_preserves_prior_safety_policy() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();

    let mut initial = Session::new().with_safety_policy(SafetyPolicy::Balanced);
    initial.toggle_yolo(); // escalate: autonomous with prior=balanced
    assert_eq!(initial.get_safety_policy(), SafetyPolicy::Autonomous);
    assert_eq!(initial.prior_safety_policy, SafetyPolicy::Balanced);

    let app = App::new(&ctx, runtime, initial.shared(), Vec::<Opt>::new());

    app.new_session();

    let sess = app.session();
    {
        let sess = sess.read().expect("session lock poisoned");
        assert_eq!(
            sess.get_safety_policy(),
            SafetyPolicy::Autonomous,
            "NewSession should preserve the escalated mode"
        );
        assert_eq!(
            sess.prior_safety_policy,
            SafetyPolicy::Balanced,
            "NewSession should preserve the toggle-back memory"
        );
    }

    // Go: the preserved memory must actually work — toggling off restores
    // balanced.
    sess.write().expect("session lock poisoned").toggle_yolo();
    assert_eq!(
        sess.read()
            .expect("session lock poisoned")
            .get_safety_policy(),
        SafetyPolicy::Balanced
    );
}

/// Go `TestApp_NewSession_PreservesSessionOptions`
/// (`app_working_dir_test.go`): /new preserves the user-controlled session
/// options (tools-approved, hidden tool results, working dir) and the
/// derived `AllowedDirectories` (`session.go:1408`, via the runtime's
/// `allowed_directories` — landed 2026-12-26, PENDING #11 closed).
#[test]
fn new_session_preserves_session_options() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();

    let mut initial = Session::new()
        .with_tools_approved(true)
        .with_working_dir("/work");
    // Go: session.WithHideToolResults(true) — no builder; the field is pub.
    initial.hide_tool_results = true;

    let app = App::new(&ctx, runtime, initial.shared(), Vec::<Opt>::new());

    app.new_session();

    let sess = app.session();
    let sess = sess.read().expect("session lock poisoned");
    assert!(sess.is_tools_approved());
    assert!(sess.hide_tool_results);
    assert_eq!(sess.working_dir, "/work");
    // Go: assert.Equal(t, []string{"/work"}, s.AllowedDirectories())
    assert_eq!(
        sess.allowed_directories(),
        vec!["/work".to_string()],
        "AllowedDirectories derives from the working dir"
    );
}

/// Go `reEmitStartupInfo` wiring: NewSession resets and re-emits startup
/// info through the runtime. Go's mock emits nothing but the call still
/// happens — observable through the mock's counter; the emit runs on the
/// pump thread, hence the wait.
#[test]
fn new_session_reemits_startup_info() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();
    let app = App::new(&ctx, runtime, test_session(), Vec::<Opt>::new());

    assert_eq!(rt.startup_emit_count(), 0);
    app.new_session();
    wait_until(
        || rt.startup_emit_count() > 0,
        "NewSession to re-emit startup info",
    );
}

// --- snapshots slice (Go undo.go / app_test.go) ---------------------------

/// Go `stubSnapshotController` (app_test.go): returns a fixed
/// `(files, ok, err)` tuple. The `err` field is dropped (ledger
/// DEVIATIONS — no Go test exercises it; error wrapping lives in
/// `undo.rs`'s unit tests).
struct StubSnapshotController {
    enabled: bool,
    files: usize,
    ok: bool,
}

#[async_trait]
impl SnapshotController for StubSnapshotController {
    fn enabled(&self) -> bool {
        self.enabled
    }
    async fn undo_last(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _cwd: &str,
    ) -> anyhow::Result<(usize, bool)> {
        Ok((self.files, self.ok))
    }
    fn list(&self, _session_id: &str) -> Vec<SnapshotInfo> {
        Vec::new()
    }
    async fn reset(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _cwd: &str,
        _keep: usize,
    ) -> anyhow::Result<(usize, bool)> {
        Ok((self.files, self.ok))
    }
}

impl AutoInjector for StubSnapshotController {
    fn auto_inject(&self, _cfg: &mut Config) {}
}

/// Go `TestApp_UndoLastSnapshot`.
#[test]
fn undo_last_snapshot() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();
    let controller: Arc<dyn SnapshotController> = Arc::new(StubSnapshotController {
        enabled: true,
        files: 2,
        ok: true,
    });
    let app = App::new(
        &ctx,
        runtime,
        test_session(),
        vec![Opt::snapshot_controller(controller)],
    );

    let result = app.undo_last_snapshot(&ctx).expect("undo should succeed");
    assert_eq!(result.restored_files, 2);
}

/// Go `TestApp_UndoLastSnapshot_NoSnapshot`.
#[test]
fn undo_last_snapshot_no_snapshot() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();
    let controller: Arc<dyn SnapshotController> = Arc::new(StubSnapshotController {
        enabled: true,
        files: 0,
        ok: false,
    });
    let app = App::new(
        &ctx,
        runtime,
        test_session(),
        vec![Opt::snapshot_controller(controller)],
    );

    let err = app.undo_last_snapshot(&ctx).unwrap_err();
    assert_eq!(err.to_string(), ERR_NOTHING_TO_UNDO);
}

/// Go `TestApp_UndoLastSnapshot_NoController`: without a
/// SnapshotController the App reports nothing to undo, so the same UI
/// affordance can light up regardless of which runtime the embedder
/// paired the App with.
#[test]
fn undo_last_snapshot_no_controller() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();
    let app = App::new(&ctx, runtime, test_session(), Vec::<Opt>::new());

    let err = app.undo_last_snapshot(&ctx).unwrap_err();
    assert_eq!(err.to_string(), ERR_NOTHING_TO_UNDO);
    assert!(!app.snapshots_enabled());
}

/// Go `TestApp_SnapshotsEnabled_DoesNotRequireSession`: SnapshotsEnabled
/// answers a controller-capability question; it must not silently return
/// false just because no session is attached. (The Rust session field is
/// non-nullable, so only the capability half is observable.)
#[test]
fn snapshots_enabled_does_not_require_session() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = rt.clone();
    let controller: Arc<dyn SnapshotController> = Arc::new(StubSnapshotController {
        enabled: true,
        files: 0,
        ok: false,
    });
    let app = App::new(
        &ctx,
        runtime,
        test_session(),
        vec![Opt::snapshot_controller(controller)],
    );

    assert!(app.snapshots_enabled());
}

// --- guard-drop slice (Go session_lifecycle_test.go) ----------------------

#[derive(Default)]
struct GuardState {
    locked: bool,
    released: bool,
    unlocked: bool,
}

/// Go `signalingLocker`: `Lock` closes `locked` then waits for `release`;
/// `Unlock` closes `unlocked`. Go channels become a condvar + flags; the
/// waits are deadline-bounded so a broken handshake fails the test instead
/// of hanging the suite (Go relies on synctest determinism).
struct SignalingGuard {
    state: Mutex<GuardState>,
    cv: Condvar,
}

impl SignalingGuard {
    fn new() -> Self {
        Self {
            state: Mutex::new(GuardState::default()),
            cv: Condvar::new(),
        }
    }

    fn wait_for(&self, what: &str, mut pick: impl FnMut(&mut GuardState) -> bool) {
        let deadline = Instant::now() + TWO_SECONDS;
        let mut state = self.state.lock().expect("guard state poisoned");
        while !pick(&mut state) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("timed out waiting for the guard to be {what}");
            }
            state = self
                .cv
                .wait_timeout(state, remaining)
                .expect("guard condvar poisoned")
                .0;
        }
    }

    /// Go `<-guard.locked` / `<-guard.unlocked`.
    fn wait_locked(&self) {
        self.wait_for("locked", |s| s.locked);
    }
    fn wait_unlocked(&self) {
        self.wait_for("unlocked", |s| s.unlocked);
    }

    /// Go `close(guard.release)`.
    fn release(&self) {
        let mut state = self.state.lock().expect("guard state poisoned");
        state.released = true;
        self.cv.notify_all();
    }
}

impl StreamGuard for SignalingGuard {
    fn lock(&self) {
        let mut state = self.state.lock().expect("guard state poisoned");
        state.locked = true;
        self.cv.notify_all();
        // Go `<-l.release`.
        let deadline = Instant::now() + TWO_SECONDS;
        while !state.released {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("timed out waiting for the guard release");
            }
            state = self
                .cv
                .wait_timeout(state, remaining)
                .expect("guard condvar poisoned")
                .0;
        }
    }

    fn unlock(&self) {
        let mut state = self.state.lock().expect("guard state poisoned");
        state.unlocked = true;
        self.cv.notify_all();
    }
}

/// Go `TestAppRunDropsCanceledWorkWaitingForStreamGuard`: work blocked on
/// the stream guard when NewSession cancels it must be dropped — no message
/// reaches either session and RunStream never starts.
fn run_drops_canceled_work_case(name: &str, run: impl Fn(Arc<App>, &Context)) {
    let ctx = Context::background();
    let release = CancellationToken::new();
    let (mock, captured) = MockRuntime::holding(release);
    let runtime: Arc<dyn Runtime> = Arc::new(mock);
    let guard = Arc::new(SignalingGuard::new());
    let guard_dyn: Arc<dyn StreamGuard> = guard.clone();
    let app = App::new(
        &ctx,
        runtime,
        test_session(),
        vec![Opt::stream_guard(guard_dyn)],
    );
    let old_session = app.session();

    run(Arc::clone(&app), &ctx);
    // Go: <-guard.locked
    guard.wait_locked();
    // Go: app.NewSession()
    app.new_session();
    // Go: close(guard.release); <-guard.unlocked
    guard.release();
    guard.wait_unlocked();

    // Go: assert.Zero(t, oldSession.MessageCount());
    // assert.Zero(t, app.Session().MessageCount()); assert.Empty(t, rt.started)
    assert_eq!(
        old_session
            .read()
            .expect("session lock poisoned")
            .messages
            .len(),
        0,
        "{name}: canceled work must not touch the original session"
    );
    assert_eq!(
        app.session()
            .read()
            .expect("session lock poisoned")
            .messages
            .len(),
        0,
        "{name}: the replacement session must stay empty"
    );
    assert!(
        captured.lock().expect("capture lock poisoned").is_empty(),
        "{name}: RunStream must never start for canceled work"
    );
}

#[test]
fn run_drops_canceled_work_waiting_for_stream_guard() {
    // Go: {name: "Run", run: app.Run(ctx, cancel, "hello", nil)}
    run_drops_canceled_work_case("Run", |app, ctx| app.run(ctx, "hello", &[]));
    // Go: {name: "RunWithMessage", run: app.RunWithMessage(ctx, cancel,
    // session.UserMessage("hello"))}
    run_drops_canceled_work_case("RunWithMessage", |app, ctx| {
        app.run_with_message(ctx, Message::user("hello"))
    });
}

// --- background-work scoping (Go session_lifecycle_test.go) ---------------

/// Go `TestAppBackgroundWorkSnapshotsSessionBeforeReplace`'s Start and
/// `reEmitStartupInfo` entries (the `RunSkillFork` entry is blocked — the
/// trait lacks it, ledger PENDING #2): every App entry point that hands
/// `a.session` to background work must give the runtime the session that
/// was current when it spawned; the field itself must not be re-read after
/// the handoff (#4229).
fn background_work_snapshots_session_case(name: &str, entry: impl Fn(Arc<App>, &Context)) {
    let ctx = Context::background();
    let release = CancellationToken::new();
    let (mock, captured) = MockRuntime::background_session_capture(release.clone());
    let runtime: Arc<dyn Runtime> = Arc::new(mock);
    let old_session = test_session();
    let app = App::new(&ctx, runtime, Arc::clone(&old_session), Vec::<Opt>::new());

    entry(Arc::clone(&app), &ctx);

    // Go: replace the session right away, before the background goroutine
    // has necessarily started running; ReplaceSession re-emits startup info
    // for the new session, so two sessions reach the runtime.
    let new_session = test_session();
    app.replace_session(&Context::background(), Arc::clone(&new_session));

    wait_until(
        || captured.lock().expect("capture lock poisoned").len() == 2,
        &format!("{name}: both sessions to reach the runtime"),
    );
    // Go: close(rt.release)
    release.cancel();

    // Go: assert.ElementsMatch(t, []*session.Session{oldSession, newSession},
    // ...{first, second}, "background work must run against the session
    // current when it was spawned")
    let captures = captured.lock().expect("capture lock poisoned");
    let old_ptr = Arc::as_ptr(&old_session) as usize;
    let new_ptr = Arc::as_ptr(&new_session) as usize;
    let ptrs: Vec<usize> = captures.iter().map(|s| Arc::as_ptr(s) as usize).collect();
    assert!(
        ptrs.contains(&old_ptr) && ptrs.contains(&new_ptr),
        "{name}: background work must run against the session current when it was spawned (got {ptrs:?}, want both {old_ptr:#x} and {new_ptr:#x})"
    );
}

#[test]
fn background_work_snapshots_session_before_replace() {
    // Go: {name: "Start", run: app.Start(ctx)}
    background_work_snapshots_session_case("Start", |app, ctx| app.start(ctx));
    // Go: {name: "reEmitStartupInfo", run: app.reEmitStartupInfo(ctx)}
    background_work_snapshots_session_case("reEmitStartupInfo", |app, ctx| {
        app.re_emit_startup_info(ctx)
    });
}

/// Edge-case smoke test (NOT a Go port — `RunBangCommand` has no
/// `pkg/app` test): exercises the spawned-command path end to end — a
/// started event carrying the command, streamed output chunks, and a
/// finished event with the accumulated output. `echo` exists on every
/// shell `detect_shell` finds.
#[test]
fn run_bang_command_streams_output() {
    let ctx = Context::background();
    let app = new_app(&ctx);

    // Go: commandID := a.RunBangCommand(ctx, "echo hello")
    let command_id = app.run_bang_command(&ctx, "echo hello");
    assert!(!command_id.is_empty(), "a non-empty command must get an ID");

    let mut outputs = String::new();
    let mut started = false;
    let mut finished = false;
    let deadline = Instant::now() + TWO_SECONDS;
    while !finished && Instant::now() < deadline {
        let Some(stamped) = app.bus_recv(Duration::from_millis(100)) else {
            continue;
        };
        if let Event::ShellOutput {
            command_id: id,
            command,
            output,
            done,
            ..
        } = stamped.event
        {
            if id != command_id {
                continue;
            }
            // Go: ShellCommandStarted carries the command; the finished
            // event carries it too (output events carry an empty command).
            started |= !command.is_empty();
            outputs.push_str(&output);
            finished = done;
        }
    }
    assert!(started, "the started event must carry the command");
    assert!(finished, "the finished event must arrive");
    assert!(
        outputs.contains("hello"),
        "the output must stream through (got {outputs:?})"
    );

    ctx.cancel.cancel();
}

/// Port of Go `TestApp_WithRecallFlagsUserMessages` (app_test.go:793),
/// fully 1:1: the Run path stamps the recall flag on the session message
/// (Go `msg.Message.Recall = runtime.IsRecall(ctx)`, app.go:655) and the
/// queue entries carry it end-to-end (steer `true`, follow-up `false`).
#[test]
fn app_with_recall_flags_user_messages() {
    let ctx = Context::background();
    let sess = test_session();
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        Arc::clone(&sess),
        Vec::<Opt>::new(),
    );

    // Go: ctx, cancel := context.WithCancel(runtime.WithRecall(t.Context(), true))
    let recall_ctx = with_recall(&ctx, true);
    // Go: app.Run(ctx, cancel, "job finished", nil); synctest.Wait()
    app.run(&recall_ctx, "job finished", &[]);
    wait_until(
        || {
            sess.read()
                .expect("session lock poisoned")
                .get_all_messages()
                .len()
                == 1
        },
        "the run thread to add the user message",
    );
    // Go: require.Len(t, msgs, 1); assert.True(t, msgs[0].Message.Recall)
    let msgs = sess
        .read()
        .expect("session lock poisoned")
        .get_all_messages();
    assert_eq!(msgs.len(), 1, "Run must add exactly one user message");
    assert!(
        msgs[0].message.recall,
        "Run must stamp the recall flag from the ctx"
    );

    // Go: steered, err := app.QueueSteerMessage(runtime.WithRecall(t.Context(), true), "job finished", nil)
    let steered = app
        .queue_steering_message(&with_recall(&ctx, true), "job finished", &[])
        .expect("steer must accept the recall ctx");
    assert!(steered.recall, "the steer entry must carry the recall flag");

    // Go: typed, err := app.QueueFollowUpMessage(runtime.WithRecall(t.Context(), false), "typed", nil)
    let typed = app
        .queue_follow_up_message(&with_recall(&ctx, false), "typed", &[])
        .expect("follow-up must accept the plain ctx");
    assert!(
        !typed.recall,
        "the follow-up entry must not carry the recall flag"
    );

    // Go: defer cancel()
    ctx.cancel.cancel();
}

/// Edge case (not a Go port): Run with a file attachment resolves the file
/// into the message's multi_content and records the path on the session —
/// the same attachment contract as the queue path, driven through the Run
/// entry point.
#[test]
fn run_with_file_attachment_records_path_and_multicontent() {
    let ctx = Context::background();
    let sess = test_session();
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        Arc::clone(&sess),
        Vec::<Opt>::new(),
    );
    let dir = tempfile::tempdir().expect("temp dir");
    let note = dir.path().join("note.txt");
    std::fs::write(&note, "attached content").expect("write note.txt");
    let note_path = note.to_str().expect("UTF-8").to_string();
    let attachment = Attachment {
        file_path: note_path.clone(),
        ..Default::default()
    };
    app.run(&ctx, "hello", &[attachment]);
    wait_until(
        || {
            sess.read()
                .expect("session lock poisoned")
                .get_all_messages()
                .len()
                == 1
        },
        "the run thread to add the attached user message",
    );
    let msgs = sess
        .read()
        .expect("session lock poisoned")
        .get_all_messages();
    assert!(
        !msgs[0].message.multi_content.is_empty(),
        "the attached message must carry multi_content"
    );
    // The text part carries the message plus the inlined file content
    // (read_file_for_inline wraps it in an <attached_file> tag).
    let text = &msgs[0].message.multi_content[0].text;
    assert!(
        text.starts_with("hello"),
        "the text part must start with the message"
    );
    assert!(
        text.contains("attached content"),
        "the text part must carry the inlined file content"
    );
    assert_eq!(
        sess.read()
            .expect("session lock poisoned")
            .attached_files_snapshot(),
        vec![note_path],
        "Run must record the attached file path on the session"
    );
    ctx.cancel.cancel();
}

/// Edge case (not a Go port — Go's `mockRuntime` has no pause state):
/// pause→resume→pause round trips through `App::toggle_pause` with a
/// flipping mock (`MockRuntime::pause_flipping`).
#[test]
fn toggle_pause_round_trip() {
    let ctx = Context::background();
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new().pause_flipping()),
        test_session(),
        Vec::<Opt>::new(),
    );
    // First toggle pauses, second resumes, third pauses again.
    assert_eq!(app.toggle_pause(), (true, true));
    assert_eq!(app.toggle_pause(), (false, true));
    assert_eq!(app.toggle_pause(), (true, true));
    ctx.cancel.cancel();
}

/// Edge case: toggling while idle (no `run` ever started) returns the
/// runtime's state as-is — the base mock reports unpaused + supported; a
/// runtime returning Go's `runtime.ErrUnsupported` collapses to
/// `(false, false)` (as does any other error — no logger seam, ledger
/// DEVIATIONS).
#[test]
fn toggle_pause_while_idle() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    assert_eq!(app.toggle_pause(), (false, true));
    // Toggle again while still idle — no run interference.
    assert_eq!(app.toggle_pause(), (false, true));

    let unsupported = App::new(
        &ctx,
        Arc::new(MockRuntime::new().pause_unsupported()),
        test_session(),
        Vec::<Opt>::new(),
    );
    assert_eq!(unsupported.toggle_pause(), (false, false));
    ctx.cancel.cancel();
}

/// Edge case (not a Go port — `RunBangCommand` has no `pkg/app` test): a
/// command exiting non-zero carries Go's `cmd.Run()` `*exec.ExitError`
/// text ("exit status N") on the finished event.
#[test]
fn run_bang_command_reports_nonzero_exit() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    // Go: commandID := a.RunBangCommand(ctx, "exit 3") — `sh -c "exit 3"`
    // exits with code 3 and no output.
    let command_id = app.run_bang_command(&ctx, "exit 3");
    assert!(!command_id.is_empty(), "a non-empty command must get an ID");

    let mut error: Option<String> = None;
    let mut output = String::new();
    let mut finished = false;
    let deadline = Instant::now() + TWO_SECONDS;
    while !finished && Instant::now() < deadline {
        let Some(stamped) = app.bus_recv(Duration::from_millis(100)) else {
            continue;
        };
        if let Event::ShellOutput {
            command_id: id,
            output: chunk,
            error: err,
            done,
            ..
        } = stamped.event
        {
            if id != command_id {
                continue;
            }
            output.push_str(&chunk);
            if !err.is_empty() {
                error = Some(err);
            }
            finished = done;
        }
    }
    assert!(finished, "the finished event must arrive");
    assert!(
        output.is_empty(),
        "a failing command must not produce output (got {output:?})"
    );
    assert_eq!(
        error.as_deref(),
        Some("exit status 3"),
        "the finished event must carry Go's ExitError text"
    );
    ctx.cancel.cancel();
}

/// Edge case (not a Go port): a whitespace-only command trims to empty —
/// Go emits `ShellOutput("Error: empty command")` (done, empty command
/// ID) and returns "".
#[test]
fn run_bang_command_empty_command() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    // Go: commandID := a.RunBangCommand(ctx, "   ") → ""
    let command_id = app.run_bang_command(&ctx, "   ");
    assert!(command_id.is_empty(), "an empty command must return \"\"");

    let mut found = false;
    let deadline = Instant::now() + TWO_SECONDS;
    while !found && Instant::now() < deadline {
        let Some(stamped) = app.bus_recv(Duration::from_millis(100)) else {
            continue;
        };
        if let Event::ShellOutput {
            command_id: id,
            output,
            done,
            ..
        } = stamped.event
        {
            found = done && id.is_empty() && output == "Error: empty command";
        }
    }
    assert!(
        found,
        "the empty-command error event must arrive on the bus"
    );
    ctx.cancel.cancel();
}

/// Port of Go `TestApp_UpdateSessionTitle`'s "updates title in session"
/// subtest (app_test.go:516). The other two subtests do not port:
/// "returns error when no session" builds an App with `session: nil`
/// (non-nullable session field — DEVIATIONS, same as
/// `TestApp_NewSession_WithNilSession`); "supersedes in-flight auto title
/// generation" needs `startTitleJob` (title flow, PENDING #3).
///
/// Edge additions beyond the Go assertions: the versioned event carries the
/// session ID, the bumped title version, and the manual source.
#[test]
fn app_update_session_title() {
    let ctx = Context::background();
    let sess = test_session();
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        Arc::clone(&sess),
        Vec::<Opt>::new(),
    );

    // Go: err := app.UpdateSessionTitle(ctx, "New Title")
    app.update_session_title(&ctx, "New Title")
        .expect("the title update must succeed");

    // Go: assert.Equal(t, "New Title", sess.Title)
    assert_eq!(
        sess.read().expect("session lock poisoned").title_snapshot(),
        "New Title"
    );

    // Go: event := <-events; titleEvent, ok := event.(*runtime.SessionTitleEvent)
    // Go: assert.Equal(t, "New Title", titleEvent.Title)
    let mut title_event = None;
    let deadline = Instant::now() + TWO_SECONDS;
    while title_event.is_none() && Instant::now() < deadline {
        let Some(stamped) = app.bus_recv(Duration::from_millis(100)) else {
            continue;
        };
        if let Event::SessionTitle {
            title,
            session_id,
            version,
            source,
            ..
        } = stamped.event
        {
            title_event = Some((title, session_id, version, source));
        }
    }
    let (title, session_id, version, source) =
        title_event.expect("the SessionTitle event must be emitted");
    assert_eq!(title, "New Title");
    // Edge: SessionTitleVersioned carries the session ID + versioned state.
    assert_eq!(
        session_id,
        sess.read().expect("session lock poisoned").id,
        "the event must carry the session ID"
    );
    assert_eq!(version, 1, "SetTitle bumps the title version");
    assert_eq!(source, "manual", "a manual title carries the manual source");

    ctx.cancel.cancel();
}

/// Edge-case smoke test (NOT a Go port — the Go mocks are no-ops and no
/// `pkg/app` test exercises these surfaces): the agent-tools delegates
/// forward to the runtime and pass its results through.
#[test]
fn agent_tool_surfaces_delegate() {
    let ctx = Context::background();
    let app = new_app(&ctx);

    // Go: app.SwitchAgent("worker") → runtime.SetCurrentAgent(a.ctx(), "worker")
    app.switch_agent("worker")
        .expect("the mock accepts the switch");
    // Go: app.CurrentAgentTools(ctx)
    let tools = app
        .current_agent_tools(&ctx)
        .expect("the mock returns no tools");
    assert!(tools.is_empty(), "the mock runtime has no tools");
    // Go: app.CurrentAgentToolsetStatuses()
    assert!(
        app.current_agent_toolset_statuses().is_empty(),
        "the trait default reports no toolset statuses"
    );
    // Go: app.RestartToolset(ctx, "shell")
    app.restart_toolset(&ctx, "shell")
        .expect("the mock accepts the restart");
    // Go: app.refreshAgentInfo(ctx) — no-op emit; just must not panic.
    app.refresh_agent_info(&ctx);

    ctx.cancel.cancel();
}

/// Edge-case smoke test (NOT a Go port): `PlainTextTranscript` renders the
/// session's messages and `SessionStore` hands out the runtime's store.
#[test]
fn plain_text_transcript_and_session_store() {
    let ctx = Context::background();
    let sess = test_session();
    sess.write()
        .expect("session lock poisoned")
        .add_message(Message::user("hello transcript"));
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new().with_store(Arc::clone(&store))),
        Arc::clone(&sess),
        Vec::<Opt>::new(),
    );

    // Go: transcript.PlainText(a.session)
    let transcript = app.plain_text_transcript();
    assert!(
        transcript.contains("hello transcript"),
        "the transcript must carry the user message (got {transcript:?})"
    );
    assert!(
        transcript.contains("## User"),
        "the transcript renders the role"
    );

    // Go: a.runtime.SessionStore()
    assert!(
        Arc::ptr_eq(&app.session_store(), &store),
        "the App must hand out the runtime's store"
    );

    ctx.cancel.cancel();
}

/// A generator that must never run: the tests below start or supersede the
/// job before generation can happen (Go uses `recordingTitleGenerator` for
/// the app_test.go error paths).
struct NeverTitleGenerator;

#[async_trait]
impl Source for NeverTitleGenerator {
    async fn generate(&self, _ctx: &Context, _id: &str, _messages: &[String]) -> Result<String> {
        unreachable!("the job must be superseded or refused before generating")
    }
}

/// Port of Go `TestApp_UpdateSessionTitle`'s "supersedes in-flight auto
/// title generation" subtest (app_test.go:550): a successful manual title
/// cancels and removes the in-flight job. DEVIATION (ledger): Go's sibling
/// "no session" subtest builds `&App{session: nil}` — unreachable in Rust
/// (the session field is non-nullable), skipped as in the other ports.
#[test]
fn app_update_session_title_supersedes_in_flight_title_job() {
    let ctx = Context::background();
    let sess = test_session();
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        Arc::clone(&sess),
        vec![Opt::with_title_generator(Arc::new(NeverTitleGenerator))],
    );
    // Go: _, job := app.startTitleJob(ctx, sess, true, false)
    //     require.NotNil(t, job)
    let (_job_ctx, job) = app
        .start_title_job(&ctx, &sess, true, false)
        .expect("the job must start");
    // Go: err := app.UpdateSessionTitle(ctx, "New Title")
    //     require.NoError(t, err)
    app.update_session_title(&ctx, "New Title")
        .expect("the title update must succeed");
    // Go: assert.Equal(t, "New Title", sess.TitleSnapshot())
    assert_eq!(
        sess.read().expect("session lock poisoned").title_snapshot(),
        "New Title"
    );
    // Go: assert.Equal(t, session.TitleSourceManual, sess.TitleState().Source)
    assert_eq!(
        sess.read()
            .expect("session lock poisoned")
            .title_state()
            .source,
        TitleSource::Manual
    );
    // Go: assert.False(t, app.IsTitleGenerating())
    assert!(!app.is_title_generating());
    // Edge (not in Go): the superseded job's cancel fired.
    assert!(
        job.cancel.is_cancelled(),
        "the superseded job must be cancelled"
    );
}

/// Port of Go `TestApp_RegenerateSessionTitle` (app_test.go:706):
/// regeneration is refused without a generator ("title regeneration not
/// available") and while a job is in flight (ErrTitleGenerating).
/// DEVIATION (ledger): Go's "no session" subtest builds
/// `&App{session: nil}` — unreachable in Rust (the session field is
/// non-nullable), skipped as in the other ports.
#[test]
fn app_regenerate_session_title() {
    let ctx = Context::background();
    // Go: t.Run("returns error when no title generator is available", ...)
    let sess = test_session();
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        Arc::clone(&sess),
        Vec::<Opt>::new(),
    );
    let err = app
        .regenerate_session_title(&ctx)
        .expect_err("without a generator, regeneration must be refused");
    assert!(
        err.to_string().contains("title regeneration not available"),
        "unexpected error: {err}"
    );
    // Go: t.Run("returns ErrTitleGenerating when already generating", ...)
    let generating_sess = test_session();
    let generating_app = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        Arc::clone(&generating_sess),
        vec![Opt::with_title_generator(Arc::new(NeverTitleGenerator))],
    );
    // Go: _, job := app.startTitleJob(ctx, sess, true, true)
    //     require.NotNil(t, job)
    let (_job_ctx, _job) = generating_app
        .start_title_job(&ctx, &generating_sess, true, true)
        .expect("the job must start");
    // Go: err := app.RegenerateSessionTitle(ctx)
    //     require.ErrorIs(t, err, ErrTitleGenerating)
    let err = generating_app
        .regenerate_session_title(&ctx)
        .expect_err("a job already in flight must refuse regeneration");
    assert!(
        err.downcast_ref::<TitleGeneratingError>().is_some(),
        "regenerate must fail with ErrTitleGenerating (got {err})"
    );
}
