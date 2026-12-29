//! Ports of `pkg/server/server_attached_test.go`, `server_heartbeat_test.go`,
//! `mcp_oauth_test.go`, `summary_validation_test.go` and the handler cases
//! of `server_test.go`.
//!
//! Harness deviations (docs/port/server.md §5): Go drives a real listener
//! with `net/http`; the ports drive the router through `oneshot` and read
//! SSE bodies incrementally ([`SseReader`]). Go's event logs carry `any`
//! payloads (`map{"type": name}`); ruagent's log is typed, so named events
//! ride as warnings whose message is the label ([`labelled`]/[`label`]).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use axum::Router;
use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage};
use ruagent_core::Context;
use ruagent_runtime::runtime::QueueStatus;
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Message, Session};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use super::handlers::{validate_summary_attribution, MAX_SUMMARY_MODEL_NAME_LEN};
use super::Server;
use crate::api::{AddSummaryRequest, SessionSnapshotResponse, SessionStatusResponse};
use crate::eventlog::EventLog;
use crate::session_manager::{PumpedEventLog, SendFn, SessionManager};
use crate::test_support::*;

fn router(sm: &Arc<SessionManager>) -> Router {
    Server::new_with_manager(Arc::clone(sm), String::new()).router()
}

async fn attached(
    sess: Session,
    rt: TestRuntime,
) -> (Arc<SessionManager>, String, Arc<TestRuntime>) {
    let store = Arc::new(InMemorySessionStore::new());
    store.add_session(&sess).await.unwrap();
    let sm = manager(store).await;
    let id = sess.id.clone();
    let rt = Arc::new(rt);
    sm.attach_runtime(&Context::background(), &id, rt.clone(), shared(sess))
        .await;
    (sm, id, rt)
}

type Slot = Arc<Mutex<Option<SendFn>>>;

/// Registers a capturing source and waits until the pump handed over its
/// send function.
async fn register_source(sm: &SessionManager, id: &str) -> SendFn {
    let slot: Slot = Arc::new(Mutex::new(None));
    sm.register_event_source(id, capturing_source(slot.clone()));
    for _ in 0..500 {
        if let Some(send) = slot.lock().unwrap().clone() {
            return send;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("event source never started");
}

async fn wait_seq(sm: &SessionManager, id: &str, want: u64) {
    for _ in 0..1000 {
        if sm.last_event_seq(id) == (want, true) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("last seq never reached {want}");
}

async fn open_sse(router: &Router, path: &str) -> SseReader {
    let res = router.clone().oneshot(request("GET", path)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    SseReader::new(res.into_body())
}

/// Go TestAttachedServer_SteerReachesAttachedRuntime.
#[tokio::test]
async fn attached_server_steer_reaches_attached_runtime() {
    let (sm, id, rt) = attached(Session::new(), TestRuntime::default()).await;
    let (status, body) = send(
        &router(&sm),
        json_request(
            "POST",
            &format!("/api/sessions/{id}/steer"),
            json!({"messages": [{"role": "user", "content": "hello"}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(body.contains("queued"), "{body}");
    assert_eq!(*rt.steers.lock().unwrap(), vec!["hello"]);
}

/// Go TestAttachedServer_QueueStatus.
#[tokio::test]
async fn attached_server_queue_status() {
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let rt = TestRuntime {
        queue: Some(QueueStatus {
            steer_depth: 1,
            steer_capacity: 4,
            followup_depth: 2,
            followup_capacity: 8,
        }),
        ..TestRuntime::default()
    };
    let (sm, _) = new_test_session_manager(&sess, Arc::new(rt)).await;
    let r = router(&sm);
    let (status, body) = send(&r, request("GET", &format!("/api/sessions/{id}/queue"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"steer":{"depth":1,"capacity":4},"followup":{"depth":2,"capacity":8}})
    );
    let (status, body) = send(&r, request("GET", "/api/sessions/unknown/queue")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"message":"session not found or not running"})
    );
}

/// Go TestAttachedServer_EventStreamEmitsRegisteredEvents.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attached_server_event_stream_emits_registered_events() {
    let (sm, id, _) = attached(Session::new(), TestRuntime::default()).await;
    let send_ev = register_source(&sm, &id).await;
    let mut sse = open_sse(&router(&sm), &format!("/api/sessions/{id}/events")).await;
    send_ev(labelled("hello"));
    let got = sse.read(1).await;
    assert!(
        !got[0].0.is_empty(),
        "event must carry an SSE id (sequence number)"
    );
    assert_eq!(label(&got[0].1), "hello");
}

/// Go TestAttachedServer_DeleteSessionStopsEventStream.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attached_server_delete_session_stops_event_stream() {
    let (sm, id, _) = attached(Session::new(), TestRuntime::default()).await;
    let ctx_done = CancellationToken::new();
    let started = CancellationToken::new();
    {
        let (ctx_done, started) = (ctx_done.clone(), started.clone());
        sm.register_event_source(
            &id,
            Arc::new(move |ctx: Context, _send| {
                let (ctx_done, started) = (ctx_done.clone(), started.clone());
                Box::pin(async move {
                    started.cancel();
                    ctx.cancel.cancelled().await;
                    ctx_done.cancel();
                })
            }),
        );
    }
    let r = router(&sm);
    let _sse = open_sse(&r, &format!("/api/sessions/{id}/events")).await;
    tokio::time::timeout(Duration::from_secs(10), started.cancelled())
        .await
        .expect("event source was never invoked");

    sm.delete_session(&Context::background(), &id)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), ctx_done.cancelled())
        .await
        .expect("event source ctx was not cancelled when session was deleted");

    assert!(sm.runtime_sessions.load(&id).is_none());
    assert!(!sm.has_event_source(&id));
    let (status, _) = send(&r, request("GET", &format!("/api/sessions/{id}/events"))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Go TestAttachedServer_StatusEndpointReturnsCurrentState.
#[tokio::test]
async fn attached_server_status_endpoint_returns_current_state() {
    let mut sess = Session::new();
    sess.title = "Test Session".into();
    let (sm, id, _) = attached(sess, TestRuntime::default()).await;
    let (status, body) = send(
        &router(&sm),
        request("GET", &format!("/api/sessions/{id}/status")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let st: SessionStatusResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(st.id, id);
    assert_eq!(st.title, "Test Session");
    assert!(!st.streaming);
}

/// Go TestAttachedServer_FollowUpWhileIdleReturnsQueuedIdle.
#[tokio::test]
async fn attached_server_follow_up_while_idle_returns_queued_idle() {
    let (sm, id, _) = attached(Session::new(), TestRuntime::default()).await;
    let (status, body) = send(
        &router(&sm),
        json_request(
            "POST",
            &format!("/api/sessions/{id}/followup"),
            json!({"messages": [{"role": "user", "content": "hello"}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(body.contains("queued_idle"), "{body}");
}

/// Go TestAttachedServer_ReadyEndpointReturnsImmediately.
#[tokio::test]
async fn attached_server_ready_endpoint_returns_immediately() {
    let (sm, _, _) = attached(Session::new(), TestRuntime::default()).await;
    let (status, body) = send(&router(&sm), request("GET", "/api/ready")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("ready"));
}

/// Go TestAttachedServer_ReadyEndpointTimesOut.
#[tokio::test]
async fn attached_server_ready_endpoint_times_out() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let (status, _) = send(&router(&sm), request("GET", "/api/ready?timeout=100ms")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

/// Go TestAttachedServer_DeleteWithWaitBlocksUntilStreamStops.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attached_server_delete_with_wait_blocks_until_stream_stops() {
    let release = CancellationToken::new();
    let (sm, id, _) = attached(Session::new(), TestRuntime::with_release(release.clone())).await;
    let ctx = Context::background();
    let mut ch = sm
        .run_session(
            &ctx,
            &id,
            "agent",
            "root",
            vec![crate::api::Message {
                content: "hello".into(),
                ..Default::default()
            }],
            "",
        )
        .await
        .unwrap();

    let r = router(&sm);
    let path = format!("/api/sessions/{id}?wait=true&timeout=5s");
    let delete = tokio::spawn(async move { send(&r, request("DELETE", &path)).await });

    // Once deregistered, the DELETE is parked in WaitStopped.
    for _ in 0..2000 {
        if sm.runtime_sessions.load(&id).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(sm.runtime_sessions.load(&id).is_none());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !delete.is_finished(),
        "DELETE returned before the stream exited"
    );

    release.cancel();
    let (status, body) = tokio::time::timeout(Duration::from_secs(10), delete)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("deleted"));
    while ch.recv().await.is_some() {}
}

/// Go TestAttachedServer_EventStreamReplaysFromLastEventID.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attached_server_event_stream_replays_from_last_event_id() {
    let (sm, id, _) = attached(Session::new(), TestRuntime::default()).await;
    let send_ev = register_source(&sm, &id).await;
    for name in ["one", "two", "three"] {
        send_ev(labelled(name));
    }
    wait_seq(&sm, &id, 3).await;

    let mut sse = open_sse(&router(&sm), &format!("/api/sessions/{id}/events?since=1")).await;
    let got = sse.read(2).await;
    let ids: Vec<_> = got.iter().map(|(i, _)| i.as_str()).collect();
    let labels: Vec<_> = got.iter().map(|(_, v)| label(v)).collect();
    assert_eq!(ids, ["2", "3"]);
    assert_eq!(labels, ["two", "three"]);

    // Last-Event-ID is the fallback resume point.
    let mut req = request("GET", &format!("/api/sessions/{id}/events"));
    req.headers_mut()
        .insert("Last-Event-ID", "2".parse().unwrap());
    let res = router(&sm).oneshot(req).await.unwrap();
    let got = SseReader::new(res.into_body()).read(1).await;
    assert_eq!(got[0].0, "3");
}

/// Go TestAttachedServer_EventStreamSignalsGapWhenResumePointEvicted.
#[tokio::test]
async fn attached_server_event_stream_signals_gap_when_resume_point_evicted() {
    let (sm, id, _) = attached(Session::new(), TestRuntime::default()).await;
    let log = Arc::new(EventLog::new(2));
    sm.event_logs.store(
        id.clone(),
        Arc::new(PumpedEventLog {
            log: log.clone(),
            cancel: Arc::new(|| {}),
            lazy: false,
        }),
    );
    for name in ["a", "b", "c", "d"] {
        log.append(labelled(name));
    }
    let mut sse = open_sse(&router(&sm), &format!("/api/sessions/{id}/events?since=1")).await;
    let got = sse.read(3).await;
    let ids: Vec<_> = got.iter().map(|(i, _)| i.as_str()).collect();
    let labels: Vec<_> = got.iter().map(|(_, v)| label(v)).collect();
    assert_eq!(ids, ["", "3", "4"]);
    assert_eq!(labels, ["gap", "c", "d"]);
}

/// Go TestAttachedServer_SnapshotReturnsStateAndLastEventSeq.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attached_server_snapshot_returns_state_and_last_event_seq() {
    let mut sess = Session::new();
    sess.title = "Snapshot Test".into();
    sess.add_message(Message::user("hello"));
    let (sm, id, _) = attached(sess, TestRuntime::default()).await;
    let send_ev = register_source(&sm, &id).await;
    send_ev(labelled("one"));
    send_ev(labelled("two"));
    wait_seq(&sm, &id, 2).await;

    let r = router(&sm);
    let (status, body) = send(&r, request("GET", &format!("/api/sessions/{id}/snapshot"))).await;
    assert_eq!(status, StatusCode::OK);
    let snap: SessionSnapshotResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(snap.id, id);
    assert_eq!(snap.title, "Snapshot Test");
    assert!(!snap.streaming);
    assert_eq!(snap.messages.as_ref().map(Vec::len), Some(1));
    assert_eq!(snap.last_event_seq, 2);

    send_ev(labelled("three"));
    let mut sse = open_sse(
        &r,
        &format!("/api/sessions/{id}/events?since={}", snap.last_event_seq),
    )
    .await;
    let got = sse.read(1).await;
    assert_eq!(got[0].0, "3");
    assert_eq!(label(&got[0].1), "three");
}

/// Go TestAttachedServer_DeleteEmitsSessionExited.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attached_server_delete_emits_session_exited() {
    let (sm, id, _) = attached(Session::new(), TestRuntime::default()).await;
    let send_ev = register_source(&sm, &id).await;
    send_ev(labelled("hello"));
    let mut sse = open_sse(&router(&sm), &format!("/api/sessions/{id}/events")).await;
    assert_eq!(label(&sse.read(1).await[0].1), "hello");
    sm.delete_session(&Context::background(), &id)
        .await
        .unwrap();
    assert_eq!(label(&sse.read(1).await[0].1), "session_exited");
}

/// Go TestAttachedServer_FollowUpIdempotencyKeyDedupes.
#[tokio::test]
async fn attached_server_follow_up_idempotency_key_dedupes() {
    let (sm, id, _) = attached(Session::new(), TestRuntime::default()).await;
    let delivered = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let delivered = delivered.clone();
        sm.register_follow_up_injector(
            &id,
            Arc::new(move |_ctx, content| delivered.lock().unwrap().push(content)),
        );
    }
    let r = router(&sm);
    let post = || {
        let mut req = json_request(
            "POST",
            &format!("/api/sessions/{id}/followup"),
            json!({"messages": [{"role": "user", "content": "do it"}]}),
        );
        req.headers_mut()
            .insert("Idempotency-Key", "retry-1".parse().unwrap());
        req
    };
    let (_, first) = send(&r, post()).await;
    let first: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(first["duplicate"], false);
    let (_, second) = send(&r, post()).await;
    let second: Value = serde_json::from_str(&second).unwrap();
    assert_eq!(second["duplicate"], true);
    assert_eq!(second["status"], "duplicate");
    assert_eq!(*delivered.lock().unwrap(), vec!["do it"]);
}

/// Go TestAttachedServer_StatusWaitBlocksUntilAttached.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attached_server_status_wait_blocks_until_attached() {
    let store = Arc::new(InMemorySessionStore::new());
    let mut sess = Session::new();
    sess.title = "Pending".into();
    store.add_session(&sess).await.unwrap();
    let sm = manager(store).await;
    let id = sess.id.clone();
    {
        let sm = sm.clone();
        let id = id.clone();
        tokio::spawn(async move {
            sm.attach_runtime(
                &Context::background(),
                &id,
                Arc::new(TestRuntime::default()),
                shared(sess),
            )
            .await;
        });
    }
    let (status, body) = send(
        &router(&sm),
        request("GET", &format!("/api/sessions/{id}/status?wait=5s")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let st: SessionStatusResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(st.id, id);
    assert_eq!(st.title, "Pending");
}

/// Go TestAttachedServer_StatusWaitTimesOut.
#[tokio::test]
async fn attached_server_status_wait_times_out() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let (status, _) = send(
        &router(&sm),
        request("GET", "/api/sessions/never/status?wait=100ms"),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

/// Go TestAttachedServer_EventStreamSendsHeartbeats.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attached_server_event_stream_sends_heartbeats() {
    let (sm, id, _) = attached(Session::new(), TestRuntime::default()).await;
    let _send = register_source(&sm, &id).await;
    let r = Server::build(sm.clone(), String::new(), Duration::from_millis(10)).router();
    let mut sse = open_sse(&r, &format!("/api/sessions/{id}/events")).await;
    let mut seen = 0;
    while seen < 2 {
        let line = sse.line().await;
        if line.trim().is_empty() {
            continue;
        }
        assert_eq!(line.trim(), ": ping");
        seen += 1;
    }
}

/// Go TestAttachedServer_SnapshotReportsAggregateCost.
#[tokio::test]
async fn attached_server_snapshot_reports_aggregate_cost() {
    let mut sess = Session::new();
    sess.add_message(Message::user("hello"));
    for (content, cost) in [("a", 0.25), ("b", 0.50)] {
        sess.add_message(Message::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                content: content.into(),
                cost,
                ..ChatMessage::default()
            },
        ));
    }
    let (sm, id, _) = attached(sess, TestRuntime::default()).await;
    let (_, body) = send(
        &router(&sm),
        request("GET", &format!("/api/sessions/{id}/snapshot")),
    )
    .await;
    let snap: SessionSnapshotResponse = serde_json::from_str(&body).unwrap();
    assert!((snap.cost - 0.75).abs() < 1e-9, "cost {}", snap.cost);
}

/// Go TestAttachedServer_SnapshotUnknownSessionCarriesErrorCode.
#[tokio::test]
async fn attached_server_snapshot_unknown_session_carries_error_code() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let (status, body) = send(&router(&sm), request("GET", "/api/sessions/nope/snapshot")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["code"], crate::api::ERR_CODE_UNKNOWN_SESSION);
}

/// Go TestMcpOAuthCb_Unknown / _NoState / _NoCode.
#[tokio::test]
async fn mcp_oauth_callback_statuses() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let r = router(&sm);
    for (query, want) in [
        ("state=unknown-state&code=abc", StatusCode::NOT_FOUND),
        ("code=abc", StatusCode::BAD_REQUEST),
        ("state=some-state", StatusCode::BAD_REQUEST),
    ] {
        let (status, _) = send(
            &r,
            request("POST", &format!("/api/mcp-oauth/callback?{query}")),
        )
        .await;
        assert_eq!(status, want, "{query}");
    }
}

/// Go TestValidateSummaryAttribution (5 subtests).
#[test]
fn validate_summary_attribution_cases() {
    let usage = |f: fn(&mut Usage)| {
        let mut u = Usage::default();
        f(&mut u);
        Some(u)
    };
    let mut req = AddSummaryRequest {
        model: "openai/gpt-4o-mini".into(),
        usage: usage(|u| u.input_tokens = 10),
        ..Default::default()
    };
    assert!(validate_summary_attribution(&mut req).is_ok());
    assert!(req.usage.is_some());

    let mut req = AddSummaryRequest {
        usage: Some(Usage::default()),
        ..Default::default()
    };
    assert!(validate_summary_attribution(&mut req).is_ok());
    assert!(req.usage.is_none(), "zero usage must look like no usage");

    let mut req = AddSummaryRequest {
        usage: usage(|u| u.output_tokens = -1),
        ..Default::default()
    };
    assert!(validate_summary_attribution(&mut req).is_err());

    let mut req = AddSummaryRequest {
        model: "a".repeat(MAX_SUMMARY_MODEL_NAME_LEN + 1),
        ..Default::default()
    };
    assert!(validate_summary_attribution(&mut req).is_err());

    let mut req = AddSummaryRequest {
        model: "gpt\x1b[31m".into(),
        ..Default::default()
    };
    assert!(validate_summary_attribution(&mut req).is_err());
}

/// Go TestServer_UpdateSessionTitle (server_test.go).
#[tokio::test]
async fn server_update_session_title() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let r = router(&sm);
    let (status, body) = send(&r, json_request("POST", "/api/sessions", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert!(!id.is_empty());

    let (status, body) = send(
        &r,
        json_request(
            "PATCH",
            &format!("/api/sessions/{id}/title"),
            json!({"title": "My Custom Title"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["id"], id.as_str());
    assert_eq!(v["title"], "My Custom Title");

    let (_, body) = send(&r, request("GET", &format!("/api/sessions/{id}"))).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["title"], "My Custom Title");

    // Additive: a blank title is a 400 (server.go:487).
    let (status, _) = send(
        &r,
        json_request(
            "PATCH",
            &format!("/api/sessions/{id}/title"),
            json!({"title": "  "}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// Go TestServer_ForkSession (server_test.go).
#[tokio::test]
async fn server_fork_session() {
    let store = Arc::new(InMemorySessionStore::new());
    let mut parent = Session::new();
    parent.title = "Original".into();
    parent.add_message(Message::user("hello"));
    parent.add_message(Message::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            content: "hi there".into(),
            ..ChatMessage::default()
        },
    ));
    parent.add_message(Message::user("ignore me"));
    store.add_session(&parent).await.unwrap();
    let sm = manager(store).await;
    let r = router(&sm);

    let path = format!("/api/sessions/{}/fork", parent.id);
    let (status, body) = send(
        &r,
        json_request("POST", &path, json!({"user_message_index": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let forked: Value = serde_json::from_str(&body).unwrap();
    let fid = forked["id"].as_str().unwrap().to_string();
    assert_ne!(fid, parent.id);
    assert_eq!(forked["title"], "Original (fork 1)");
    let msgs = forked["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["message"]["content"], "hello");
    assert_eq!(msgs[1]["message"]["content"], "hi there");

    let (_, body) = send(&r, request("GET", &format!("/api/sessions/{fid}"))).await;
    let fetched: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(fetched["id"], fid.as_str());
    assert_eq!(fetched["title"], "Original (fork 1)");

    let (status, body) = send(
        &r,
        json_request("POST", &path, json!({"user_message_index": 99})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// Go TestServer_CreateSessionWorkingDirDotDotRejected.
#[tokio::test]
async fn server_create_session_working_dir_dotdot_rejected() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let dir = tempfile::tempdir().unwrap();
    let wd = format!("{}{}..", dir.path().display(), std::path::MAIN_SEPARATOR);
    let (status, body) = send(
        &router(&sm),
        json_request("POST", "/api/sessions", json!({"working_dir": wd})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains(r#"must not contain "..""#),
        "{body}"
    );
    assert!(sm
        .get_sessions(&Context::background())
        .await
        .unwrap()
        .is_empty());
}

/// Go TestServer_CreateSessionWorkingDirWithSeparators.
#[tokio::test]
async fn server_create_session_working_dir_with_separators() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let dir = tempfile::tempdir().unwrap();
    let wd = dir.path().display().to_string();
    assert!(wd.contains(['/', '\\']));
    let (status, body) = send(
        &router(&sm),
        json_request("POST", "/api/sessions", json!({"working_dir": wd})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    let id = created["id"].as_str().unwrap();
    assert!(!id.is_empty());
    assert_eq!(created["working_dir"], wd.as_str());
    let stored = sm.get_session(&Context::background(), id).await.unwrap();
    assert_eq!(stored.working_dir, wd);
}

fn oversized_request(path: &str, len: usize) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method("POST")
        .uri(format!("http://localhost:8080{path}"))
        .header(axum::http::header::HOST, "localhost:8080")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(axum::http::header::CONTENT_LENGTH, len.to_string())
        .body(axum::body::Body::from(vec![b'a'; len]))
        .unwrap()
}

/// Go TestServer_OversizedBodyRejected.
#[tokio::test]
async fn server_oversized_body_rejected() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let len = super::DEFAULT_MAX_REQUEST_BYTES as usize + 1;
    let (status, _) = send(&router(&sm), oversized_request("/api/sessions", len)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

/// Go TestServer_MaxRequestBytesOption (2 subtests).
#[tokio::test]
async fn server_max_request_bytes_option() {
    let sm = manager(Arc::new(InMemorySessionStore::new())).await;
    let r =
        Server::new_with_options(sm, String::new(), &[super::with_max_request_bytes(16)]).router();
    for (body, want) in [
        ("{}", StatusCode::BAD_REQUEST),
        (
            r#"{"message":{"role":"user","content":"exceeds the cap"}}"#,
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("http://localhost:8080/api/sessions/abc/messages")
            .header(axum::http::header::HOST, "localhost:8080")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(body))
            .unwrap();
        let (status, text) = send(&r, req).await;
        assert_eq!(status, want, "{body}: {text}");
    }
}

/// Go TestServer_WithMaxRequestBytesZeroFallback (n=0, n=-1).
#[tokio::test]
async fn server_with_max_request_bytes_zero_fallback() {
    for n in [0, -1] {
        let sm = manager(Arc::new(InMemorySessionStore::new())).await;
        let r = Server::new_with_options(sm, String::new(), &[super::with_max_request_bytes(n)])
            .router();
        let len = super::DEFAULT_MAX_REQUEST_BYTES as usize + 1;
        let (status, _) = send(&r, oversized_request("/api/sessions", len)).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "n={n}");
    }
}

/// Additive: the `TestRuntime` stream counter stays balanced across runs
/// (guards the fixture the RunSession ports rely on).
#[tokio::test]
async fn test_runtime_counter_balances() {
    let rt = Arc::new(TestRuntime::default());
    let sess = shared(Session::new());
    let (sm, _) = new_test_session_manager(&sess, rt.clone()).await;
    let id = sess.read().unwrap().id.clone();
    let mut ch = sm
        .run_session(&Context::background(), &id, "agent", "root", Vec::new(), "")
        .await
        .unwrap();
    while ch.recv().await.is_some() {}
    assert_eq!(rt.concurrent.load(Ordering::SeqCst), 0);
    assert_eq!(rt.runs.load(Ordering::SeqCst), 1);
}
