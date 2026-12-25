//! Ports of docker-agent `pkg/app/reliable_subscriber_test.go` (4 tests)
//! against the minimal-slice App (bus + fan-out + subscriptions). Ledger:
//! `docs/port/app.md`.
//!
//! Go's `testing/synctest` has no Rust equivalent: these use real time with
//! bounded waits and deterministic seams (per-event witness sync, `Gate`,
//! `wait_until`) — ledger DEVIATIONS.

use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Usage};
use ruagent_runtime::runtime::Event;
use ruagent_runtime::session::{Session, SharedSession};
use tokio_util::sync::CancellationToken;

use crate::app::{App, Opt};
use crate::mock::MockRuntime;
use crate::subscriber::{SubscribeOptions, SUBSCRIBER_BUFFER_SIZE, TICK};

/// Bound for every real-time wait (Go's synctest is virtual; these are the
/// largest latencies the tests can legitimately see: one 50ms throttle
/// window plus thread scheduling).
const WAIT: Duration = Duration::from_secs(30);

fn test_session() -> SharedSession {
    Arc::new(RwLock::new(Session::new()))
}

fn new_app(ctx: &Context) -> Arc<App> {
    App::new(ctx, Arc::new(MockRuntime::new()), test_session(), Vec::<Opt>::new())
}

/// Go `runtime.SessionTitle(...)` — no constructor landed in the runtime
/// crate yet, so tests build the variant directly.
fn session_title_event(session_id: &str, title: &str) -> Event {
    Event::SessionTitle {
        ctx: AgentContext::new("root"),
        session_id: session_id.into(),
        title: title.into(),
        version: 0,
        source: String::new(),
    }
}

/// The mapped stand-in for Go's `delivery{generation, msg}` wrapper:
/// rewrites a SessionTitle's title so the queue provably holds the mapped
/// value, not the original.
fn mapped_title(event: &Event) -> Event {
    let Event::SessionTitle {
        session_id,
        title,
        version,
        source,
        ..
    } = event
    else {
        panic!("mapper test only maps SessionTitle events");
    };
    Event::SessionTitle {
        ctx: AgentContext::new("root"),
        session_id: session_id.clone(),
        title: format!("mapped:{title}"),
        version: *version,
        source: source.clone(),
    }
}

/// Stands in for Go's `resume`/`release` channels: a Sync gate the handler
/// blocks on until the test opens it. (`std::sync::mpsc::Receiver` is
/// `!Sync`, so it cannot enter the handler closure; Go's `select` on channel
/// close + ctx.Done becomes a flag + cancel-token poll.)
struct Gate {
    mu: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            mu: Mutex::new(false),
            cv: Condvar::new(),
        })
    }

    /// Go `close(resume)` / `close(release)`: once open, every wait passes.
    fn open(&self) {
        *self.mu.lock().expect("gate mutex poisoned") = true;
        self.cv.notify_all();
    }

    /// Blocks until opened or `cancel` fires (Go `select { case <-resume:
    /// case <-ctx.Done(): return }`).
    fn wait(&self, cancel: &CancellationToken) {
        let mut opened = self.mu.lock().expect("gate mutex poisoned");
        while !*opened {
            if cancel.is_cancelled() {
                return;
            }
            opened = self.cv
                .wait_timeout(opened, TICK)
                .expect("condvar wait poisoned")
                .0;
        }
    }
}

/// Real-time stand-in for `synctest.Wait()` quiescence: polls `cond` until
/// true or [`WAIT`] elapses.
fn wait_until(cond: impl Fn() -> bool, what: &str) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("timed out waiting for {what}");
}

/// Go `TestReliableSubscriberRetainsFinalResponseWhenStalled`: the reliable
/// queue buffers without limit while its callback is blocked, so the final
/// response and stream-stopped survive a stalled TUI; the best-effort
/// witness must still see every event in order.
#[test]
fn retains_final_response_when_stalled() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    let gate = Gate::new();
    let (rel_tx, rel_rx) = mpsc::channel::<Event>();
    let (wit_tx, wit_rx) = mpsc::channel::<Event>();

    // Go: go a.SubscribeReliable(ctx, handler blocked on resume)
    let reliable_app = Arc::clone(&app);
    let reliable_ctx = ctx.clone();
    let reliable_gate = Arc::clone(&gate);
    let reliable_cancel = ctx.cancel.clone();
    std::thread::spawn(move || {
        reliable_app.subscribe_reliable(
            &reliable_ctx,
            move |event| {
                reliable_gate.wait(&reliable_cancel);
                if reliable_cancel.is_cancelled() {
                    return;
                }
                let _ = rel_tx.send(event);
            },
            SubscribeOptions::new(),
        );
    });

    // Go: go a.SubscribeWith(ctx, witness)
    let witness_app = Arc::clone(&app);
    let witness_ctx = ctx.clone();
    std::thread::spawn(move || {
        witness_app.subscribe_with(&witness_ctx, move |event| {
            let _ = wit_tx.send(event);
        });
    });

    let sid = app.session().read().expect("session lock").id.clone();
    let mut want = vec![Event::stream_started(&sid, "root")];
    for _ in 0..=SUBSCRIBER_BUFFER_SIZE {
        want.push(Event::token_usage(&sid, "root", Usage::default()));
    }
    want.push(Event::agent_choice_reasoning("root", &sid, "thinking", "answer"));
    want.push(Event::agent_choice("root", &sid, "FINAL-RESPONSE", "answer"));
    want.push(Event::stream_stopped(&sid, "root", "normal", None));

    for (i, event) in want.iter().enumerate() {
        app.send_event(&ctx, event.clone());
        // Go: synctest.Wait() after each send — the witness observes this
        // event before the next one is produced (order + no-loss proof).
        let got = wit_rx
            .recv_timeout(WAIT)
            .unwrap_or_else(|e| panic!("witness delivery {i}: {e}"));
        assert_eq!(&got, event, "witness delivery {i}");
    }
    // Go: require.Equal(t, want, witness, "a stalled TUI must not block
    // other subscribers") — covered per-delivery above.

    // Go: close(resume); synctest.Wait(); the reliable callback drains.
    gate.open();
    for (i, event) in want.iter().enumerate() {
        let got = rel_rx
            .recv_timeout(WAIT)
            .unwrap_or_else(|e| panic!("reliable delivery {i}: {e}"));
        assert_eq!(&got, event, "delivery {i} must preserve event order");
    }
    // Go: require.Len(t, received, len(want)).
    assert!(
        rel_rx.try_recv().is_err(),
        "reliable subscriber must deliver exactly the produced events"
    );
}

/// Shared body of Go `TestReliableSubscriberCancellationReleasesBlockedQueue`
/// (`cancelOwner` = false → "subscriber", true → "owner" subtests):
/// cancellation unregisters the subscription and discards the queue without
/// waiting for the blocked callback, and a closed queue retains nothing.
fn run_cancellation_releases_blocked_queue(cancel_owner: bool) {
    let ctx = Context::background();
    let app = new_app(&ctx);
    // Go: a.Start(ctx)
    app.start(&ctx);
    let sub_ctx = Context::background();
    let release = Gate::new();

    let sub_app = Arc::clone(&app);
    let sub_ctx_owned = sub_ctx.clone();
    let release_gate = Arc::clone(&release);
    let sub_cancel = sub_ctx.cancel.clone();
    std::thread::spawn(move || {
        sub_app.subscribe_reliable(
            &sub_ctx_owned,
            move |_event| {
                // Go: func(tea.Msg) { <-release } — blocked until the test
                // closes release at the end.
                release_gate.wait(&sub_cancel);
            },
            SubscribeOptions::new(),
        );
    });

    // Go: synctest.Wait(); require.Len(t, a.subs, 1)
    wait_until(
        || app.registry.len() == 1,
        "the subscription to register before producing events",
    );
    let queue = app
        .registry
        .snapshot()
        .remove(0)
        .queue
        .clone()
        .expect("reliable subscriber carries a queue");
    let sid = app.session().read().expect("session lock").id.clone();

    // Go: for range subscriberBufferSize + 2 { sendEvent(SessionTitle) }
    for _ in 0..=SUBSCRIBER_BUFFER_SIZE + 1 {
        app.send_event(&ctx, session_title_event(&sid, "queued"));
    }
    // Go: synctest.Wait(); require.NotEmpty(t, queue.pending)
    wait_until(
        || queue.pending_len() > 0,
        "the queue to buffer past the blocked callback",
    );

    if cancel_owner {
        // Go: cancel() — Start's AfterFunc equivalent stops the shared bus.
        ctx.cancel.cancel();
    } else {
        sub_ctx.cancel.cancel();
    }
    // Go: synctest.Wait(); require.Empty(t, a.subs, "cleanup must not wait
    // for a blocked callback")
    wait_until(
        || app.registry.is_empty(),
        "cleanup to unregister without waiting for the blocked callback",
    );
    assert_eq!(queue.pending_len(), 0, "cleanup discards pending events");
    queue.push(session_title_event(&sid, "late"), 0);
    assert_eq!(
        queue.pending_len(),
        0,
        "retired fan-out snapshots cannot retain new events"
    );

    // Go: defer close(release) lets the blocked callback return; the
    // subscription thread then sees the closed queue and exits.
    release.open();
}

/// Go subtest "subscriber": the subscriber's own ctx cancellation releases
/// the blocked queue.
#[test]
fn cancellation_releases_blocked_queue_subscriber() {
    run_cancellation_releases_blocked_queue(false);
}

/// Go subtest "owner": cancelling the App owner (Start ctx) stops the
/// shared bus, which releases the blocked queue too.
#[test]
fn cancellation_releases_blocked_queue_owner() {
    run_cancellation_releases_blocked_queue(true);
}

/// Go `TestReliableSubscriberMapsBeforeBuffering`: the mapper runs on the
/// fan-out side BEFORE queueing, so the queue (and the callback) hold the
/// mapped values. Go records `delivery{generation, msg}` with a test-local
/// generation counter; Rust records the real producer generation (0 — no
/// retirement ran), ledger DEVIATIONS.
#[test]
fn maps_before_buffering() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    let gate = Gate::new();
    // Go: mapped := make(chan tea.Msg, 4)
    let (rec_tx, rec_rx) = mpsc::channel::<(u64, Event)>();
    let (rel_tx, rel_rx) = mpsc::channel::<Event>();

    let sub_app = Arc::clone(&app);
    let sub_ctx = ctx.clone();
    let sub_gate = Arc::clone(&gate);
    let sub_cancel = ctx.cancel.clone();
    let rec = rec_tx.clone();
    std::thread::spawn(move || {
        let opts = SubscribeOptions::new().with_generation_event_mapper(
            move |event, generation| {
                // Go: result := delivery{generation, msg}; mapped <- result; return result
                let _ = rec.send((generation, event.clone()));
                Some(mapped_title(&event))
            },
        );
        sub_app.subscribe_reliable(
            &sub_ctx,
            move |event| {
                sub_gate.wait(&sub_cancel);
                if sub_cancel.is_cancelled() {
                    return;
                }
                let _ = rel_tx.send(event);
            },
            opts,
        );
    });

    let sid = app.session().read().expect("session lock").id.clone();
    let first = session_title_event(&sid, "first");
    let second = session_title_event(&sid, "second");
    app.send_event(&ctx, first.clone());
    app.send_event(&ctx, second.clone());

    // Go: require.Equal(t, delivery{1, first}, <-mapped) etc.
    let (gen1, got1) = rec_rx.recv_timeout(WAIT).expect("first mapping");
    assert_eq!(got1, first, "mapper sees the original event");
    let (gen2, got2) = rec_rx.recv_timeout(WAIT).expect("second mapping");
    assert_eq!(got2, second, "mapper sees events in order");
    assert_eq!(
        gen1, gen2,
        "producer generation is stable without retirement"
    );

    let third = session_title_event(&sid, "replacement");
    app.send_event(&ctx, third.clone());
    let (_, got3) = rec_rx.recv_timeout(WAIT).expect("third mapping");
    assert_eq!(got3, third);

    gate.open();
    // Go: received == []tea.Msg{delivery{1, first}, delivery{1, second},
    // delivery{2, third}} — the queue holds the MAPPED values.
    for expected in [
        mapped_title(&first),
        mapped_title(&second),
        mapped_title(&third),
    ] {
        let got = rel_rx.recv_timeout(WAIT).expect("mapped delivery");
        assert_eq!(got, expected);
    }
    assert!(rel_rx.try_recv().is_err(), "no extra deliveries");
}

/// Go `TestReliableSubscriptionReadyPrecedesFirstProducedEvent`: the
/// `registered` hook fires after registration and before any delivery, so an
/// event produced after the hook is never missed.
#[test]
fn subscription_ready_precedes_first_produced_event() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    // Go: go a.SubscribeWith(ctx, func(tea.Msg) {})
    let with_app = Arc::clone(&app);
    let with_ctx = ctx.clone();
    std::thread::spawn(move || with_app.subscribe_with(&with_ctx, |_| {}));

    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (rel_tx, rel_rx) = mpsc::channel::<Event>();
    let rel_app = Arc::clone(&app);
    let rel_ctx = ctx.clone();
    std::thread::spawn(move || {
        let opts = SubscribeOptions::new().with_subscription_ready(move || {
            let _ = ready_tx.send(());
        });
        rel_app.subscribe_reliable(
            &rel_ctx,
            move |event| {
                let _ = rel_tx.send(event);
            },
            opts,
        );
    });

    ready_rx
        .recv_timeout(WAIT)
        .expect("subscription ready must fire");
    let sid = app.session().read().expect("session lock").id.clone();
    let want = Event::agent_choice("root", &sid, "FAST-FINAL-ANSWER", "answer");
    app.send_event(&ctx, want.clone());
    app.send_event(&ctx, Event::stream_stopped(&sid, "root", "normal", None));

    // Go: require.Len(t, received, 2); require.Same(t, want, received[0])
    let got = rel_rx.recv_timeout(WAIT).expect("first event");
    assert_eq!(got, want, "the first produced event must arrive intact");
    let got = rel_rx.recv_timeout(WAIT).expect("second event");
    assert_eq!(got.kind(), "stream_stopped");
    assert!(rel_rx.try_recv().is_err(), "exactly two events");
}