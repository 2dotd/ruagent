//! Port of `idempotency_test.go` (all 3 cases 1:1) plus edge cases for the
//! capacity fallback, no-op release, mid-ring release and the invariant that
//! a duplicate reserve never grows the ring.

use pretty_assertions::assert_eq;

use super::*;

#[test]
fn reserve_dedupes() {
    // Go TestIdempotencyCache_ReserveDedupes
    let c = IdempotencyCache::new(8);

    assert!(!c.reserve("a"), "first sighting is not a duplicate");
    assert!(c.reserve("a"), "second sighting is a duplicate");
    assert!(!c.reserve("b"), "a different key is not a duplicate");
}

#[test]
fn release_allows_retry() {
    // Go TestIdempotencyCache_ReleaseAllowsRetry
    let c = IdempotencyCache::new(8);

    assert!(!c.reserve("a"));
    c.release("a");
    assert!(!c.reserve("a"), "after release the key is processable again");
}

#[test]
fn evicts_oldest_past_capacity() {
    // Go TestIdempotencyCache_EvictsOldestPastCapacity
    let c = IdempotencyCache::new(2);

    assert!(!c.reserve("a"));
    assert!(!c.reserve("b"));
    assert!(!c.reserve("c")); // evicts "a"

    assert!(c.reserve("b"), "still-cached key remains a duplicate");
    assert!(!c.reserve("a"), "evicted key is forgotten and processable again");
}

#[test]
fn zero_capacity_falls_back_to_default() {
    // Go newIdempotencyCache: capacity <= 0 selects the default (256).
    let c = IdempotencyCache::new(0);
    for i in 0..DEFAULT_IDEMPOTENCY_CAPACITY {
        assert!(!c.reserve(&i.to_string()), "key {i} within default capacity");
    }
    // The default capacity is full: the first key is still cached.
    assert!(c.reserve("0"), "oldest key survives at capacity");
    // One more distinct key evicts the oldest.
    assert!(!c.reserve("extra"));
    assert!(!c.reserve("0"), "evicted past default capacity");
    assert_eq!(DEFAULT_IDEMPOTENCY_CAPACITY, 256);
}

#[test]
fn release_unknown_key_is_noop() {
    let c = IdempotencyCache::new(4);
    c.release("never-seen"); // must not panic or corrupt state
    assert!(!c.reserve("never-seen"), "still processable after no-op release");
    assert!(c.reserve("never-seen"));
}

#[test]
fn release_removes_from_middle_of_ring() {
    let c = IdempotencyCache::new(4);
    for k in ["a", "b", "c", "d"] {
        assert!(!c.reserve(k));
    }
    c.release("b"); // middle of the ring
    assert!(!c.reserve("e"), "ring has room after mid release");
    // Ring is now [a, c, d, e] (full); adding f evicts a.
    assert!(!c.reserve("f"));
    assert!(c.reserve("c"), "c survives (checked before a is re-inserted)");
    assert!(!c.reserve("a"), "a was evicted, not released-then-evicted");
    assert!(!c.reserve("b"), "b stays released");
}

#[test]
fn duplicate_reserve_does_not_grow_ring() {
    // A duplicate must return early without appending: with capacity 2,
    // repeated reserves of "a" must not push "b" out.
    let c = IdempotencyCache::new(2);
    assert!(!c.reserve("a"));
    assert!(c.reserve("a"));
    assert!(c.reserve("a"));
    assert!(!c.reserve("b"));
    // Ring is [a, b] — full. If duplicate reserves had appended, the
    // overflow re-slice would have evicted "a" already.
    assert!(c.reserve("a"), "a is still cached: duplicates did not grow the ring");
    assert!(c.reserve("b"), "b is still cached");
}
