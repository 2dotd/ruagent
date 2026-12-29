//! Ports of the RunSession / control-plane tests of
//! `pkg/server/session_manager_test.go`, `safety_policy_test.go` and
//! `resolve_source_test.go`.
//!
//! Harness deviation: Go's tests read the live `*Session` pointer; the
//! Rust fixtures keep the [`SharedSession`] handle and read through it.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use ruagent_configload::config::{new_bytes_source, Sources};
use ruagent_core::{Context, Error};
use ruagent_runtime::runtime::{ElicitationAction, ResumeType};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Error as SessionItemError, Message, SafetyPolicy, Session};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{is_session_error, SessionError, StreamRecv};
use crate::api::Message as ApiMessage;
use crate::test_support::*;

fn msg(content: &str) -> ApiMessage {
    ApiMessage {
        content: content.into(),
        ..ApiMessage::default()
    }
}

async fn drain(mut ch: StreamRecv) {
    while ch.recv().await.is_some() {}
}

fn busy(e: &Error) -> bool {
    is_session_error(e, SessionError::SessionBusy)
}

/// Go TestRunSession_ConcurrentRequestReturnsErrSessionBusy.
#[tokio::test]
async fn run_session_concurrent_request_returns_err_session_busy() {
    let release = CancellationToken::new();
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let (sm, _) =
        new_test_session_manager(&sess, Arc::new(TestRuntime::with_release(release.clone()))).await;
    let ctx = Context::background();

    let ch1 = sm
        .run_session(&ctx, &id, "agent", "root", vec![msg("first")], "")
        .await
        .unwrap();
    let err = sm
        .run_session(&ctx, &id, "agent", "root", vec![msg("second")], "")
        .await
        .err()
        .expect("second request must be busy");
    assert!(busy(&err), "{err}");

    release.cancel();
    drain(ch1).await;
    let ch3 = sm
        .run_session(&ctx, &id, "agent", "root", vec![msg("third")], "")
        .await
        .unwrap();
    drain(ch3).await;
}

/// Go TestRunSession_DifferentSessionsConcurrently.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_session_different_sessions_concurrently() {
    let store = Arc::new(InMemorySessionStore::new());
    let (s1, s2) = (Session::new(), Session::new());
    store.add_session(&s1).await.unwrap();
    store.add_session(&s2).await.unwrap();
    let sm = manager(store).await;
    let (f1, f2) = (
        Arc::new(TestRuntime::default()),
        Arc::new(TestRuntime::default()),
    );
    for (s, f) in [(&s1, &f1), (&s2, &f2)] {
        sm.runtime_sessions.store(
            s.id.clone(),
            super::ActiveRuntimes::new(f.clone(), None, None, None, Some(shared(s.clone()))),
        );
    }
    let mut tasks = Vec::new();
    for (id, content) in [(s1.id.clone(), "a"), (s2.id.clone(), "b")] {
        let sm = sm.clone();
        tasks.push(tokio::spawn(async move {
            let ch = sm
                .run_session(
                    &Context::background(),
                    &id,
                    "agent",
                    "root",
                    vec![msg(content)],
                    "",
                )
                .await
                .unwrap();
            drain(ch).await;
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(f1.max_concurrent.load(Ordering::SeqCst), 1);
    assert_eq!(f2.max_concurrent.load(Ordering::SeqCst), 1);
}

/// Go TestRunSession_MessagesNotAddedWhenBusy.
#[tokio::test]
async fn run_session_messages_not_added_when_busy() {
    let release = CancellationToken::new();
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let (sm, _) =
        new_test_session_manager(&sess, Arc::new(TestRuntime::with_release(release.clone()))).await;
    let ctx = Context::background();
    let ch1 = sm
        .run_session(&ctx, &id, "agent", "root", vec![msg("first")], "")
        .await
        .unwrap();
    let before = sess.read().unwrap().get_all_messages().len();
    let err = sm
        .run_session(
            &ctx,
            &id,
            "agent",
            "root",
            vec![msg("should not be added")],
            "",
        )
        .await
        .err()
        .unwrap();
    assert!(busy(&err));
    assert_eq!(sess.read().unwrap().get_all_messages().len(), before);
    release.cancel();
    drain(ch1).await;
}

/// Go TestRunSession_SequentialRequestsSucceed.
#[tokio::test]
async fn run_session_sequential_requests_succeed() {
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let fake = Arc::new(TestRuntime::default());
    let (sm, _) = new_test_session_manager(&sess, fake.clone()).await;
    for _ in 0..3 {
        let ch = sm
            .run_session(
                &Context::background(),
                &id,
                "agent",
                "root",
                vec![msg("hello")],
                "",
            )
            .await
            .unwrap();
        drain(ch).await;
    }
    assert_eq!(fake.max_concurrent.load(Ordering::SeqCst), 1);
    // Additive: every prompt was appended and persisted.
    assert_eq!(sess.read().unwrap().get_all_messages().len(), 3);
}

/// Go TestAddMessage_RejectsWhileSessionStreaming.
#[tokio::test]
async fn add_message_rejects_while_session_streaming() {
    let release = CancellationToken::new();
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let (sm, _) =
        new_test_session_manager(&sess, Arc::new(TestRuntime::with_release(release.clone()))).await;
    let ctx = Context::background();
    let ch = sm
        .run_session(&ctx, &id, "agent", "root", vec![msg("hi")], "")
        .await
        .unwrap();
    let err = sm
        .add_message(&ctx, &id, &Message::user("should be rejected"))
        .await
        .unwrap_err();
    assert!(busy(&err));
    release.cancel();
    drain(ch).await;
    sm.add_message(&ctx, &id, &Message::user("accepted"))
        .await
        .unwrap();
}

/// Go TestUpdateMessage_RejectsWhileSessionStreaming.
#[tokio::test]
async fn update_message_rejects_while_session_streaming() {
    let release = CancellationToken::new();
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let (sm, store) =
        new_test_session_manager(&sess, Arc::new(TestRuntime::with_release(release.clone()))).await;
    let ctx = Context::background();
    let msg_id = store
        .add_message(&id, &Message::user("original"))
        .await
        .unwrap()
        .to_string();
    let ch = sm
        .run_session(&ctx, &id, "agent", "root", vec![msg("hi")], "")
        .await
        .unwrap();
    let err = sm
        .update_message(&ctx, &id, &msg_id, &Message::user("should be rejected"))
        .await
        .unwrap_err();
    assert!(busy(&err));
    release.cancel();
    drain(ch).await;
    sm.update_message(&ctx, &id, &msg_id, &Message::user("accepted"))
        .await
        .unwrap();
}

/// Go TestUpdateMessageRejectsWrongSessionAndMalformedID.
#[tokio::test]
async fn update_message_rejects_wrong_session_and_malformed_id() {
    let store = Arc::new(InMemorySessionStore::new());
    let (owner, other) = (Session::new(), Session::new());
    store.add_session(&owner).await.unwrap();
    store.add_session(&other).await.unwrap();
    let message_id = store
        .add_message(&owner.id, &Message::user("original"))
        .await
        .unwrap();
    let sm = manager(store.clone()).await;
    let ctx = Context::background();
    let guard = sm
        .attach_runtime(
            &ctx,
            &owner.id,
            Arc::new(TestRuntime::default()),
            shared(owner.clone()),
        )
        .await;
    guard.lock().await;

    let err = sm
        .update_message(
            &ctx,
            &other.id,
            &message_id.to_string(),
            &Message::user("wrong session"),
        )
        .await
        .unwrap_err();
    // Go: ErrorIs(session.ErrNotFound); ruagent's store reports the
    // missing row ("message N not found") as a plain not-found message.
    assert!(err.to_string().contains("not found"), "{err}");
    let err = sm
        .update_message(
            &ctx,
            &owner.id,
            &message_id.to_string(),
            &Message::user("busy bypass"),
        )
        .await
        .unwrap_err();
    assert!(busy(&err));
    let err = sm
        .update_message(
            &ctx,
            &other.id,
            &format!("{message_id}junk"),
            &Message::user("malformed"),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("invalid message ID"), "{err}");
    guard.unlock().await;

    let stored = store.get_session(&owner.id).await.unwrap();
    let messages = stored.get_all_messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].message.content, "original");
}

/// Go TestAttachedStream_AddMessageAndUpdateMessageRejectWhileStreaming:
/// the attached owner streams through its own guard, not RunSession.
#[tokio::test]
async fn attached_stream_add_message_and_update_message_reject_while_streaming() {
    let store = Arc::new(InMemorySessionStore::new());
    let sess = Session::new();
    store.add_session(&sess).await.unwrap();
    let msg_id = store
        .add_message(&sess.id, &Message::user("original"))
        .await
        .unwrap()
        .to_string();
    let sm = manager(store).await;
    let ctx = Context::background();
    let guard = sm
        .attach_runtime(
            &ctx,
            &sess.id,
            Arc::new(TestRuntime::default()),
            shared(sess.clone()),
        )
        .await;
    guard.lock().await;
    let err = sm
        .add_message(&ctx, &sess.id, &Message::user("should be rejected"))
        .await
        .unwrap_err();
    assert!(busy(&err));
    let err = sm
        .update_message(
            &ctx,
            &sess.id,
            &msg_id,
            &Message::user("should be rejected"),
        )
        .await
        .unwrap_err();
    assert!(busy(&err));
    guard.unlock().await;
    sm.add_message(&ctx, &sess.id, &Message::user("accepted"))
        .await
        .unwrap();
    sm.update_message(&ctx, &sess.id, &msg_id, &Message::user("accepted"))
        .await
        .unwrap();
}

/// Go TestFollowUpSession_IdempotencyKeyDedupes.
#[tokio::test]
async fn follow_up_session_idempotency_key_dedupes() {
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let fake = Arc::new(TestRuntime::default());
    let (sm, _) = new_test_session_manager(&sess, fake.clone()).await;
    let ctx = Context::background();
    let (_, dup1) = sm
        .follow_up_session(&ctx, &id, &[msg("once")], "key-1")
        .await
        .unwrap();
    assert!(!dup1);
    let (_, dup2) = sm
        .follow_up_session(&ctx, &id, &[msg("once")], "key-1")
        .await
        .unwrap();
    assert!(dup2, "a repeat with the same key must be a duplicate");
    let (_, dup3) = sm
        .follow_up_session(&ctx, &id, &[msg("again")], "key-2")
        .await
        .unwrap();
    assert!(!dup3);
    assert_eq!(*fake.follow_ups.lock().unwrap(), vec!["once", "again"]);
}

/// Go TestFollowUpSession_RoutesToInjectorWhenRegistered.
#[tokio::test]
async fn follow_up_session_routes_to_injector_when_registered() {
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let fake = Arc::new(TestRuntime::default());
    let (sm, _) = new_test_session_manager(&sess, fake.clone()).await;
    let injected = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let injected = injected.clone();
        sm.register_follow_up_injector(
            &id,
            Arc::new(move |_ctx, c| injected.lock().unwrap().push(c)),
        );
    }
    let (streaming, duplicate) = sm
        .follow_up_session(
            &Context::background(),
            &id,
            &[msg("do this"), msg("then that")],
            "",
        )
        .await
        .unwrap();
    assert!(
        streaming,
        "an injected follow-up always starts/continues a turn"
    );
    assert!(!duplicate);
    assert_eq!(*injected.lock().unwrap(), vec!["do this", "then that"]);
    assert!(fake.follow_ups.lock().unwrap().is_empty());
}

/// Go TestFollowUpSession_UnknownSession.
#[tokio::test]
async fn follow_up_session_unknown_session() {
    let sess = shared(Session::new());
    let (sm, _) = new_test_session_manager(&sess, Arc::new(TestRuntime::default())).await;
    let err = sm
        .follow_up_session(&Context::background(), "does-not-exist", &[msg("x")], "")
        .await
        .unwrap_err();
    assert!(is_session_error(&err, SessionError::SessionNotRunning));
}

/// Go TestFollowUpSession_UsesRuntimeQueueWithoutInjector.
#[tokio::test]
async fn follow_up_session_uses_runtime_queue_without_injector() {
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let fake = Arc::new(TestRuntime::default());
    let (sm, _) = new_test_session_manager(&sess, fake.clone()).await;
    sm.follow_up_session(&Context::background(), &id, &[msg("queued")], "")
        .await
        .unwrap();
    assert_eq!(*fake.follow_ups.lock().unwrap(), vec!["queued"]);
}

/// Go TestExportSessionForRecovery_IncludesErrors.
#[tokio::test]
async fn export_session_for_recovery_includes_errors() {
    let store = Arc::new(InMemorySessionStore::new());
    let mut sess = Session::new();
    sess.add_message(Message::user("hi"));
    store.add_session(&sess).await.unwrap();
    store
        .add_error(
            &sess.id,
            &SessionItemError {
                message: "the conversation has exceeded the model's context window".into(),
                code: "context_exceeded".into(),
                agent_name: "root".into(),
                created_at: String::new(),
            },
        )
        .await
        .unwrap();
    let sm = manager(store).await;
    let export = sm
        .export_session_for_recovery(&Context::background(), &sess.id)
        .await
        .unwrap();
    let errs = export["errors"]
        .as_array()
        .expect("export must carry recorded errors");
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0]["code"], "context_exceeded");
    assert_eq!(
        export["messages"].as_array().unwrap().len(),
        1,
        "error items must not leak into messages"
    );
}

/// Go TestExportSessionForRecovery_OmitsErrorsKeyWhenNone.
#[tokio::test]
async fn export_session_for_recovery_omits_errors_key_when_none() {
    let store = Arc::new(InMemorySessionStore::new());
    let mut sess = Session::new();
    sess.add_message(Message::user("hi"));
    store.add_session(&sess).await.unwrap();
    let sm = manager(store).await;
    let export = sm
        .export_session_for_recovery(&Context::background(), &sess.id)
        .await
        .unwrap();
    assert!(!export.contains_key("errors"));
}

/// Go TestElicitationEndpoint_RoutesAnswerToSessionRuntime (driven
/// through the router instead of calling the handler directly).
#[tokio::test]
async fn elicitation_endpoint_routes_answer_to_session_runtime() {
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let fake = Arc::new(TestRuntime::default());
    let (sm, _) = new_test_session_manager(&sess, fake.clone()).await;
    let router = crate::routes::Server::new_with_manager(sm, String::new()).router();
    let (status, body) = send(
        &router,
        json_request(
            "POST",
            &format!("/api/sessions/{id}/elicitation"),
            json!({"action": "accept", "content": {"confirmed": true}, "elicitation_id": "eid-42"}),
        ),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    let calls = fake.elicitations.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, ElicitationAction::Accept);
    assert_eq!(
        calls[0].1, "eid-42",
        "the elicitation_id must reach the runtime"
    );
}

/// Go TestResumeSession_NormalizesLegacyVerbs (5 rows).
#[tokio::test]
async fn resume_session_normalizes_legacy_verbs() {
    for (confirmation, want_type, want_policy) in [
        (
            "approve-safe",
            ResumeType::ApproveBalanced,
            SafetyPolicy::Balanced,
        ),
        (
            "approve-safer",
            ResumeType::ApproveBalanced,
            SafetyPolicy::Balanced,
        ),
        (
            "approve-session",
            ResumeType::ApproveAutonomous,
            SafetyPolicy::Autonomous,
        ),
        (
            "approve-balanced",
            ResumeType::ApproveBalanced,
            SafetyPolicy::Balanced,
        ),
        (
            "approve-autonomous",
            ResumeType::ApproveAutonomous,
            SafetyPolicy::Autonomous,
        ),
    ] {
        let sess = shared(Session::new().with_id(format!("s-{confirmation}")));
        let id = sess.read().unwrap().id.clone();
        let fake = Arc::new(TestRuntime::default());
        let (sm, _) = new_test_session_manager(&sess, fake.clone()).await;
        sm.resume_session(&Context::background(), &id, confirmation, "", "")
            .await
            .unwrap();
        let resumes = fake.resumes.lock().unwrap();
        assert_eq!(resumes.len(), 1, "{confirmation}");
        assert_eq!(resumes[0].kind, want_type, "{confirmation}");
        assert_eq!(
            sess.read().unwrap().safety_policy,
            want_policy,
            "{confirmation}"
        );
    }
}

/// Go TestSetSessionSafetyPolicy_NormalizesAndDowngrades.
#[tokio::test]
async fn set_session_safety_policy_normalizes_and_downgrades() {
    let sess = shared(Session::new().with_id("s1"));
    let (sm, _) = new_test_session_manager(&sess, Arc::new(TestRuntime::default())).await;
    let ctx = Context::background();
    let policy = || sess.read().unwrap().safety_policy;
    let approved = || sess.read().unwrap().tools_approved;

    sm.set_session_safety_policy(&ctx, "s1", "safe-auto")
        .await
        .unwrap();
    assert_eq!(policy(), SafetyPolicy::Balanced);

    sm.set_session_safety_policy(&ctx, "s1", "autonomous")
        .await
        .unwrap();
    assert!(approved());

    sm.set_session_safety_policy(&ctx, "s1", "strict")
        .await
        .unwrap();
    assert_eq!(policy(), SafetyPolicy::Strict);
    assert!(!approved());

    sm.set_session_safety_policy(&ctx, "s1", "restricted")
        .await
        .unwrap();
    assert_eq!(policy(), SafetyPolicy::Restricted);
    assert!(!approved());

    assert!(sm
        .set_session_safety_policy(&ctx, "s1", "bogus")
        .await
        .is_err());
}

fn gordon_key(tag: &str) -> String {
    url::form_urlencoded::byte_serialize(
        format!("http://localhost:7777/gordon-agent?gordonTag={tag}&desktopVersion=4.81.0&origin=desktop")
            .as_bytes(),
    )
    .collect()
}

async fn source_manager(entries: &[(String, &str)]) -> Arc<super::SessionManager> {
    let mut sources = Sources::new();
    for (key, name) in entries {
        sources.insert(
            key.clone(),
            new_bytes_source(*name, name.as_bytes().to_vec()),
        );
    }
    manager_with_sources(Arc::new(InMemorySessionStore::new()), sources).await
}

fn not_found(err: &Error) -> bool {
    is_session_error(err, SessionError::AgentNotFound)
        && err.to_string().contains("agent not found")
}

/// Go TestResolveSource_ExactMatchPreferred.
#[tokio::test]
async fn resolve_source_exact_match_preferred() {
    let sm = source_manager(&[
        (gordon_key("v9-light"), "light"),
        (gordon_key("v9-dev"), "dev"),
    ])
    .await;
    assert_eq!(
        sm.resolve_source(&gordon_key("v9-dev")).unwrap().name(),
        "dev"
    );
}

/// Go TestResolveSource_FallbackAcrossTag.
#[tokio::test]
async fn resolve_source_fallback_across_tag() {
    let sm = source_manager(&[(gordon_key("v9-dev"), "dev")]).await;
    assert_eq!(
        sm.resolve_source(&gordon_key("v9-light")).unwrap().name(),
        "dev",
        "an old session's tagged ref should resolve to the live source"
    );
}

/// Go TestResolveSource_AmbiguousFallbackFails.
#[tokio::test]
async fn resolve_source_ambiguous_fallback_fails() {
    let sm = source_manager(&[
        (gordon_key("v9-light"), "light"),
        (gordon_key("v9-dev"), "dev"),
    ])
    .await;
    let err = sm.resolve_source(&gordon_key("v9-canary")).err().unwrap();
    assert!(not_found(&err), "{err}");
}

/// Go TestResolveSource_NoMatchFails.
#[tokio::test]
async fn resolve_source_no_match_fails() {
    let sm = source_manager(&[(gordon_key("v9-dev"), "dev")]).await;
    let other: String =
        url::form_urlencoded::byte_serialize(b"http://localhost:7777/other-agent?gordonTag=v9-dev")
            .collect();
    let err = sm.resolve_source(&other).err().unwrap();
    assert!(not_found(&err), "{err}");
}

/// Go TestResolveSource_LocalFileKeyExactOnly.
#[tokio::test]
async fn resolve_source_local_file_key_exact_only() {
    let sm = source_manager(&[("my-agent".to_string(), "my-agent")]).await;
    assert_eq!(sm.resolve_source("my-agent").unwrap().name(), "my-agent");
    assert!(sm.resolve_source("other-agent").is_err());
}

/// Additive: a cold RunSession on an unknown agent source fails with the
/// AgentNotFound sentinel before any runtime is built (Go runtimeForSession
/// → loadTeamWithConfig → resolveSource).
#[tokio::test]
async fn run_session_unknown_agent_source_is_not_found() {
    let store = Arc::new(InMemorySessionStore::new());
    let sess = Session::new();
    store.add_session(&sess).await.unwrap();
    let sm = manager(store).await;
    let err = sm
        .run_session(
            &Context::background(),
            &sess.id,
            "missing.yaml",
            "",
            vec![msg("hi")],
            "",
        )
        .await
        .err()
        .unwrap();
    assert!(not_found(&err), "{err}");
    assert!(sm.runtime_sessions.load(&sess.id).is_none());
}
