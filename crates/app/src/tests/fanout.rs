//! Ports of docker-agent `pkg/app/fanout_test.go` (2 tests). Ledger:
//! `docs/port/app.md`.
//!
//! Go builds `App` from a struct literal and feeds the raw `events` channel;
//! the Rust ports construct through `App::new` and produce through
//! `send_event` (unstamped ctx → generation/operation 0, the identity Go's
//! unstamped messages carry). Subscriber channels become
//! [`BestEffortBuffer`]s inspected through the `snapshot` seam.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::Usage;
use ruagent_runtime::runtime::Event;

use crate::subscriber::{BestEffortBuffer, EventSubscriber};
use crate::tests::support::{new_app, wait_until};

/// Go `&eventSubscriber{ch: ch}` — a best-effort subscriber the test owns.
fn best_effort_subscriber(capacity: usize) -> Arc<BestEffortBuffer> {
    BestEffortBuffer::new(capacity)
}

fn register(app: &Arc<crate::app::App>, buffer: &Arc<BestEffortBuffer>) {
    app.registry.add(Arc::new(EventSubscriber {
        best_effort: Some(Arc::clone(buffer)),
        queue: None,
        prepare: None,
        prepare_generation: None,
        registered: None,
    }));
}

/// Go `TestFanOut_TurnBoundaryEventEvictsPendingDelta`: when a subscriber's
/// buffer is full, a turn-boundary event (which SSE consumers cannot recover
/// if lost) evicts the oldest pending message instead of being dropped.
#[test]
fn turn_boundary_event_evicts_pending_delta() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    // Go: throttleDuration: time.Millisecond
    app.throttle_duration_ms.store(1, Ordering::SeqCst);

    // A one-slot subscriber makes the overflow deterministic. The subscriber
    // never reads, standing in for a consumer that fell behind.
    let ch = best_effort_subscriber(1);
    register(&app, &ch);
    app.start_fanout();

    // Fill the subscriber's buffer with a droppable event.
    let filler = Event::token_usage("sess", "root", Usage::default());
    app.send_event(&ctx, filler);
    wait_until(|| ch.len() == 1, "the filler to reach the subscriber");

    // The turn-boundary event must displace the pending filler.
    let stopped = Event::stream_stopped("sess", "root", "normal", None);
    app.send_event(&ctx, stopped.clone());
    // Go: msg := <-ch; assert.Equal(t, stopped, msg, "the stream_stopped
    // event must survive the overflow")
    wait_until(
        || ch.snapshot() == vec![stopped.clone()],
        "the stream_stopped event to survive the overflow",
    );
    assert_eq!(ch.len(), 1);
}

/// Go `TestFanOut_DroppableEventIsDroppedOnOverflow`: for non-boundary
/// events, on overflow they are dropped, never evicting anything.
#[test]
fn droppable_event_is_dropped_on_overflow() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    app.throttle_duration_ms.store(1, Ordering::SeqCst);

    let ch = best_effort_subscriber(1);
    register(&app, &ch);
    // The witness is registered after ch, so once a message reaches it the
    // fan-out has already made its keep-or-drop decision for ch.
    let witness = best_effort_subscriber(16);
    register(&app, &witness);
    app.start_fanout();

    let first = Event::token_usage("sess", "root", Usage::default());
    app.send_event(&ctx, first.clone());
    wait_until(|| ch.len() == 1, "the first event to reach the subscriber");

    // A second droppable event overflows and is dropped; the first stays.
    let second = Event::token_usage("sess", "other", Usage::default());
    app.send_event(&ctx, second.clone());
    wait_until(
        || witness.len() == 2,
        "the witness to see both events (ch's decision is then final)",
    );

    // Go: msg := <-ch; assert.Equal(t, first, msg)
    assert_eq!(
        ch.snapshot(),
        vec![first.clone()],
        "the droppable event must not evict"
    );
    assert_eq!(witness.snapshot(), vec![first, second]);
}
