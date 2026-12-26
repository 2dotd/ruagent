//! Port of `pkg/chatserver/conversations_test.go` (docker-agent,
//! read-only).
//!
//! `TestAppendLatestUser*` live in this Go file but exercise
//! `appendLatestUser` from `agent.go`; they are ported here too so the
//! Go-file mapping stays 1:1.

use std::sync::Arc;
use std::time::Duration;

use ruagent_runtime::session::Session;

use crate::chatserver::agent::append_latest_user;
use crate::chatserver::conversations::ConversationStore;
use crate::chatserver::types::ChatCompletionMessage;

use super::{advance, new_shared_session, store_with_fake_clock};

/// Go `TestConversationStore_Disabled`.
#[test]
fn test_conversation_store_disabled() {
    let c = ConversationStore::new(0, Duration::from_secs(3600));
    c.put("a", new_shared_session());
    assert!(c.get("a").is_none());
    assert_eq!(c.len(), 0);
}

/// Go `TestConversationStore_PutGet`.
#[test]
fn test_conversation_store_put_get() {
    let c = ConversationStore::new(8, Duration::from_secs(3600));
    let s = new_shared_session();
    c.put("a", Arc::clone(&s));

    let got = c.get("a");
    assert!(got.is_some());
    // Go `assert.Same`: the store hands back the very Arc it was given.
    assert!(std::sync::Arc::ptr_eq(&s, &got.unwrap()));
}

/// Go `TestConversationStore_TTL`.
#[test]
fn test_conversation_store_ttl() {
    let (c, clock) = store_with_fake_clock(8, Duration::from_secs(60), 1_000_000);

    c.put("a", new_shared_session());
    assert!(c.get("a").is_some());

    advance(&clock, 120);
    assert!(c.get("a").is_none(), "entry should be expired");
    assert_eq!(c.len(), 0, "expired entry should be evicted on Get miss");
}

/// Go `TestConversationStore_LRUEviction`.
#[test]
fn test_conversation_store_lru_eviction() {
    let (c, clock) = store_with_fake_clock(2, Duration::from_secs(3600), 1_000_000);

    c.put("a", new_shared_session());
    advance(&clock, 1);
    c.put("b", new_shared_session());
    advance(&clock, 1);
    // Touch "a" so it becomes the most-recently-used.
    assert!(c.get("a").is_some());
    advance(&clock, 1);
    c.put("c", new_shared_session());

    // "b" was the LRU when capacity was exceeded, so it should be the
    // one that got evicted.
    assert!(c.get("b").is_none());
    assert!(c.get("a").is_some());
    assert!(c.get("c").is_some());
}

/// Go `TestConversationStore_Delete`.
#[test]
fn test_conversation_store_delete() {
    let c = ConversationStore::new(8, Duration::from_secs(3600));
    c.put("a", new_shared_session());
    c.delete("a");
    assert!(c.get("a").is_none());
}

/// Go `TestAppendLatestUser`.
#[test]
fn test_append_latest_user() {
    let mut sess = Session::new();
    let appended = append_latest_user(
        &mut sess,
        &[
            ChatCompletionMessage {
                role: "system".to_string(),
                content: "be helpful".to_string(),
                ..Default::default()
            },
            ChatCompletionMessage {
                role: "user".to_string(),
                content: "first".to_string(),
                ..Default::default()
            },
            ChatCompletionMessage {
                role: "assistant".to_string(),
                content: "ack".to_string(),
                ..Default::default()
            },
            ChatCompletionMessage {
                role: "user".to_string(),
                content: "second".to_string(),
                ..Default::default()
            },
            ChatCompletionMessage {
                role: "tool".to_string(),
                content: "tool result".to_string(),
                tool_call_id: "x".to_string(),
                ..Default::default()
            },
        ],
    );
    assert!(appended);
    assert_eq!(sess.get_last_user_message_content(), "second");
}

/// Go `TestAppendLatestUser_NoUserMessage`.
#[test]
fn test_append_latest_user_no_user_message() {
    let mut sess = Session::new();
    let appended = append_latest_user(
        &mut sess,
        &[
            ChatCompletionMessage {
                role: "system".to_string(),
                content: "be helpful".to_string(),
                ..Default::default()
            },
            ChatCompletionMessage {
                role: "assistant".to_string(),
                content: "ack".to_string(),
                ..Default::default()
            },
        ],
    );
    assert!(!appended);
    assert!(sess.get_last_user_message_content().is_empty());
}
