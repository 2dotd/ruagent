//! Port of `pkg/chatserver/conversations_eviction_test.go` (docker-agent,
//! read-only).

use std::sync::Arc;
use std::time::Duration;

use super::{advance, new_shared_session, store_with_fake_clock, user_msg};

/// Go `TestConversationStore_RestoreAfterEviction` — a conversation can be
/// stored back after it's been evicted from the cache.
#[test]
fn test_conversation_store_restore_after_eviction() {
    let (c, clock) = store_with_fake_clock(2, Duration::from_secs(3600), 1_000_000);

    // Store a conversation.
    let sess1 = new_shared_session();
    sess1.write().unwrap().add_message(user_msg("first"));
    c.put("conv-1", Arc::clone(&sess1));

    // Retrieve it (simulating a request starting).
    let retrieved = c.get("conv-1");
    assert!(retrieved.is_some());
    let retrieved = retrieved.unwrap();
    assert!(Arc::ptr_eq(&sess1, &retrieved));

    // Simulate the request processing (updating the session).
    retrieved.write().unwrap().add_message(user_msg("updated"));

    // Manually evict the conversation (simulating LRU eviction).
    // Go reaches into `c.mu`/`c.items`; the fields are `pub(crate)` for
    // exactly this test.
    {
        let mut items = c.items.lock().unwrap_or_else(|e| e.into_inner());
        items.remove("conv-1");
    }

    // Verify it's gone.
    assert!(c.get("conv-1").is_none(), "conv-1 should be evicted");

    // Now the request completes and stores the updated session back.
    // This should work even though conv-1 was evicted.
    advance(&clock, 1);
    c.put("conv-1", Arc::clone(&retrieved));

    // Verify the updated session is stored.
    let final_sess = c.get("conv-1");
    assert!(final_sess.is_some());
    let final_sess = final_sess.unwrap();
    assert!(Arc::ptr_eq(&retrieved, &final_sess));
    assert_eq!(
        final_sess.read().unwrap().get_last_user_message_content(),
        "updated"
    );
}
