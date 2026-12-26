//! Port of `pkg/chatserver/conversation_lock_test.go` (docker-agent,
//! read-only).
//!
//! Pending/deviations: `TestConversationLockSet_NilIsNoop` is N/A — Go's
//! nil-receiver idiom (`var l *conversationLockSet`) has no Rust analogue;
//! the handler always holds the set by value/Arc, so a nil receiver cannot
//! occur (ledger row).

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

use crate::chatserver::conversation_lock::ConversationLockSet;

/// Go `TestConversationLockSet_AcquireRelease`.
#[test]
fn test_conversation_lock_set_acquire_release() {
    let l = ConversationLockSet::new();
    assert!(l.try_acquire("a"), "first acquire should succeed");
    assert!(
        !l.try_acquire("a"),
        "second acquire on the same id should fail"
    );
    l.release("a");
    assert!(l.try_acquire("a"), "acquire after release should succeed");
    l.release("a");
}

/// Go `TestConversationLockSet_DifferentIDsDontBlock`.
#[test]
fn test_conversation_lock_set_different_ids_dont_block() {
    let l = ConversationLockSet::new();
    assert!(l.try_acquire("a"));
    assert!(
        l.try_acquire("b"),
        "different ids should not block each other"
    );
    l.release("a");
    l.release("b");
}

/// Go `TestConversationLockSet_EmptyIDIsNoop`.
#[test]
fn test_conversation_lock_set_empty_id_is_noop() {
    let l = ConversationLockSet::new();
    // Empty id is the "no conversation" path: tryAcquire must always
    // succeed and release must be safe.
    assert!(l.try_acquire(""));
    assert!(l.try_acquire(""));
    l.release("");
}

/// Go `TestConversationLockSet_RaceFreeUnderConcurrency`.
#[test]
fn test_conversation_lock_set_race_free_under_concurrency() {
    // Hammer the lock set from many threads. The invariant — "at most one
    // acquired ID at a time" — must hold.
    let l = Arc::new(ConversationLockSet::new());
    let max_concurrent = Arc::new(AtomicI32::new(0));
    let current = Arc::new(AtomicI32::new(0));

    let mut handles = Vec::new();
    for _ in 0..50 {
        let l = Arc::clone(&l);
        let max_concurrent = Arc::clone(&max_concurrent);
        let current = Arc::clone(&current);
        handles.push(std::thread::spawn(move || {
            for _ in 0..200 {
                if l.try_acquire("hot") {
                    let n = current.fetch_add(1, Ordering::SeqCst) + 1;
                    let mut observed = max_concurrent.load(Ordering::SeqCst);
                    while n > observed {
                        match max_concurrent.compare_exchange_weak(
                            observed,
                            n,
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        ) {
                            Ok(_) => break,
                            Err(v) => observed = v,
                        }
                    }
                    current.fetch_sub(1, Ordering::SeqCst);
                    l.release("hot");
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("thread");
    }
    assert!(
        max_concurrent.load(Ordering::SeqCst) <= 1,
        "at most one holder of the same id at a time"
    );
}
