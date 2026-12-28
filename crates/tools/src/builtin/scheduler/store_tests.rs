//! Port of `pkg/tools/builtin/scheduler/store_test.go`.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::tools::NoopRuntime;

use super::super::test_now;
use super::*;

fn dur(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

/// Go `TestStoreAddAndList`.
#[test]
fn test_store_add_and_list() {
    let s = Store::new();
    let a = s.add("later", "do A", "in:10m", test_now(), None).unwrap();
    let b = s.add("sooner", "do B", "in:1m", test_now(), None).unwrap();

    assert_ne!(a.id, b.id);

    let list = s.list();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, b.id);
    assert_eq!(list[1].id, a.id);
    assert_eq!(list[0].next_fire, test_now() + chrono::Duration::minutes(1));
}

/// Go `TestStoreAddInvalidSpec`.
#[test]
fn test_store_add_invalid_spec() {
    let s = Store::new();
    assert!(s.add("bad", "x", "whenever", test_now(), None).is_err());
    assert!(s.list().is_empty());
}

/// Go `TestStoreCancel`.
#[test]
fn test_store_cancel() {
    let s = Store::new();
    let sc = s.add("x", "do x", "hourly", test_now(), None).unwrap();

    assert!(!s.cancel("nope"));
    assert!(s.cancel(&sc.id));
    assert!(s.list().is_empty());
    assert!(!s.cancel(&sc.id));
}

/// Go `TestStoreClaimDueOneShot`.
#[test]
fn test_store_claim_due_one_shot() {
    let s = Store::new();
    let sc = s
        .add("once", "do once", "in:10m", test_now(), None)
        .unwrap();

    assert!(s
        .claim_due(test_now() + chrono::Duration::minutes(9))
        .is_empty());
    let due = s.claim_due(test_now() + chrono::Duration::minutes(10));
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].schedule.id, sc.id);
    assert!(s
        .claim_due(test_now() + chrono::Duration::minutes(10))
        .is_empty());

    s.finish_fire(&sc.id, test_now() + chrono::Duration::minutes(10), true);
    assert!(s.list().is_empty());
}

/// Go `TestStoreFinishFireRecurringReArms`.
#[test]
fn test_store_finish_fire_recurring_re_arms() {
    let s = Store::new();
    let sc = s.add("loop", "tick", "every:1h", test_now(), None).unwrap();

    let due = s.claim_due(test_now() + chrono::Duration::hours(1));
    assert_eq!(due.len(), 1);
    s.finish_fire(&sc.id, test_now() + chrono::Duration::hours(1), true);

    assert!(s
        .claim_due(test_now() + chrono::Duration::hours(1))
        .is_empty());
    let list = s.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].next_fire, test_now() + chrono::Duration::hours(2));
}

/// Go `TestStoreFinishFireRecurringSkipsMissedSlots`.
#[test]
fn test_store_finish_fire_recurring_skips_missed_slots() {
    let s = Store::new();
    let sc = s.add("loop", "tick", "every:1h", test_now(), None).unwrap();

    let at = test_now() + chrono::Duration::hours(3) + chrono::Duration::minutes(30);
    let due = s.claim_due(at);
    assert_eq!(due.len(), 1);
    s.finish_fire(&sc.id, at, true);
    assert_eq!(
        s.list()[0].next_fire,
        test_now() + chrono::Duration::hours(4),
        "missed slots are skipped, not batched"
    );
}

/// Go `TestStoreFinishFireFailureRetriesWithoutChangingRecurringCadence`.
#[test]
fn test_store_finish_fire_failure_retries_without_changing_recurring_cadence() {
    let s = Store::new();
    let sc = s.add("loop", "tick", "every:1h", test_now(), None).unwrap();

    let due = s.claim_due(test_now() + chrono::Duration::hours(1));
    assert_eq!(due.len(), 1);
    s.finish_fire(&sc.id, test_now() + chrono::Duration::hours(1), false);
    assert_eq!(
        s.list()[0].next_fire,
        test_now()
            + chrono::Duration::hours(1)
            + chrono::Duration::from_std(RECALL_RETRY_DELAY).unwrap()
    );

    let retry_at = test_now()
        + chrono::Duration::hours(1)
        + chrono::Duration::from_std(RECALL_RETRY_DELAY).unwrap();
    let due = s.claim_due(retry_at);
    assert_eq!(due.len(), 1);
    s.finish_fire(&sc.id, retry_at, true);
    assert_eq!(
        s.list()[0].next_fire,
        test_now() + chrono::Duration::hours(2),
        "the retry does not shift the recurring cadence"
    );
}

/// Go `TestStoreCancelWhileFiring`.
#[test]
fn test_store_cancel_while_firing() {
    let s = Store::new();
    let sc = s
        .add("once", "do once", "in:10m", test_now(), None)
        .unwrap();
    assert_eq!(
        s.claim_due(test_now() + chrono::Duration::minutes(10))
            .len(),
        1
    );

    assert!(s.cancel(&sc.id));
    s.finish_fire(&sc.id, test_now() + chrono::Duration::minutes(10), false);
    assert!(s.list().is_empty());
}

/// Go `TestStoreUntilNextIgnoresInFlightSchedules`.
#[test]
fn test_store_until_next_ignores_in_flight_schedules() {
    let s = Store::new();
    s.add("x", "do x", "in:5m", test_now(), None).unwrap();
    assert_eq!(
        s.claim_due(test_now() + chrono::Duration::minutes(5)).len(),
        1
    );

    assert!(s
        .until_next(test_now() + chrono::Duration::minutes(5))
        .is_none());
}

/// Go `TestStoreUntilNext`.
#[test]
fn test_store_until_next() {
    let s = Store::new();
    assert!(s.until_next(test_now()).is_none());

    s.add("x", "do x", "in:5m", test_now(), None).unwrap();
    assert_eq!(s.until_next(test_now()), Some(dur(5 * 60)));

    assert_eq!(
        s.until_next(test_now() + chrono::Duration::minutes(10)),
        Some(Duration::ZERO),
        "overdue schedules report a zero wait"
    );
}

/// Go does not cover: a schedule created without a runtime still stores, and
/// the store's id sequence keeps counting after a cancel.
#[test]
fn store_ids_keep_increasing_after_cancel() {
    let s = Store::new();
    let a = s.add("a", "x", "hourly", test_now(), None).unwrap();
    assert!(s.cancel(&a.id));
    let b = s.add("b", "x", "hourly", test_now(), None).unwrap();
    assert_eq!(b.id, "sched-2");

    let rt: Arc<dyn ruagent_core::tools::ToolRuntime> = Arc::new(NoopRuntime);
    let c = s.add("c", "x", "hourly", test_now(), Some(rt)).unwrap();
    assert_eq!(c.id, "sched-3");
    assert_eq!(s.list().len(), 2);
}
