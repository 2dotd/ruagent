//! Ports of docker-agent `pkg/app/event_generation_test.go`. Ledger:
//! `docs/port/app.md`.
//!
//! All 7 cases ported. The two detached-callback cases drive the
//! origin-preserving sinks (`OnBackgroundEventWithContext` /
//! `OnElicitationRequestWithContext`) captured by `MockRuntime` (Go
//! `contextualEventsRuntime`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::event::Usage;
use ruagent_runtime::runtime::{ElicitationAction, Event};

use crate::app::{App, Opt};
use crate::mock::MockRuntime;
use crate::subscriber::SubscribeOptions;
use crate::tests::support::{new_app, test_session, wait_until, Gate};

/// A reliable subscription that records every delivered event into `got`
/// and signals `ready` after registration (Go's
/// `go a.SubscribeReliable(ctx, handler, WithSubscriptionReady(...))`).
fn spawn_reliable_subscriber(
    app: &Arc<App>,
    ctx: &Context,
    got: Arc<Mutex<Vec<Event>>>,
    ready: Arc<Gate>,
) {
    let sub_app = Arc::clone(app);
    let sub_ctx = ctx.clone();
    let sub_got = Arc::clone(&got);
    let sub_ready = Arc::clone(&ready);
    std::thread::spawn(move || {
        let opts = SubscribeOptions::new().with_subscription_ready(move || sub_ready.open());
        sub_app.subscribe_reliable(
            &sub_ctx,
            move |event| {
                sub_got.lock().expect("got lock poisoned").push(event);
            },
            opts,
        );
    });
}

/// Go `runtime.ElicitationRequest(...)` — the Rust variant has no
/// session_id field yet (ledger PENDING), so the port builds it directly.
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

/// Go `TestReplacementDiscardsOldThrottledContentAndLateStop`: a replaced
/// conversation's buffered (throttled) text and a late stream-stop are both
/// discarded; only the new conversation's events survive.
#[test]
fn replacement_discards_old_throttled_content_and_late_stop() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    // Go relies on synctest to freeze the throttle window; the window is
    // lengthened so the old answer is provably still buffered when the
    // session is replaced (ledger DEVIATIONS).
    app.throttle_duration_ms.store(1000, Ordering::SeqCst);

    let got = Arc::new(Mutex::new(Vec::<Event>::new()));
    let ready = Gate::new();
    spawn_reliable_subscriber(&app, &ctx, Arc::clone(&got), Arc::clone(&ready));
    ready.wait(&ctx.cancel);

    let sid = app.session().read().expect("session lock").id.clone();
    let old_ctx = app.event_context(&ctx);
    app.send_event(
        &old_ctx,
        Event::agent_choice("root", &sid, "OLD-ANSWER", "old"),
    );
    // Go: synctest.Wait(); require.Empty(t, got, "fixture must leave text in
    // the throttle buffer")
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        got.lock().expect("got lock poisoned").is_empty(),
        "fixture must leave text in the throttle buffer"
    );

    app.replace_session(&ctx, test_session());
    app.send_event(
        &old_ctx.without_cancel(),
        Event::stream_stopped("old-session", "root", "canceled", None),
    );
    let want = Event::agent_choice("root", &sid, "NEW-ANSWER", "new");
    app.send_event(&ctx, want.clone());
    app.send_event(&ctx, Event::stream_stopped(&sid, "root", "normal", None));

    // Go: require.Len(t, got, 2); require.Same(t, want, got[0]);
    // require.Equal(t, "normal", got[1].(*runtime.StreamStoppedEvent).Reason)
    wait_until(
        || got.lock().expect("got lock poisoned").len() == 2,
        "both new-conversation events to arrive",
    );
    let got = got.lock().expect("got lock poisoned").clone();
    assert_eq!(
        got[0], want,
        "the late stop must not resurrect the old answer"
    );
    match &got[1] {
        Event::StreamStopped { reason, .. } => assert_eq!(reason, "normal"),
        other => panic!("expected stream_stopped, got {}", other.kind()),
    }
}

/// Go `TestRetireEventsDiscardsRawAndThrottledDeliveries`: retiring events
/// discards both raw and throttled deliveries of the old conversation; only
/// a marker produced afterwards survives.
#[test]
fn retire_events_discards_raw_and_throttled_deliveries() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    let sid = app.session().read().expect("session lock").id.clone();

    let old_ctx = app.event_context(&ctx);
    app.send_event(
        &old_ctx,
        Event::agent_choice("root", &sid, "RAW-OLD-ANSWER", "old"),
    );
    app.retire_events();

    let got = Arc::new(Mutex::new(Vec::<Event>::new()));
    let ready = Gate::new();
    spawn_reliable_subscriber(&app, &ctx, Arc::clone(&got), Arc::clone(&ready));
    ready.wait(&ctx.cancel);

    let marker = Event::stream_stopped(&sid, "root", "normal", None);
    app.send_event(&ctx, marker.clone());
    wait_until(
        || got.lock().expect("got lock poisoned").len() == 1,
        "the marker to arrive",
    );
    // Go: require.Equal(t, []tea.Msg{marker}, got)
    assert_eq!(got.lock().expect("got lock poisoned").clone(), vec![marker]);
}

/// Go `TestRoutingRetainsOriginWhenRetirementRacesMapping`: an event whose
/// mapping was in flight when retirement ran keeps its original generation,
/// so the final consumer rejects it.
#[test]
fn routing_retains_origin_when_retirement_races_mapping() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    let sid = app.session().read().expect("session lock").id.clone();

    let mapping = Gate::new();
    let resume = Gate::new();
    let ready = Gate::new();
    // Go's mapper returns delivery{generation, msg}; the Rust subscriber
    // callback only sees the Event, so the generation the mapper received is
    // recorded here (ledger DEVIATIONS).
    let recorded_generation = Arc::new(AtomicU64::new(u64::MAX));

    let got = Arc::new(Mutex::new(Vec::<Event>::new()));
    let sub_app = Arc::clone(&app);
    let sub_ctx = ctx.clone();
    let sub_ready = Arc::clone(&ready);
    let sub_got = Arc::clone(&got);
    let sub_mapping = Arc::clone(&mapping);
    let sub_resume = Arc::clone(&resume);
    let sub_cancel = ctx.cancel.clone();
    let sub_recorded = Arc::clone(&recorded_generation);
    std::thread::spawn(move || {
        let opts = SubscribeOptions::new()
            .with_subscription_ready(move || sub_ready.open())
            .with_generation_event_mapper(move |event, generation| {
                // Go: close(mapping); select { case <-resume: case <-ctx.Done(): }
                sub_mapping.open();
                sub_resume.wait(&sub_cancel);
                if sub_cancel.is_cancelled() {
                    return None;
                }
                sub_recorded.store(generation, Ordering::SeqCst);
                Some(event)
            });
        sub_app.subscribe_reliable(
            &sub_ctx,
            move |event| {
                sub_got.lock().expect("got lock poisoned").push(event);
            },
            opts,
        );
    });
    ready.wait(&ctx.cancel);

    app.send_event(&ctx, Event::stream_stopped(&sid, "root", "normal", None));
    // Go: <-mapping — the mapper is now blocked mid-flight.
    wait_until(|| mapping.is_open(), "the mapper to start");

    app.retire_events();
    // Go: close(resume)
    resume.open();

    // Go: require.Len(t, got, 1)
    wait_until(
        || got.lock().expect("got lock poisoned").len() == 1,
        "the raced delivery to arrive",
    );
    // Go: require.False(t, a.IsEventGeneration(got[0].(delivery).generation),
    // "the consumer must reject an event accepted just before retirement")
    assert!(
        !app.is_event_generation(recorded_generation.load(Ordering::SeqCst)),
        "the consumer must reject an event accepted just before retirement"
    );
}

/// Go `TestRetiredConversationElicitationIsCancelledNotDelivered`: a
/// elicitation raised by a retired conversation is answered with Cancel and
/// never reaches the bus; a fresh one is delivered untouched.
#[test]
fn retired_conversation_elicitation_is_cancelled_not_delivered() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    let app = App::new(&ctx, rt.clone(), test_session(), Vec::<Opt>::new());
    let old_ctx = app.event_context(&ctx);
    app.retire_events();

    app.send_event(&old_ctx, elicitation_request("late", "old", "worker"));
    // Go: require.Empty(t, events) — the retired request never enters the bus.
    assert_eq!(
        app.bus_pending(),
        0,
        "a retired elicitation must not reach the bus"
    );
    // Go: require.Equal(t, []string{"old"}, rt.resumedIDs);
    // require.Equal(t, []tools.ElicitationAction{tools.ElicitationActionCancel}, rt.resumedActions)
    assert_eq!(
        rt.resumed_calls(),
        vec![(ElicitationAction::Cancel, "old".to_string())]
    );

    app.send_event(
        &app.event_context(&ctx),
        elicitation_request("fresh", "new", "root"),
    );
    // Go: require.Len(t, events, 1)
    assert_eq!(
        app.bus_pending(),
        1,
        "a fresh elicitation must reach the bus"
    );
    // Go: require.Equal(t, []string{"old"}, rt.resumedIDs) — unchanged.
    assert_eq!(
        rt.resumed_calls().len(),
        1,
        "the fresh request must not be cancelled"
    );
}

/// Port of Go `TestRetireEventsCancelsPendingElicitations`
/// (event_generation_test.go:167): RetireEvents asks the runtime to cancel
/// every outstanding elicitation. DEVIATIONS (ledger): Go builds `&App{}`
/// directly and the counting mock is a separate type
/// (`cancelingElicitationRuntime`) because Go probes for the capability;
/// the Rust trait's default is a no-op and App calls unconditionally, so
/// the base `MockRuntime` counts (`cancel_elicit_count`).
#[test]
fn retire_events_cancels_pending_elicitations() {
    let ctx = Context::background();
    let rt = Arc::new(MockRuntime::new());
    // Go: a := &App{runtime: rt, events: make(chan tea.Msg, 16)}
    let app = App::new(&ctx, rt.clone(), test_session(), Vec::<Opt>::new());

    // Go: a.RetireEvents()
    app.retire_events();

    // Go: require.Equal(t, 1, rt.cancelAll)
    assert_eq!(
        rt.cancel_elicit_count(),
        1,
        "retire must cancel elicitations"
    );

    ctx.cancel.cancel();
}

/// Go `TestDetachedCallbacksKeepOriginAcrossReplacement`: detached callbacks
/// carrying a retired conversation's origin are dropped (background stop) or
/// cancelled (elicitation); only the current conversation's request arrives.
#[test]
fn detached_callbacks_keep_origin_across_replacement() {
    let ctx = Context::background().child();
    let rt = Arc::new(MockRuntime::new());
    let app = App::new(&ctx, rt.clone(), test_session(), Vec::<Opt>::new());
    app.start(&ctx);
    let got = Arc::new(Mutex::new(Vec::<Event>::new()));
    let ready = Gate::new();
    spawn_reliable_subscriber(&app, &ctx, Arc::clone(&got), Arc::clone(&ready));
    wait_until(|| ready.is_open(), "subscription ready");
    let background = rt
        .background_ctx_handler()
        .expect("contextual background sink");
    let elicitation = rt
        .elicitation_ctx_handler()
        .expect("contextual elicitation sink");

    let old = app.event_context(&ctx);
    app.replace_session(&ctx, test_session());
    background(
        &old,
        Event::stream_stopped("old-child", "root", "normal", None),
    );
    elicitation(&old, elicitation_request("OLD REQUEST", "old", "root"));
    let current = app.event_context(&ctx);
    let request = elicitation_request("CURRENT REQUEST", "new", "root");
    elicitation(&current, request.clone());

    wait_until(
        || !got.lock().expect("got lock poisoned").is_empty(),
        "the current request",
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(*got.lock().expect("got lock poisoned"), vec![request]);
    ctx.cancel.cancel();
}

/// Go `TestCanceledDetachedAccountingStillDeliversWithOriginalGeneration`:
/// a canceled origin still delivers (WithoutCancel) under its own
/// generation, until that generation is retired.
#[test]
fn canceled_detached_accounting_still_delivers_with_original_generation() {
    let ctx = Context::background().child();
    let rt = Arc::new(MockRuntime::new());
    let app = App::new(&ctx, rt.clone(), test_session(), Vec::<Opt>::new());
    app.start(&ctx);
    let got = Arc::new(Mutex::new(Vec::<Event>::new()));
    let ready = Gate::new();
    spawn_reliable_subscriber(&app, &ctx, Arc::clone(&got), Arc::clone(&ready));
    wait_until(|| ready.is_open(), "subscription ready");
    let background = rt
        .background_ctx_handler()
        .expect("contextual background sink");

    let origin = app.event_context(&ctx).child();
    origin.cancel.cancel();
    for _ in 0..100 {
        background(
            &origin,
            Event::token_usage("child", "root", Usage::default()),
        );
    }
    wait_until(
        || got.lock().expect("got lock poisoned").len() == 100,
        "all 100 accounting events",
    );
    app.retire_events();
    background(
        &origin,
        Event::token_usage("child", "root", Usage::default()),
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(got.lock().expect("got lock poisoned").len(), 100);
    ctx.cancel.cancel();
}
