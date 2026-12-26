//! Ports of docker-agent `pkg/app/app_test.go`'s Start-wiring slice
//! (`TestApp_Start_ForwardsBackgroundEvents`,
//! `TestApp_Start_ForwardsElicitationRequests`,
//! `TestApp_SendEvent_DeliversElicitationWithoutDedupe`,
//! `TestApp_ResumeElicitation_ForwardsID`) and
//! `session_lifecycle_test.go`'s `TestAppRunKeepsWorkScopedToOriginalSession`.
//! Ledger: `docs/port/app.md`.
//!
//! Not ported from `session_lifecycle_test.go` (blocked, ledger PENDING):
//! `TestAppBackgroundWorkSnapshotsSessionBeforeReplace`'s
//! `reEmitStartupInfo`/`RunSkillFork` entry points (the trait lacks
//! `RunSkillFork`; `ReplaceSession`'s startup re-emit is unported, so only
//! the `Start` entry could run and its two-session assertion would fail),
//! `TestAppRunDropsCanceledWorkWaitingForStreamGuard` (needs `NewSession`),
//! and `TestGenerateTitleKeepsOriginalSession` (title flow, PENDING #3).

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Usage};
use ruagent_runtime::runtime::{ElicitationAction, Event, Runtime};
use ruagent_runtime::session::Message;
use tokio_util::sync::CancellationToken;

use crate::app::{App, Opt};
use crate::mock::MockRuntime;
use crate::tests::support::{test_session, wait_until};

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
    let app = App::new(&ctx, Arc::new(MockRuntime::new()), test_session(), Vec::<Opt>::new());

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
    app.resume_elicitation(&ctx, ElicitationAction::Accept, serde_json::Map::new(), Some("eid-clear"))
        .expect("ResumeElicitation must forward without error");

    let resumed = rt.resumed_calls();
    // Go: require.Len(t, rt.resumedIDs, 1)
    assert_eq!(resumed.len(), 1);
    // Go: assert.Equal(t, "eid-clear", rt.resumedIDs[0]) +
    // assert.Equal(t, tools.ElicitationActionAccept, rt.resumedActions[0])
    assert_eq!(resumed[0], (ElicitationAction::Accept, "eid-clear".to_string()));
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
    let app = App::new(&ctx, Arc::new(rt), Arc::clone(&old_session), Vec::<Opt>::new());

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
        panic!("{name}: expected a StreamStoppedEvent, got {:?}", stamped.event);
    };
    assert_eq!(
        session_id, &old_id,
        "{name}: the stop must be scoped to the original session"
    );
    // Go: assert.Equal(t, 1, oldSession.MessageCount()) +
    // assert.Zero(t, newSession.MessageCount())
    assert_eq!(
        old_session.read().expect("session lock poisoned").messages.len(),
        1,
        "{name}: the run's message belongs to the original session"
    );
    assert_eq!(
        new_session.read().expect("session lock poisoned").messages.len(),
        0,
        "{name}: the replaced session must stay empty"
    );

    ctx.cancel.cancel();
}

#[test]
fn run_keeps_work_scoped_to_original_session() {
    // Go: {name: "Run", run: app.Run(ctx, cancel, "hello", nil)}
    run_keeps_work_scoped_case("Run", |app, ctx| app.run(ctx, "hello"));
    // Go: {name: "RunWithMessage", run: app.RunWithMessage(ctx, cancel,
    // session.UserMessage("hello"))}
    run_keeps_work_scoped_case("RunWithMessage", |app, ctx| {
        app.run_with_message(ctx, Message::user("hello"))
    });
}
