//! Port of `pkg/chatserver/conversations_transaction_test.go`
//! (docker-agent, read-only): the transactional session plumbing —
//! `resolveSession` / `commitConversation` — exercised without the agent
//! loop.
//!
//! Deviations:
//! - Go's `session.New(session.WithSafetyPolicy(...))` option becomes a
//!   direct `safety_policy` field assignment (Rust `Session` has no
//!   builder for it).
//! - Go's `MessageCount()` maps to `own_message_count()`; for the fresh
//!   sessions these tests build the two agree.
//! - Go's `assert.Same`/`NotSame` on `*session.Session` pointers become
//!   `Arc::ptr_eq` on the `SharedSession` handles.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::Error;
use ruagent_runtime::session::{Message as SessionMessage, SafetyPolicy, Session, SharedSession};

use crate::chatserver::agent::AgentPolicy;
use crate::chatserver::conversations::ConversationStore;
use crate::chatserver::conversation_lock::ConversationLockSet;
use crate::chatserver::runtime_pool::{RuntimePool, err_invalid_runtime};
use crate::chatserver::server::Server;
use crate::chatserver::types::ChatCompletionMessage;

/// Go `newConvServer`: a server with a conversation store wired up but no
/// team/runtime, for exercising the transactional session plumbing without
/// running the agent loop.
fn new_conv_server() -> Arc<Server> {
    new_conv_server_with_safety(SafetyPolicy::default())
}

/// Same, with a pre-set server safety policy (Go tests assign
/// `s.safety` before the server is shared; the port sets it before the
/// `Arc` wrap so the field never needs interior mutability).
fn new_conv_server_with_safety(safety: SafetyPolicy) -> Arc<Server> {
    Arc::new(Server {
        policy: AgentPolicy {
            exposed: vec!["root".to_string()],
            fallback: "root".to_string(),
        },
        safety,
        conversations: ConversationStore::new(8, Duration::from_secs(60 * 60)),
        conversation_locks: ConversationLockSet::new(),
        runtimes: RuntimePool::new(Arc::new(|_| Err(err_invalid_runtime())), 0),
        working_dir: String::new(),
        terminal_gate: None,
    })
}

fn user_chat(content: &str) -> ChatCompletionMessage {
    ChatCompletionMessage {
        role: "user".to_string(),
        content: content.to_string(),
        ..Default::default()
    }
}

fn role_chat(role: &str, content: &str) -> ChatCompletionMessage {
    ChatCompletionMessage {
        role: role.to_string(),
        content: content.to_string(),
        ..Default::default()
    }
}

fn session_user(content: &str) -> SessionMessage {
    SessionMessage {
        message: ChatMessage::user(content),
        ..Default::default()
    }
}

/// Seed a conversation with one user turn, cached under `conv-1`.
fn seed_conv(server: &Server) -> SharedSession {
    let seed: SharedSession = Arc::new(RwLock::new(Session::new()));
    seed.write().unwrap().add_message(session_user("first"));
    server.conversations.put("conv-1", Arc::clone(&seed));
    seed
}

/// Go `TestResolveSession_AppliesSafetyCeiling`.
#[test]
fn test_resolve_session_applies_safety_ceiling() {
    let s = new_conv_server_with_safety(SafetyPolicy::Restricted);

    let seed = seed_conv(&s);
    seed.write().unwrap().safety_policy = SafetyPolicy::Autonomous;

    let working = s
        .resolve_session("conv-1", &[user_chat("second")])
        .expect("continuation resolves");
    assert_eq!(working.read().unwrap().safety_policy, SafetyPolicy::Restricted);
    assert_eq!(
        seed.read().unwrap().safety_policy,
        SafetyPolicy::Autonomous,
        "the cached session remains untouched until commit"
    );
}

/// Go `TestResolveSession_AppliesSafetyToNewSession`.
#[test]
fn test_resolve_session_applies_safety_to_new_session() {
    let s = new_conv_server_with_safety(SafetyPolicy::Restricted);

    let working = s
        .resolve_session("", &[user_chat("first")])
        .expect("fresh session resolves");
    assert_eq!(working.read().unwrap().safety_policy, SafetyPolicy::Restricted);
}

/// Go `TestResolveSession_WorksOnClone`.
#[test]
fn test_resolve_session_works_on_clone() {
    let s = new_conv_server();
    let seed = seed_conv(&s);

    let working = s
        .resolve_session("conv-1", &[user_chat("second")])
        .expect("continuation resolves");

    // The working copy carries the new turn...
    assert_eq!(
        working.read().unwrap().get_last_user_message_content(),
        "second"
    );
    assert!(
        !Arc::ptr_eq(&seed, &working),
        "must not hand back the cached pointer"
    );

    // ...but the cached session is still at the prior state.
    let cached = s.conversations.get("conv-1").expect("cached");
    assert!(Arc::ptr_eq(&seed, &cached), "cache still holds the seed");
    assert_eq!(cached.read().unwrap().get_last_user_message_content(), "first");
    assert_eq!(cached.read().unwrap().own_message_count(), 1);
}

/// Go `TestResolveSession_RejectsContinuationWithoutUser`.
#[test]
fn test_resolve_session_rejects_continuation_without_user() {
    let s = new_conv_server();
    seed_conv(&s);

    let err = s
        .resolve_session(
            "conv-1",
            &[role_chat("system", "be helpful"), role_chat("assistant", "ack")],
        )
        .expect_err("continuation without a user message must be rejected");
    assert!(
        err.contains("no user message"),
        "error must explain the rejection: {err}"
    );
}

/// Go `TestCommitConversation_FailedRunDoesNotAdvance`.
#[test]
fn test_commit_conversation_failed_run_does_not_advance() {
    let s = new_conv_server();
    let seed = seed_conv(&s);

    let working = s
        .resolve_session("conv-1", &[user_chat("second")])
        .expect("continuation resolves");

    // The run failed: the working copy must not be committed.
    let boom = Error::Other(anyhow::anyhow!("boom"));
    s.commit_conversation("conv-1", &working, Some(&boom));

    let cached = s.conversations.get("conv-1").expect("cached");
    assert!(
        Arc::ptr_eq(&seed, &cached),
        "cache must still hold the pre-failure session"
    );
    assert_eq!(cached.read().unwrap().get_last_user_message_content(), "first");
    assert_eq!(cached.read().unwrap().own_message_count(), 1);
}

/// Go `TestCommitConversation_SuccessfulRunAdvances`.
#[test]
fn test_commit_conversation_successful_run_advances() {
    let s = new_conv_server();
    seed_conv(&s);

    let working = s
        .resolve_session("conv-1", &[user_chat("second")])
        .expect("continuation resolves");

    s.commit_conversation("conv-1", &working, None);

    let cached = s.conversations.get("conv-1").expect("cached");
    assert!(
        Arc::ptr_eq(&working, &cached),
        "cache must hold the committed working copy"
    );
    assert_eq!(cached.read().unwrap().get_last_user_message_content(), "second");
    assert_eq!(cached.read().unwrap().own_message_count(), 2);
}

/// Go `TestCommitConversation_RestoresAfterEviction`.
#[test]
fn test_commit_conversation_restores_after_eviction() {
    let s = new_conv_server();
    seed_conv(&s);

    let working = s
        .resolve_session("conv-1", &[user_chat("second")])
        .expect("continuation resolves");

    // Evict while the request is "in flight".
    s.conversations.delete("conv-1");
    assert!(s.conversations.get("conv-1").is_none());

    s.commit_conversation("conv-1", &working, None);

    let cached = s.conversations.get("conv-1").expect("restored after commit");
    assert_eq!(cached.read().unwrap().get_last_user_message_content(), "second");
}

/// Go `TestResolveSession_NewConversation`.
#[test]
fn test_resolve_session_new_conversation() {
    let s = new_conv_server();

    let working = s
        .resolve_session("conv-new", &[user_chat("hello")])
        .expect("fresh session resolves");
    assert_eq!(working.read().unwrap().get_last_user_message_content(), "hello");

    // Nothing is cached until the run commits.
    assert!(s.conversations.get("conv-new").is_none());
}
