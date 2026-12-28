//! Tests for [`super`] (`usage.rs`).
//!
//! Ports the pure `Session`-level tests from docker-agent
//! `pkg/acp/usage_test.go`. Pending with the agent + session layer (see
//! docs/port/acp.md):
//! - the `runAgent`/`fakeRuntime`/`captureWriter` wire halves of
//!   `TestUsageAggregatesSessionsWithoutReplacingRootContext`,
//!   `TestUsageUnknownAndInvalidSnapshots`, and
//!   `TestUsageAccountingSurvivesCancellationAndSendFailure`;
//! - the `acp.Agent`/`Prompt` tests `TestUsageCommandUsesAggregateForTextAndUpdate`
//!   (`/usage`), `TestUsageCompactKeepsAccountingAfterError` (`/compact`);
//! - `TestUsageRealRuntimeDelegation` and
//!   `TestUsageBackgroundRuntimeRecordsWithoutClientIO` (real runtime,
//!   sqlite store, background agent tool);
//! - `TestUsageEvaluatorSnapshotReplacesRatherThanAdds`: the runtime port
//!   defers `session.Evaluation` items, so the evaluator-cost snapshot has
//!   no source.
//!
//! The nil-`Usage` event of the Go fixtures is unrepresentable (module
//! docs deviation); "shared runtime events must not be mutated" is
//! structural in Rust (`record_usage` takes `&Event` and clones).

use std::sync::Mutex;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_runtime::session::{Item, Message};

use super::*;

/// Go `usageEvent` (usage_test.go:31).
fn usage_event(sid: &str, agent: &str, used: i64, limit: i64, cost: f64) -> Event {
    Event::token_usage(
        sid,
        agent,
        Usage {
            context_length: used,
            context_limit: limit,
            cost,
            ..Default::default()
        },
    )
}

/// Go `addUsageCost` (usage_test.go:110).
fn add_usage_cost(sess: &mut Session, cost: f64) {
    sess.add_message(Message {
        message: ChatMessage {
            role: MessageRole::Assistant,
            cost,
            ..Default::default()
        },
        ..Default::default()
    });
}

/// Go `assert.InDelta(..., 1e-9)`.
fn assert_close(want: f64, got: f64) {
    assert!((want - got).abs() < 1e-9, "want {want}, got {got}");
}

/// Go `assert.InDelta(..., 0)` / exact equality on integral floats.
#[allow(clippy::float_cmp)]
fn assert_exact(want: f64, got: f64) {
    assert_eq!(want, got, "want {want}, got {got}");
}

/// Go keeps `*session.Session` pointers, so the compaction loop mutates
/// the live child through the shared pointer; Rust moves `Session` on
/// attach, so mutate the attached child in place through root's (public)
/// item list instead.
fn live_sub_session_mut<'a>(sess: &'a mut Session, sid: &str) -> &'a mut Session {
    for item in sess.messages.iter_mut().rev() {
        if item.sub_session.as_ref().is_some_and(|s| s.id == sid) && item.live_attached {
            return item.sub_session.as_mut().expect("checked above");
        }
    }
    panic!("live sub-session {sid} not attached")
}

/// Go shares the `old`/`child` pointers between the root tree and the
/// cold-restore session; Rust clones the attached subtrees instead (costs
/// are values, so a clone is indistinguishable from a re-attach).
fn sub_session_clone(sess: &Session, sid: &str) -> Session {
    sess.messages
        .iter()
        .rev()
        .filter_map(|i| i.sub_session.as_deref())
        .find(|s| s.id == sid)
        .expect("sub-session attached")
        .clone()
}

/// Addendum porting the tracker-level core of Go
/// `TestUsageAggregatesSessionsWithoutReplacingRootContext`
/// (usage_test.go:50): child costs replace their own entries and aggregate
/// into every update, root events own the context gauge, empty session ids
/// are ignored, and child costs survive later foreground turns. The
/// `runAgent` wire half and the nil-`Usage` event stay pending.
#[test]
fn record_usage_aggregates_children_without_replacing_root_context() {
    let sess = Session::new();
    let root = sess.id.clone();
    let mut tracker = UsageTracker::new(root.clone());

    // A child before any root event: the cost accumulates, the gauge does
    // not exist yet (Go returns nil).
    assert!(tracker
        .record_usage(
            &usage_event("child-first", "worker", 800, 900, 0.1),
            Some(&sess)
        )
        .is_none());
    assert_close(0.1, tracker.total_usage_cost());

    let got = tracker
        .record_usage(&usage_event(&root, "root", 100, 1000, 0.2), Some(&sess))
        .expect("root event sets the gauge");
    assert_close(0.3, got.cost);
    assert_eq!(got.context_length, 100);
    assert_eq!(got.context_limit, 1000);

    // Child updates replace their own entry (not accumulate) and never
    // replace the root context gauge.
    for _ in 0..2 {
        let got = tracker
            .record_usage(
                &usage_event("child-first", "worker", 810, 900, 0.15),
                Some(&sess),
            )
            .expect("root gauge survives child events");
        assert_close(0.35, got.cost);
        assert_eq!(got.context_length, 100);
        assert_eq!(got.context_limit, 1000);
    }

    let got = tracker
        .record_usage(
            &usage_event("child-two", "worker", 30, 50, 0.3),
            Some(&sess),
        )
        .expect("root gauge");
    assert_close(0.65, got.cost);

    // A root handoff replaces the gauge and the root cost entry.
    let got = tracker
        .record_usage(&usage_event(&root, "handoff", 200, 2000, 0.4), Some(&sess))
        .expect("root gauge");
    assert_close(0.85, got.cost);
    assert_eq!(got.context_length, 200);
    assert_eq!(got.context_limit, 2000);

    // Events without a session id are ignored.
    assert!(tracker
        .record_usage(&usage_event("", "indexer", 999, 999, 100.0), Some(&sess))
        .is_none());
    assert_close(0.85, tracker.total_usage_cost());

    // Child costs survive foreground turns.
    let got = tracker
        .record_usage(&usage_event(&root, "handoff", 250, 2000, 0.5), Some(&sess))
        .expect("root gauge");
    assert_close(0.95, got.cost);
}

/// Partial port of Go `TestUsageUnknownAndInvalidSnapshots`
/// (usage_test.go:84): the direct-`Session` calls port 1:1 (the nil-event
/// call is unrepresentable); the fixture/wire half stays pending.
#[test]
fn unknown_and_invalid_snapshots() {
    let sess = Session::new();
    let root = sess.id.clone();
    let mut tracker = UsageTracker::new(root.clone());

    // A negative context length drops the snapshot — after the cost was
    // recorded (Go order: recordCost precedes the gauge check).
    assert!(tracker
        .record_usage(&usage_event(&root, "root", -1, 1000, 0.1), Some(&sess))
        .is_none());
    assert_close(0.1, tracker.total_usage_cost());
    assert!(tracker.root_usage.is_none());

    // A MaxFloat64 total clamps instead of overflowing.
    tracker.record_usage(&usage_event(&root, "root", 1, 2, f64::MAX), Some(&sess));
    let got = tracker
        .record_usage(&usage_event("child", "worker", 1, 2, f64::MAX), Some(&sess))
        .expect("root gauge");
    assert_exact(f64::MAX, got.cost);
}

/// Addendum covering the invalid-value branches of Go `recordCost`
/// (usage.go:69) that the fixture-driven Go test exercises through events.
#[test]
fn record_cost_rejects_invalid_values() {
    let mut tracker = UsageTracker::new("root".to_string());
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
        tracker.record_cost("child", bad);
    }
    assert!(tracker.usage_costs.is_empty());
    tracker.record_cost("child", 0.0);
    tracker.record_cost("child", 0.25);
    assert_eq!(
        tracker.usage_costs.len(),
        1,
        "replacement, not accumulation"
    );
    assert_close(0.25, tracker.total_usage_cost());
}

/// Go `TestUsageRestoredLiveChildrenAndCompaction` (usage_test.go:114).
/// Deviation: Rust `Session` moves on attach, so the loop mutates the live
/// child in place through root's item list and the cold-restore fixture
/// re-extracts clones of the embedded subtrees (helpers above).
#[test]
fn restored_live_children_and_compaction() {
    let mut root = Session::new();
    let mut old = Session::new();
    let mut child = Session::new();
    let mut nested = Session::new();
    let old_id = old.id.clone();
    add_usage_cost(&mut root, 0.1);
    add_usage_cost(&mut old, 0.2);
    root.add_sub_session(old);
    root.set_usage(120, 30);
    let mut tracker = UsageTracker::new(root.id.clone());
    assert_close(0.3, tracker.current_usage(&root, "root").cost);

    let nested_id = nested.id.clone();
    add_usage_cost(&mut child, 0.05);
    add_usage_cost(&mut nested, 0.02);
    child.add_live_sub_session(nested);
    let child_id = child.id.clone();
    root.add_live_sub_session(child);

    // Live children report their own costs; with no root gauge yet the
    // calls return nil, like Go.
    tracker.record_usage(
        &usage_event(&nested_id, "worker", 999, 9999, 0.02),
        Some(&root),
    );
    tracker.record_usage(
        &usage_event(&child_id, "worker", 555, 5555, 0.05),
        Some(&root),
    );
    tracker.record_usage(
        &Event::token_usage(
            &root.id,
            "root",
            LocalRuntime::session_usage(&root, 1000, 0.0),
        ),
        Some(&root),
    );

    for _ in 0..2 {
        root.apply_compaction(
            10,
            2,
            Item {
                summary: "root summary".into(),
                cost: 0.01,
                ..Default::default()
            },
        );
        live_sub_session_mut(&mut root, &child_id).apply_compaction(
            5,
            1,
            Item {
                summary: "child summary".into(),
                cost: 0.01,
                ..Default::default()
            },
        );
        let child_usage =
            LocalRuntime::session_usage(live_sub_session_mut(&mut root, &child_id), 500, 0.0);
        tracker.record_usage(
            &Event::token_usage(&child_id, "worker", child_usage),
            Some(&root),
        );
        let root_usage = LocalRuntime::session_usage(&root, 1000, 0.0);
        let got = tracker
            .record_usage(
                &Event::token_usage(&root.id, "root", root_usage),
                Some(&root),
            )
            .expect("root gauge");
        assert_close(root.total_cost(), got.cost);
        assert_eq!(got.context_length, 12);
        assert_close(root.total_cost(), tracker.current_usage(&root, "root").cost);
    }

    // A cold restore embeds all descendants; seeding each again would
    // double count.
    let mut loaded = Session::new();
    add_usage_cost(&mut loaded, root.own_cost());
    loaded.add_sub_session(sub_session_clone(&root, &old_id));
    loaded.add_sub_session(sub_session_clone(&root, &child_id));
    let mut fresh = UsageTracker::new(loaded.id.clone());
    assert_close(root.total_cost(), fresh.current_usage(&loaded, "root").cost);
    assert_eq!(fresh.usage_costs.len(), 1);
}

/// Go `TestUsageConcurrentSnapshots` (usage_test.go:305): three writers
/// replace their own session entries while a reader refreshes the root;
/// the total is the sum of latest per-session costs (3 × 99). Go's
/// `sync.WaitGroup.Go` becomes `std::thread::scope`; the tracker mutex
/// serializes both sides.
#[test]
fn concurrent_snapshots() {
    let sess = Session::new();
    let tracker = Mutex::new(UsageTracker::new(sess.id.clone()));
    tracker
        .lock()
        .expect("tracker lock")
        .record_usage(&usage_event(&sess.id, "root", 10, 1000, 0.0), Some(&sess));
    std::thread::scope(|scope| {
        let tracker_ref = &tracker;
        let sess_ref = &sess;
        for sid in ["a", "b", "c"] {
            scope.spawn(move || {
                for i in 0..100i64 {
                    tracker_ref.lock().expect("tracker lock").record_usage(
                        &usage_event(sid, "worker", i, 5000, i as f64),
                        Some(sess_ref),
                    );
                }
            });
        }
        scope.spawn(move || {
            for _ in 0..100 {
                tracker_ref
                    .lock()
                    .expect("tracker lock")
                    .current_usage(sess_ref, "root");
            }
        });
    });
    let got = tracker
        .lock()
        .expect("tracker lock")
        .current_usage(&sess, "root");
    assert_exact(297.0, got.cost);
}

/// Go `TestUsageInvalidRootHistoryKeepsValidContributions`
/// (usage_test.go:344).
#[test]
fn invalid_root_history_keeps_valid_contributions() {
    for invalid in [f64::NAN, -1.0] {
        let mut sess = Session::new();
        add_usage_cost(&mut sess, invalid);
        let mut tracker = UsageTracker::new(sess.id.clone());
        tracker.record_usage(&usage_event("child", "worker", 1, 100, 0.2), Some(&sess));
        assert_close(0.2, tracker.current_usage(&sess, "root").cost);

        let mut valid = Session::new();
        add_usage_cost(&mut valid, 0.1);
        let mut tracker = UsageTracker::new(valid.id.clone());
        tracker.record_usage(&usage_event(&valid.id, "root", 10, 1000, 0.1), Some(&valid));
        tracker.record_usage(&usage_event("child", "worker", 1, 100, 0.2), Some(&valid));
        add_usage_cost(&mut valid, invalid);
        assert_close(0.3, tracker.current_usage(&valid, "root").cost);
    }
}

/// Addendum for Go `(*Session).retainUsage` (usage.go:75): the event-loop
/// funnel routes only token-usage events to `record_usage`.
#[test]
fn retain_usage_routes_token_events_only() {
    let sess = Session::new();
    let mut tracker = UsageTracker::new(sess.id.clone());

    tracker.retain_usage(
        &Event::Error {
            session_id: sess.id.clone(),
            error: "boom".into(),
            code: String::new(),
        },
        Some(&sess),
    );
    assert_close(0.0, tracker.total_usage_cost());
    assert!(tracker.root_usage.is_none());

    tracker.retain_usage(&usage_event(&sess.id, "root", 10, 1000, 0.25), Some(&sess));
    assert_close(0.25, tracker.total_usage_cost());
    assert!(tracker.root_usage.is_some());
}
