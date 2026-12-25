//! Port of `pkg/server/idempotency.go`: a bounded FIFO set of recently
//! seen follow-up idempotency keys, so a client retry (e.g. after a network
//! timeout that actually succeeded) is not processed twice.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

/// Go `defaultIdempotencyCapacity`: how many recent keys are remembered per
/// session. It only needs to cover the window in which a client might retry
/// a request it is unsure landed, so a small bound is plenty.
pub const DEFAULT_IDEMPOTENCY_CAPACITY: usize = 256;

/// Go `idempotencyCache`.
#[derive(Debug)]
pub struct IdempotencyCache {
    capacity: usize,
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    set: HashSet<String>,
    ring: VecDeque<String>,
}

impl IdempotencyCache {
    /// Go `newIdempotencyCache`. Go takes an `int` and treats `capacity <= 0`
    /// as unset; Rust callers pass `usize`, where `0` means unset.
    pub fn new(capacity: usize) -> Self {
        let capacity = if capacity == 0 { DEFAULT_IDEMPOTENCY_CAPACITY } else { capacity };
        Self { capacity, inner: Mutex::new(Inner::default()) }
    }

    /// Go `reserve`: records `key` and reports whether it had already been
    /// seen. The check-and-record is atomic so concurrent retries with the
    /// same key resolve to exactly one reservation: the first call returns
    /// `false` (caller should process), every other returns `true` (caller
    /// should treat as a duplicate).
    pub fn reserve(&self, key: &str) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.set.contains(key) {
            return true;
        }
        inner.set.insert(key.to_string());
        inner.ring.push_back(key.to_string());
        if inner.ring.len() > self.capacity {
            // Go re-slices `ring = ring[1:]`; the FIFO front is the oldest.
            if let Some(oldest) = inner.ring.pop_front() {
                inner.set.remove(&oldest);
            }
        }
        false
    }

    /// Go `release`: forgets `key` so a subsequent request with it is
    /// processed again. Used to roll back a reservation when the reserved
    /// operation fails, so a failure is retryable rather than being mistaken
    /// for a completed duplicate.
    pub fn release(&self, key: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.set.contains(key) {
            return;
        }
        inner.set.remove(key);
        if let Some(pos) = inner.ring.iter().position(|k| k == key) {
            inner.ring.remove(pos);
        }
    }
}

#[cfg(test)]
mod tests;