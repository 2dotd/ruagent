//! Port of docker-agent `pkg/app/event_lifecycle_test.go`. Go's synctest
//! quiescence becomes `wait_until` polling + bounded joins (ledger
//! DEVIATIONS).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::time::Duration;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::Event;
use tokio_util::sync::CancellationToken;

use super::support::{new_app, test_session, wait_until, WAIT};
use crate::app::{App, Opt};
use crate::mock::MockRuntime;

const EVENT_BUFFER_SIZE: usize = 128;

fn session_title(id: &str, title: &str) -> Event {
    Event::SessionTitle {
        ctx: ruagent_runtime::runtime::event::AgentContext::new(""),
        session_id: id.into(),
        title: title.into(),
        version: 0,
        source: String::new(),
    }
}

fn session_id(app: &App) -> String {
    app.session()
        .read()
        .expect("session lock poisoned")
        .id
        .clone()
}

fn wait_flag(flag: &AtomicBool, what: &str) {
    wait_until(|| flag.load(Ordering::SeqCst), what);
}

/// Go `TestEventBusOwnerCancellation` (both subtests).
#[test]
fn event_bus_owner_cancellation() {
    for subscribe_first in [false, true] {
        let name = if subscribe_first {
            "subscribe first"
        } else {
            "start first"
        };
        let test_ctx = Context::background();
        let app = new_app(&test_ctx);
        let owner = test_ctx.child();
        if !subscribe_first {
            app.start(&owner);
        }
        let subscriber_done = Arc::new(AtomicBool::new(false));
        {
            let app = Arc::clone(&app);
            let done = Arc::clone(&subscriber_done);
            let ctx = test_ctx.clone();
            std::thread::spawn(move || {
                app.subscribe_with(&ctx, |_| {});
                done.store(true, Ordering::SeqCst);
            });
        }
        wait_until(|| app.registry.len() == 1, "the subscriber to register");
        if subscribe_first {
            app.start(&owner);
        }
        let sid = session_id(&app);
        app.send_event(&test_ctx, session_title(&sid, "before close"));

        owner.cancel.cancel();
        wait_flag(
            &subscriber_done,
            &format!("{name}: retired App still has an active subscriber"),
        );
        assert!(app.registry.is_empty(), "{name}");

        // Detached final events must not block after the bus has stopped.
        let (tx, rx) = std_mpsc::channel();
        {
            let app = Arc::clone(&app);
            let detached = owner.without_cancel();
            std::thread::spawn(move || {
                for _ in 0..=EVENT_BUFFER_SIZE {
                    app.send_event(
                        &detached,
                        Event::stream_stopped(&sid, "root", "canceled", None),
                    );
                }
                let _ = tx.send(());
            });
        }
        rx.recv_timeout(WAIT)
            .unwrap_or_else(|_| panic!("{name}: detached producer blocked on a stopped bus"));
    }
}

/// Go `TestEventBusSurvivesSubscriberCancellation`.
#[test]
fn event_bus_survives_subscriber_cancellation() {
    let test_ctx = Context::background();
    let owner = test_ctx.child();
    let app = new_app(&test_ctx);
    app.start(&owner);

    let sub_ctx = test_ctx.child();
    {
        let app = Arc::clone(&app);
        let ctx = sub_ctx.clone();
        std::thread::spawn(move || app.subscribe_with(&ctx, |_| {}));
    }
    wait_until(
        || app.registry.len() == 1,
        "the first subscriber to register",
    );
    sub_ctx.cancel.cancel();
    wait_until(
        || app.registry.is_empty(),
        "the first subscriber to unregister",
    );

    let (tx, rx) = std_mpsc::sync_channel::<Event>(1);
    {
        let app = Arc::clone(&app);
        let ctx = test_ctx.clone();
        std::thread::spawn(move || {
            app.subscribe_with(&ctx, move |event| {
                let _ = tx.try_send(event);
            })
        });
    }
    wait_until(
        || app.registry.len() == 1,
        "the second subscriber to register",
    );
    let want = session_title(&session_id(&app), "reconnected");
    app.send_event(&test_ctx, want.clone());
    let got = rx
        .recv_timeout(WAIT)
        .expect("the first subscriber must not own the shared event bus");
    assert_eq!(got, want);
    owner.cancel.cancel();
}

/// Go `TestEventBusCancellationUnblocksProducer`.
#[test]
fn event_bus_cancellation_unblocks_producer() {
    let ctx = Context::background().child();
    let app = new_app(&ctx);
    let sid = session_id(&app);
    // Go fills `a.events` directly; no subscriber means no fan-out drains it.
    for _ in 0..EVENT_BUFFER_SIZE {
        app.send_event(&ctx, session_title(&sid, "full"));
    }
    assert_eq!(app.bus_pending(), EVENT_BUFFER_SIZE);

    let done = Arc::new(AtomicBool::new(false));
    {
        let app = Arc::clone(&app);
        let done = Arc::clone(&done);
        let detached = ctx.without_cancel();
        std::thread::spawn(move || {
            app.send_event(
                &detached,
                Event::stream_stopped(&sid, "root", "canceled", None),
            );
            done.store(true, Ordering::SeqCst);
        });
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        !done.load(Ordering::SeqCst),
        "fixture: the producer must block on the full bus"
    );
    ctx.cancel.cancel();
    wait_flag(&done, "a detached producer is blocked on the retired bus");
}

/// Go `TestReplacementStartupDiscardsCanceledTail`.
#[test]
fn replacement_startup_discards_canceled_tail() {
    let started = CancellationToken::new();
    let drained = CancellationToken::new();
    let rt = MockRuntime::teardown_events(started.clone(), drained.clone());
    let test_ctx = Context::background();
    let app = App::new(&test_ctx, Arc::new(rt), test_session(), Vec::<Opt>::new());
    let ctx = test_ctx.child();
    app.re_emit_startup_info(&ctx);
    wait_until(|| started.is_cancelled(), "the startup producer to start");
    ctx.cancel.cancel();
    wait_until(
        || drained.is_cancelled(),
        "canceled startup producer was not drained",
    );
    // Let the pump consume the tail it was handed.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        app.bus_pending(),
        0,
        "canceled startup events must not reach the replacement page"
    );
}

/// Go `TestAppDrainsProducersAfterTeardown` (startup / replacement /
/// compaction subtests).
#[test]
fn app_drains_producers_after_teardown() {
    type Entry = (&'static str, fn(&Arc<App>, &Context));
    let entries: [Entry; 3] = [
        ("startup", |a, ctx| a.start(ctx)),
        ("replacement", |a, ctx| a.re_emit_startup_info(ctx)),
        ("compaction", |a, ctx| a.compact_session(ctx, "")),
    ];
    for (name, run) in entries {
        let started = CancellationToken::new();
        let drained = CancellationToken::new();
        let rt = MockRuntime::teardown_events(started.clone(), drained.clone());
        let ctx = Context::background().child();
        let app = App::new(&ctx, Arc::new(rt), test_session(), Vec::<Opt>::new());
        run(&app, &ctx);
        wait_until(
            || started.is_cancelled(),
            &format!("{name}: producer start"),
        );
        ctx.cancel.cancel();
        wait_until(
            || drained.is_cancelled(),
            &format!("{name}: App stopped draining before the runtime finished cleanup"),
        );
    }
}

/// Edge case beyond the Go suite: a compaction the runtime never reports
/// (hook veto) is closed with a synthesized `skipped` completion.
#[test]
fn compact_session_synthesizes_skipped_completion() {
    let test_ctx = Context::background();
    let app = new_app(&test_ctx);
    let sid = session_id(&app);
    let ctx = test_ctx.child();
    app.compact_session(&ctx, "");
    let stamped = app
        .bus_recv(WAIT)
        .expect("a synthesized compaction completion");
    let Event::SessionCompaction {
        session_id,
        status,
        outcome,
        ..
    } = &stamped.event
    else {
        panic!("expected SessionCompaction, got {:?}", stamped.event);
    };
    assert_eq!(session_id, &sid);
    assert_eq!(status, "completed");
    assert_eq!(outcome, "skipped");
    wait_until(
        || ctx.is_cancelled(),
        "compaction to cancel its ctx when done",
    );
}
