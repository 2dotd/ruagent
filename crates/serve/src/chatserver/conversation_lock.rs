//! Port of `pkg/chatserver/conversation_lock.go` (docker-agent, read-only).
//!
//! [`ConversationLockSet`] ensures only one in-flight request at a time per
//! conversation id. Concurrent requests sharing an id would otherwise share
//! the same session (the cache hands out the same session to every caller
//! for that id), and two concurrent runs on one session interleave message
//! appends and produce garbled transcripts.
//!
//! We reject the second request with 409 Conflict instead of serialising it,
//! for two reasons: it surfaces the misuse to the client immediately, and it
//! keeps the handler's resource cost bounded (no queue, no waiting tasks).

use std::collections::HashMap;
use std::sync::Mutex;

/// Go `chatserver.conversationLockSet`.
#[derive(Debug, Default)]
pub struct ConversationLockSet {
    active: Mutex<HashMap<String, ()>>,
}

impl ConversationLockSet {
    /// Go `newConversationLockSet`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `tryAcquire`: returns true when `id` was not already in flight.
    /// The caller must call [`release`](Self::release) when the request
    /// finishes. Empty id is a no-op (and returns true) so callers without
    /// a conversation id don't need a guard.
    pub fn try_acquire(&self, id: &str) -> bool {
        if id.is_empty() {
            return true;
        }
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active.insert(id.to_string(), ()).is_none()
    }

    /// Go `release`: marks `id` as no longer in flight. Safe to call with an
    /// empty id.
    pub fn release(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active.remove(id);
    }
}

/// Poison-recovery helper shared with the conversation store: a panicking
/// request must not wedge the lock set for later ones (Go has no equivalent
/// because Go mutexes don't poison).
pub(crate) fn lock_or_recover<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
