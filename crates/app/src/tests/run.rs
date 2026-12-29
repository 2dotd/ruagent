//! Ports of docker-agent `pkg/app/app_test.go`'s run/forward slice: the
//! stream-guard hold (#3590), the retry re-emission suppression, the #4136
//! stop synthesis across all three RunStream entry points, and the #3584
//! elicitation delivery (mirrored + unmirrored) across all three entry
//! points. Ledger: `docs/port/app.md`.
//!
//! Go's `synctest.Test` virtual time has no Rust equivalent: the ports use
//! real time with Go's own `collectUntilQuiet` quiet window and bounded
//! waits — ledger DEVIATIONS.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::{Event, Runtime};
use ruagent_runtime::session::{Message, SharedSession};
use tokio_util::sync::CancellationToken;

use crate::app::{App, Opt};
use crate::mock::MockRuntime;
use crate::stream_guard::StreamGuard;
use crate::tests::support::{new_app, test_session, wait_until};

/// Go `collectUntilQuietWindow`: how long [`collect_until_quiet`] waits for
/// a lull before deciding the producer is done.
const QUIET_WINDOW: Duration = Duration::from_millis(500);

/// Go `collectUntilQuiet`: drains the raw bus until no further event
/// arrives within [`QUIET_WINDOW`], returning everything collected in
/// order. The #4136 ports have no single sentinel event to stop on (a
/// synthesized StreamStopped looks just like a real one, and a sub-session
/// stop can arrive before it), so a fixed quiet window is the simplest way
/// to know the forward loop has finished.
fn collect_until_quiet(app: &App) -> Vec<Event> {
    let mut collected = Vec::new();
    loop {
        match app.bus_recv(QUIET_WINDOW) {
            Some(stamped) => collected.push(stamped.event),
            None => return collected,
        }
    }
}

/// Go `streamStoppedEvents`: every StreamStopped in `events`, in order.
fn stream_stops(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| matches!(e, Event::StreamStopped { .. }))
        .collect()
}

/// Go `countElicitationDeliveries`: drains until a StreamStopped (or a 2s
/// deadline) and returns how many elicitation requests were observed along
/// the way.
fn count_elicitation_deliveries(app: &App) -> usize {
    let mut n = 0;
    loop {
        match app.bus_recv(Duration::from_secs(2)) {
            Some(stamped) => {
                if matches!(stamped.event, Event::ElicitationRequest { .. }) {
                    n += 1;
                }
                if matches!(stamped.event, Event::StreamStopped { .. }) {
                    return n;
                }
            }
            None => return n,
        }
    }
}

/// Go `elicitationEntryPoint`: names one of App's three RunStream-forwarding
/// entry points and how to invoke it, so the coverage below drives all
/// three through one table instead of duplicating the drive/drain logic.
enum EntryPoint {
    Run,
    Retry,
    RunWithMessage,
}

impl EntryPoint {
    fn name(&self) -> &'static str {
        match self {
            EntryPoint::Run => "Run",
            EntryPoint::Retry => "Retry",
            EntryPoint::RunWithMessage => "RunWithMessage",
        }
    }

    /// Go `elicitationEntryPoints`' invoke closures.
    fn invoke(&self, app: &Arc<App>, ctx: &Context) {
        match self {
            EntryPoint::Run => app.run(ctx, "hello", &[]),
            EntryPoint::Retry => app.retry(ctx),
            EntryPoint::RunWithMessage => app.run_with_message(ctx, Message::user("hello")),
        }
    }
}

/// Go `elicitationEntryPoints`: the three entry points every #4136/#3584
/// case is driven through.
fn entry_points() -> [EntryPoint; 3] {
    [
        EntryPoint::Run,
        EntryPoint::Retry,
        EntryPoint::RunWithMessage,
    ]
}

/// A session plus its id, for building scripts that must match the App's
/// root session (Go: `sess := session.New(); rt := &…{script: […sess.ID…]}`).
fn session_with_id() -> (SharedSession, String) {
    let sess = test_session();
    let sid = sess.read().expect("session lock poisoned").id.clone();
    (sess, sid)
}

/// Go's `sync.Mutex` + `TryLock` probe: the Rust `StreamGuard` trait has no
/// try-lock (blocking `lock`/`unlock` only, ledger DEVIATIONS in
/// `stream_guard.rs`), so a counting guard lets the test thread observe the
/// hold without probing the lock itself.
struct CountingGuard {
    locked: Arc<AtomicUsize>,
}

impl StreamGuard for CountingGuard {
    fn lock(&self) {
        self.locked.fetch_add(1, Ordering::SeqCst);
    }
    fn unlock(&self) {
        self.locked.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Go `TestApp_Run_HoldsStreamGuardForStreamDuration` — pins the #3590 fix:
/// Run must hold the WithStreamGuard lock for the entire direct RunStream
/// call, not just while scheduling it, so a concurrent
/// SessionManager.AddMessage/UpdateMessage/RunSession sharing the same lock
/// sees the attached stream as busy for as long as it is genuinely active.
#[test]
fn run_holds_stream_guard_for_stream_duration() {
    let ctx = Context::background();
    // Go: `release := make(chan struct{}); rt := &blockingRunStreamRuntime{release}`
    let release = CancellationToken::new();
    let rt = Arc::new(MockRuntime::blocking(release.clone()));
    let locked = Arc::new(AtomicUsize::new(0));
    let guard_impl = CountingGuard {
        locked: Arc::clone(&locked),
    };
    let guard: Arc<dyn StreamGuard> = Arc::new(guard_impl);
    let app = App::new(
        &ctx,
        rt,
        test_session(),
        vec![Opt::stream_guard(Arc::clone(&guard))],
    );

    app.run(&ctx, "hello", &[]);

    // Go: synctest.Wait(); require.True(t, isLocked(), "streamGuard should
    // be held while RunStream is active")
    wait_until(
        || locked.load(Ordering::SeqCst) == 1,
        "the streamGuard to be held while RunStream is active",
    );

    // Go: close(release)
    release.cancel();

    // Go: synctest.Wait(); require.False(t, isLocked(), "streamGuard should
    // be released once RunStream ends")
    wait_until(
        || locked.load(Ordering::SeqCst) == 0,
        "the streamGuard to be released once RunStream ends",
    );
}

/// Go `TestApp_AcquireStreamGuard_NoopWhenUnset` — a bare App with no
/// WithStreamGuard option (the common case: no attached SessionManager)
/// never blocks on a nil lock.
#[test]
fn acquire_stream_guard_noop_when_unset() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    let handle = app.acquire_stream_guard();
    // Go: require.NotPanics(t, release) — the no-op handle drops cleanly.
    assert!(handle.is_noop());
    drop(handle);
}

/// Go `TestApp_Retry_SuppressesReEmittedUserMessage`: RunStream re-emits a
/// UserMessageEvent for the session's trailing message BEFORE StreamStarted
/// (what LocalRuntime.runStreamLoop does when SendUserMessage is set); Retry
/// suppresses that pre-StreamStarted re-emission and keeps the genuine
/// mid-run (steered) message.
#[test]
fn retry_suppresses_re_emitted_user_message() {
    let ctx = Context::background();
    let (sess, sid) = session_with_id();
    // Go `retryMockRuntime`'s script: a pre-StreamStarted re-emission
    // (dropped), the start, a post-StreamStarted steer (kept), a stop.
    let script = vec![
        Event::user_message("hello", &sid, vec![], 0),
        Event::stream_started(&sid, "mock"),
        Event::user_message("steered", &sid, vec![], 1),
        Event::stream_stopped(&sid, "mock", "normal", None),
    ];
    let app = App::new(
        &ctx,
        Arc::new(MockRuntime::scripted(script, None)),
        sess,
        Vec::<Opt>::new(),
    );

    app.retry(&ctx);

    let collected = collect_until_quiet(&app);
    let mut user_messages = Vec::new();
    let mut saw_stream_started = false;
    let mut saw_stream_stopped = false;
    for event in &collected {
        match event {
            Event::UserMessage { message, .. } => user_messages.push(message.clone()),
            Event::StreamStarted { .. } => saw_stream_started = true,
            Event::StreamStopped { .. } => saw_stream_stopped = true,
            _ => {}
        }
    }
    // Go: assert.True(t, sawStreamStarted, "StreamStarted should be forwarded")
    assert!(saw_stream_started, "StreamStarted should be forwarded");
    // Go: assert.True(t, sawStreamStopped, ...) — the drain loop ran to it.
    assert!(saw_stream_stopped, "StreamStopped should be forwarded");
    // Go: assert.Equal(t, []string{"steered"}, userMessages, "only the
    // post-StreamStarted user message should be forwarded")
    assert_eq!(
        user_messages,
        vec!["steered".to_string()],
        "only the post-StreamStarted user message should be forwarded"
    );
}

/// Go `TestForwardRunStreamEvents_SynthesizesRootStreamStopped`, subtest
/// "no stop event: synthesizes exactly one, reason normal, as the last
/// event" (#4136 — TUI stuck on "Working…" after the stream ends): the
/// runtime documents the channel close, not receipt of StreamStopped, as
/// the terminal signal, and may drop the event under back-pressure.
#[test]
fn synthesizes_root_stream_stopped_when_channel_closes_without_one() {
    for ep in entry_points() {
        let ctx = Context::background();
        let (sess, sid) = session_with_id();
        let rt = MockRuntime::scripted(
            vec![
                Event::stream_started(&sid, "mock"),
                Event::agent_choice("mock", &sid, "partial content", ""),
            ],
            None,
        );
        let app = App::new(&ctx, Arc::new(rt), sess, Vec::<Opt>::new());

        ep.invoke(&app, &ctx);

        let collected = collect_until_quiet(&app);
        // Go: require.NotEmpty(t, collected, "the script's own events must
        // still be forwarded")
        assert!(
            !collected.is_empty(),
            "{}: the script's own events must still be forwarded",
            ep.name()
        );
        let stops = stream_stops(&collected);
        // Go: require.Len(t, stops, 1, "exactly one StreamStoppedEvent must
        // be synthesized")
        assert_eq!(
            stops.len(),
            1,
            "{}: exactly one StreamStoppedEvent must be synthesized",
            ep.name()
        );
        let Event::StreamStopped {
            session_id,
            reason,
            ctx: agent,
            ..
        } = stops[0]
        else {
            unreachable!("stream_stops filters for StreamStopped")
        };
        // Go: assert.Equal(t, sess.ID, stops[0].SessionID)
        assert_eq!(session_id, &sid);
        // Go: assert.Equal(t, "normal", stops[0].Reason)
        assert_eq!(reason, "normal");
        // Go: assert.Equal(t, "mock", stops[0].AgentName, "must fall back to
        // the last observed root-session agent name")
        assert_eq!(agent.agent_name, "mock");
        // Go: require.Same(t, tea.Msg(stops[0]), collected[len(collected)-1],
        // "the synthesized stop must be the last event forwarded")
        assert!(
            matches!(collected.last(), Some(Event::StreamStopped { .. })),
            "{}: the synthesized stop must be the last event forwarded",
            ep.name()
        );
    }
}

/// Go subtest "real root stop: no duplicate is synthesized".
#[test]
fn real_root_stop_is_not_duplicated() {
    for ep in entry_points() {
        let ctx = Context::background();
        let (sess, sid) = session_with_id();
        let rt = MockRuntime::scripted(
            vec![
                Event::stream_started(&sid, "mock"),
                Event::agent_choice("mock", &sid, "partial content", ""),
                Event::stream_stopped(&sid, "mock", "normal", None),
            ],
            None,
        );
        let app = App::new(&ctx, Arc::new(rt), sess, Vec::<Opt>::new());

        ep.invoke(&app, &ctx);

        let collected = collect_until_quiet(&app);
        let stops = stream_stops(&collected);
        // Go: require.Len(t, stops, 1, "the real StreamStoppedEvent must not
        // be duplicated")
        assert_eq!(
            stops.len(),
            1,
            "{}: the real StreamStoppedEvent must not be duplicated",
            ep.name()
        );
        let Event::StreamStopped {
            session_id, reason, ..
        } = stops[0]
        else {
            unreachable!("stream_stops filters for StreamStopped")
        };
        assert_eq!(session_id, &sid);
        assert_eq!(reason, "normal");
    }
}

/// Go subtest "sub-session stop only: root stop is still synthesized": a
/// sub-session (delegation/fork) stop leaves the root stream running, so the
/// root fallback must still fire.
#[test]
fn sub_session_stop_still_synthesizes_root_stop() {
    for ep in entry_points() {
        let ctx = Context::background();
        let (sess, sid) = session_with_id();
        const SUB_SESSION_ID: &str = "sub-session";
        let rt = MockRuntime::scripted(
            vec![
                Event::stream_started(&sid, "mock"),
                Event::stream_stopped(SUB_SESSION_ID, "worker", "normal", None),
            ],
            None,
        );
        let app = App::new(&ctx, Arc::new(rt), sess, Vec::<Opt>::new());

        ep.invoke(&app, &ctx);

        let collected = collect_until_quiet(&app);
        let stops = stream_stops(&collected);
        // Go: require.Len(t, stops, 2, "the sub-session stop must not satisfy
        // the root fallback")
        assert_eq!(
            stops.len(),
            2,
            "{}: the sub-session stop must not satisfy the root fallback",
            ep.name()
        );
        let Event::StreamStopped { session_id, .. } = stops[0] else {
            unreachable!("stream_stops filters for StreamStopped")
        };
        // Go: assert.Equal(t, subSessionID, stops[0].SessionID, "the
        // sub-session's own stop is forwarded first")
        assert_eq!(session_id, SUB_SESSION_ID);
        let Event::StreamStopped {
            session_id,
            reason,
            ctx: agent,
            ..
        } = stops[1]
        else {
            unreachable!("stream_stops filters for StreamStopped")
        };
        // Go: assert.Equal(t, sess.ID, stops[1].SessionID, "a root stop must
        // still be synthesized")
        assert_eq!(session_id, &sid);
        assert_eq!(reason, "normal");
        // Go: assert.Equal(t, "mock", stops[1].AgentName, "must use the root
        // StreamStarted's agent name, not the sub-session's")
        assert_eq!(agent.agent_name, "mock");
        // Go: require.Same(t, tea.Msg(stops[1]), collected[len(collected)-1],
        // "the synthesized root stop must be the last event forwarded")
        assert!(
            matches!(collected.last(), Some(Event::StreamStopped { .. })),
            "{}: the synthesized root stop must be the last event forwarded",
            ep.name()
        );
    }
}

/// Go subtest "ctx cancelled mid-stream: synthesized with reason canceled":
/// the mock cancels ctx after pushing the script and before closing the
/// channel, without the channel ever carrying a StreamStopped.
#[test]
fn cancelled_stream_synthesizes_canceled_stop() {
    for ep in entry_points() {
        let ctx = Context::background();
        let (sess, sid) = session_with_id();
        // Go: `cancelAfterScript: cancel` — fires between the last event and
        // the close (Esc mid-stream).
        let rt = MockRuntime::scripted(
            vec![
                Event::stream_started(&sid, "mock"),
                Event::agent_choice("mock", &sid, "partial content", ""),
            ],
            Some(ctx.cancel.clone()),
        );
        // Go builds a raw `&App{}` (nil eventsDone): the bus must not share
        // the run ctx that the mock cancels.
        let app = App::new(
            &Context::background(),
            Arc::new(rt),
            sess,
            Vec::<Opt>::new(),
        );

        ep.invoke(&app, &ctx);

        let collected = collect_until_quiet(&app);
        let stops = stream_stops(&collected);
        // Go: require.Len(t, stops, 1, "exactly one StreamStoppedEvent must
        // be synthesized")
        assert_eq!(
            stops.len(),
            1,
            "{}: exactly one StreamStoppedEvent must be synthesized",
            ep.name()
        );
        let Event::StreamStopped {
            session_id, reason, ..
        } = stops[0]
        else {
            unreachable!("stream_stops filters for StreamStopped")
        };
        assert_eq!(session_id, &sid);
        // Go: assert.Equal(t, "canceled", stops[0].Reason)
        assert_eq!(reason, "canceled");
    }
}

/// Go subtest "root error event: synthesized with reason error".
#[test]
fn root_error_synthesizes_error_stop() {
    for ep in entry_points() {
        let ctx = Context::background();
        let (sess, sid) = session_with_id();
        // Go: `runtime.ErrorForSession(sess.ID, "boom")` =
        // ErrorWithCodeForSession(sess.ID, "", "boom").
        let rt = MockRuntime::scripted(
            vec![
                Event::stream_started(&sid, "mock"),
                Event::error_for_session(&sid, "", "boom"),
            ],
            None,
        );
        let app = App::new(&ctx, Arc::new(rt), sess, Vec::<Opt>::new());

        ep.invoke(&app, &ctx);

        let collected = collect_until_quiet(&app);
        let stops = stream_stops(&collected);
        // Go: require.Len(t, stops, 1, "exactly one StreamStoppedEvent must
        // be synthesized")
        assert_eq!(
            stops.len(),
            1,
            "{}: exactly one StreamStoppedEvent must be synthesized",
            ep.name()
        );
        let Event::StreamStopped {
            session_id,
            reason,
            ctx: agent,
            ..
        } = stops[0]
        else {
            unreachable!("stream_stops filters for StreamStopped")
        };
        assert_eq!(session_id, &sid);
        // Go: assert.Equal(t, "error", stops[0].Reason)
        assert_eq!(reason, "error");
        // Go: assert.Equal(t, "mock", stops[0].AgentName)
        assert_eq!(agent.agent_name, "mock");
    }
}

/// Go `remoteLikeMockRuntime`'s script: the sink is a no-op and every
/// elicitation arrives ONLY as an ElicitationRequest on the RunStream
/// channel. (Go's `ElicitationRequest(…, sess.ID, …, "mock")` carries the
/// session id; the Rust variant has no session_id field yet — ledger
/// PENDING — and `bus::session_id_of` treats it as root-scoped, matching
/// Go's root-session request.)
fn remote_like_script(sid: &str) -> Vec<Event> {
    vec![
        Event::stream_started(sid, "mock"),
        Event::ElicitationRequest {
            ctx: AgentContext::new("mock"),
            message: "need input".into(),
            mode: "form".into(),
            schema: None,
            url: String::new(),
            elicitation_id: "eid-1".into(),
            server_elicitation_id: String::new(),
        },
        Event::stream_stopped(sid, "mock", "normal", None),
    ]
}

/// Go `TestElicitationDeliveryAcrossEntryPoints`, "unmirrored runtime still
/// delivers once" case (#3584 review): a runtime whose OnElicitationRequest
/// sink is a no-op delivers elicitations ONLY via RunStream, so that copy is
/// the sole delivery and must reach the bus unfiltered.
#[test]
fn unmirrored_elicitation_is_delivered_across_entry_points() {
    for ep in entry_points() {
        let ctx = Context::background();
        let (sess, sid) = session_with_id();
        let rt = MockRuntime::scripted(remote_like_script(&sid), None);
        let app = App::new(&ctx, Arc::new(rt), sess, Vec::<Opt>::new());
        // Go: app.Start(t.Context()) — registers the sink (a no-op here).
        app.start(&ctx);

        ep.invoke(&app, &ctx);

        // Go: assert.Equal(t, 1, countElicitationDeliveries(t, events), "an
        // unmirrored/remote-shaped runtime's elicitation must still reach the
        // app via RunStream")
        assert_eq!(
            count_elicitation_deliveries(&app),
            1,
            "{}: an unmirrored/remote-shaped runtime's elicitation must still reach the app via RunStream",
            ep.name()
        );
        // Go: defer cancel() — also stops the bus-owner thread Start spawned.
        ctx.cancel.cancel();
    }
}

/// Go `TestElicitationDeliveryAcrossEntryPoints`, "mirrored runtime delivers
/// exactly once" case (#3584): a LocalRuntime-shaped runtime delivers the
/// request through Start's sink AND best-effort-mirrors it onto RunStream;
/// the forward loop must skip the mirror copy so exactly one dialog opens.
/// DEVIATION (ledger): Go builds `&App{}` directly; the port uses
/// `App::new` + `bus_recv` (the same observation point), and Go's
/// `composedElicitationMockRuntime` becomes `MockRuntime::composed_elicitation`
/// (the mock-collapse deviation).
#[test]
fn mirrored_elicitation_is_delivered_once_across_entry_points() {
    for ep in entry_points() {
        let ctx = Context::background();
        let (sess, sid) = session_with_id();
        // Go: rt := &composedElicitationMockRuntime{} — its RunStream pushes
        // StreamStarted → ElicitationRequest (sink + mirror) → StreamStopped,
        // the same wire sequence as the remote-like script.
        let rt = Arc::new(MockRuntime::composed_elicitation(remote_like_script(&sid)));
        let runtime: Arc<dyn Runtime> = rt.clone();
        let app = App::new(&ctx, runtime, sess, Vec::<Opt>::new());
        app.start(&ctx);
        // Go: require.NotNil(t, rt.handler, "Start must register the
        // OnElicitationRequest handler")
        assert!(
            rt.elicitation_handler().is_some(),
            "{}: Start must register the OnElicitationRequest handler",
            ep.name()
        );

        ep.invoke(&app, &ctx);

        // Go: assert.Equal(t, 1, countElicitationDeliveries(t, events),
        // "a mirrored/local-shaped runtime's foreground elicitation must open
        // exactly one dialog")
        assert_eq!(
            count_elicitation_deliveries(&app),
            1,
            "{}: a mirrored/local-shaped runtime's foreground elicitation must open exactly one dialog",
            ep.name()
        );
        // Go: defer cancel() — also stops the bus-owner thread Start spawned.
        ctx.cancel.cancel();
    }
}

/// Go `TestReview_RemoteRuntimeElicitationIsStillDelivered` (Run entry):
/// a remote/no-sink runtime's RunStream elicitation still reaches the app.
#[test]
fn review_remote_runtime_elicitation_is_still_delivered() {
    let ctx = Context::background();
    let (sess, sid) = session_with_id();
    let rt = MockRuntime::scripted(remote_like_script(&sid), None).remote();
    let app = App::new(
        &Context::background(),
        Arc::new(rt),
        sess,
        Vec::<Opt>::new(),
    );
    app.start(&ctx);
    let run_ctx = ctx.child();
    app.run(&run_ctx, "hello", &[]);
    assert_eq!(
        count_elicitation_deliveries(&app),
        1,
        "a remote/no-sink runtime's elicitation must still reach the app via RunStream"
    );
    ctx.cancel.cancel();
}

/// Go `TestReview_ForegroundElicitationIsNotDeliveredTwice` (Run entry).
#[test]
fn review_foreground_elicitation_is_not_delivered_twice() {
    let ctx = Context::background();
    let (sess, sid) = session_with_id();
    let rt = Arc::new(MockRuntime::composed_elicitation(remote_like_script(&sid)));
    let runtime: Arc<dyn Runtime> = rt.clone();
    let app = App::new(&Context::background(), runtime, sess, Vec::<Opt>::new());
    app.start(&ctx);
    assert!(
        rt.elicitation_handler().is_some(),
        "Start must register the OnElicitationRequest handler"
    );
    let run_ctx = ctx.child();
    app.run(&run_ctx, "hello", &[]);
    assert_eq!(
        count_elicitation_deliveries(&app),
        1,
        "a single foreground elicitation must open exactly one dialog"
    );
    ctx.cancel.cancel();
}

/// Go `TestApp_IsRemoteRuntime_ConcreteClassification`, adapted: the
/// concrete `LocalRuntime` / `remote.Runtime` types live in crates the app
/// cannot import here, so marker-shaped mocks stand in.
#[test]
fn app_is_remote_runtime_classification() {
    let ctx = Context::background();
    let local = App::new(
        &ctx,
        Arc::new(MockRuntime::new()),
        test_session(),
        Vec::<Opt>::new(),
    );
    let remote = App::new(
        &ctx,
        Arc::new(MockRuntime::new().remote()),
        test_session(),
        Vec::<Opt>::new(),
    );
    assert!(!local.is_remote_runtime());
    assert!(remote.is_remote_runtime());
}
