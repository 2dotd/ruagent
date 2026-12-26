//! Port of `pkg/chatserver/conversations.go` (docker-agent, read-only).
//!
//! [`ConversationStore`] keeps long-lived sessions keyed by the
//! `X-Conversation-Id` header so clients don't have to resend the full
//! conversation history on every turn.
//!
//! It's an LRU with a TTL: entries past `ttl` since their last use are
//! considered expired and lazily evicted on Get. When the store would grow
//! past `max_entries`, the least-recently-used entry is evicted on Put. Both
//! eviction paths are O(n) since this cache is small (typical `max_entries`
//! ≤ a few hundred); a doubly-linked-list LRU would be strictly faster but
//! the extra code is rarely worth it.
//!
//! All operations are safe for concurrent use.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
#[cfg(test)]
use std::time::UNIX_EPOCH;

use ruagent_runtime::session::SharedSession;

use crate::chatserver::conversation_lock::lock_or_recover;

/// Go `chatserver.conversationEntry`.
pub(crate) struct ConversationEntry {
    sess: SharedSession,
    last_used: SystemTime,
}

/// Go `chatserver.conversationStore`.
pub struct ConversationStore {
    /// `pub(crate)` so the eviction test can force a manual `delete` the
    /// way Go's test reaches into `c.mu`/`c.items`.
    pub(crate) items: Mutex<HashMap<String, ConversationEntry>>,
    max_entries: usize,
    ttl: Duration,
    /// Injectable for tests (Go `now func() time.Time`).
    now: Arc<dyn Fn() -> SystemTime + Send + Sync>,
}

impl ConversationStore {
    /// Go `newConversationStore`: returns a store that holds at most
    /// `max_entries` sessions and forgets entries that have been idle for
    /// more than `ttl`. Either bound can be zero to disable that bound. A
    /// store with both bounds disabled is functionally a regular map; a
    /// store with `max_entries == 0` is disabled and Get always misses.
    pub fn new(max_entries: usize, ttl: Duration) -> Self {
        Self {
            items: Mutex::new(HashMap::new()),
            max_entries,
            ttl,
            now: Arc::new(SystemTime::now),
        }
    }

    /// Test seam: install a fake clock (Go tests assign `c.now`).
    pub fn with_clock(mut self, now: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        self.now = Arc::new(now);
        self
    }

    /// Go `Get`: returns the stored session for `id` and refreshes its
    /// last-used timestamp. Misses return None. The store is disabled when
    /// `max_entries <= 0`, in which case Get always misses.
    ///
    /// The returned [`SharedSession`] is the *same* Arc that is stored (Go
    /// returns the same `*session.Session` pointer), so pointer identity
    /// survives a Get/Put round trip.
    pub fn get(&self, id: &str) -> Option<SharedSession> {
        if self.max_entries == 0 || id.is_empty() {
            return None;
        }
        let mut items = lock_or_recover(&self.items);
        let entry = items.get_mut(id)?;
        if self.expired(entry) {
            items.remove(id);
            return None;
        }
        entry.last_used = (self.now)();
        Some(entry.sess.clone())
    }

    /// Go `Put`: stores `sess` under `id` and evicts the
    /// least-recently-used entry if the store is over capacity. Has no
    /// effect when the store is disabled.
    pub fn put(&self, id: &str, sess: SharedSession) {
        if self.max_entries == 0 || id.is_empty() {
            return;
        }
        let mut items = lock_or_recover(&self.items);
        let now = (self.now)();
        items.insert(
            id.to_string(),
            ConversationEntry {
                sess,
                last_used: now,
            },
        );

        // Drop expired neighbours in the same critical section so callers
        // don't accumulate dead weight on long-running stores.
        items.retain(|_, v| !self.expired(v));
        while items.len() > self.max_entries {
            self.evict_oldest_locked(&mut items);
        }
    }

    /// Go `Delete`: removes `id` from the store, if present. Useful for
    /// clients that want to explicitly close out a conversation.
    pub fn delete(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        let mut items = lock_or_recover(&self.items);
        items.remove(id);
    }

    /// Go `Len`: the current number of cached conversations. Mostly useful
    /// for tests and metrics.
    pub fn len(&self) -> usize {
        lock_or_recover(&self.items).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn expired(&self, e: &ConversationEntry) -> bool {
        if self.ttl.is_zero() {
            return false;
        }
        match (self.now)().duration_since(e.last_used) {
            // now before last_used (fake clock moved backwards): not expired.
            Err(_) => false,
            Ok(idle) => idle > self.ttl,
        }
    }

    /// Go `evictOldestLocked`: removes the oldest entry. Caller holds the
    /// lock.
    fn evict_oldest_locked(&self, items: &mut HashMap<String, ConversationEntry>) {
        let oldest = items
            .iter()
            .min_by_key(|(_, v)| v.last_used)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            items.remove(&k);
        }
    }
}

impl Default for ConversationStore {
    fn default() -> Self {
        Self::new(0, Duration::ZERO)
    }
}

/// Go `time.Unix(1_000_000, 0)` as a [`SystemTime`], for tests with a fake
/// clock.
#[cfg(test)]
pub(crate) fn unix_secs(secs: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs as u64)
}
