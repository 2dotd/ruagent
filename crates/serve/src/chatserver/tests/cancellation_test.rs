//! Port of `pkg/chatserver/cancellation_test.go` (docker-agent,
//! read-only).
//!
//! Deviations:
//! - Go builds a real `LocalRuntime` with a `cancelingHarness` (codex
//!   harness config) to produce the cancellation; the harness/team-load
//!   pipeline is pending (ledger seam 3), so the port uses a stub runner
//!   hook reproducing the runtime's observable event sequence: a
//!   `StreamStopped` with reason `canceled` and **no** `ErrorEvent`. The
//!   server-side behaviour under test (no commit, error envelope, runtime
//!   recycling, retry) is exercised unchanged.
//! - Go's `recordingRunner` event log becomes the hook's own recorded
//!   event vec.
//! - Go's `failingCancellationWriter` (every `Write` fails; the test reads
//!   `attempted`) becomes a [`TerminalGate`] that records the bytes it is
//!   shown and returns false. Because the port gates only terminal frames
//!   (Go's `terminalWriter` content check), the "attempted" body is
//!   reconstructed as `recorded terminal frames + streamed body` — the
//!   union is exactly what Go's writer saw.
//! - Go's test-owned `context.WithCancel` becomes the per-request
//!   `Context` the request-timeout middleware creates; the hook captures
//!   its cancellation token so the test can assert it fired.
//! - Go's `startChat` goroutine + `done` channel becomes the pinned
//!   oneshot future driven concurrently through `tokio::select!`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures::future::BoxFuture;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::Context;
use ruagent_runtime::runtime::loop_steps::{TURN_END_REASON_CANCELED, TURN_END_REASON_NORMAL};
use ruagent_runtime::runtime::Event;
use ruagent_runtime::session::{Message as SessionMessage, SafetyPolicy, Session, SharedSession};

use crate::chatserver::agent::{AgentEmit, AgentPolicy, run_agent_loop};
use crate::chatserver::conversations::ConversationStore;
use crate::chatserver::conversation_lock::ConversationLockSet;
use crate::chatserver::runtime_pool::{RuntimePool, RuntimeRunner, err_invalid_runtime};
use crate::chatserver::server::{Options, Server, TerminalGate, new_router};
use crate::chatserver::tests::stubs::StubRunner;

/// Go `failingCancellationWriter`: records every terminal write attempt and
/// fails it ("client disconnected").
///
/// Go installs the failing writer per-request (`startChat(handler, writer,
/// …)`), so the retry talks to a fresh recorder. The port's gate is
/// server-wide (deviation 13), so "first call only" reproduces that: the
/// cancelled request's write fails, later requests write ungated. Frames
/// the gate passes move from `attempted` into the response body — the
/// union the assertions read is identical either way.
#[derive(Default)]
struct FailingGate {
    attempted: Mutex<Vec<u8>>,
    fired: AtomicBool,
}

impl TerminalGate for FailingGate {
    fn before_terminal(&self, bytes: &[u8]) -> BoxFuture<'_, bool> {
        if self.fired.swap(true, Ordering::SeqCst) {
            return Box::pin(std::future::ready(true));
        }
        self.attempted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(bytes);
        Box::pin(std::future::ready(false))
    }
}

fn assistant_msg(content: &str) -> SessionMessage {
    SessionMessage {
        message: ChatMessage::assistant(content),
        ..Default::default()
    }
}

fn user_msg(content: &str) -> SessionMessage {
    SessionMessage {
        message: ChatMessage::user(content),
        ..Default::default()
    }
}

/// Server with the pool seeded with `rt` (Go: `newRuntimePool` + `Put`)
/// and the conversation store wired, no team/runtime of its own.
fn new_cancel_server(rt: Arc<dyn RuntimeRunner>) -> Server {
    let server = Server {
        policy: AgentPolicy {
            exposed: vec!["root".to_string()],
            fallback: "root".to_string(),
        },
        safety: SafetyPolicy::default(),
        conversations: ConversationStore::new(8, Duration::from_secs(60 * 60)),
        conversation_locks: ConversationLockSet::new(),
        runtimes: RuntimePool::new(Arc::new(|_| Err(err_invalid_runtime())), 1),
        working_dir: String::new(),
        terminal_gate: None,
    };
    server.runtimes.put("root", Some(rt));
    server
}

fn seed_conversation(server: &Server) -> SharedSession {
    let seed: SharedSession = Arc::new(RwLock::new(Session::new()));
    seed.write()
        .unwrap()
        .add_message(user_msg("seed"));
    server.conversations.put("conversation", Arc::clone(&seed));
    seed
}

/// Go `chatRequest(t, user, stream)`.
fn chat_request(user: &str, stream: bool) -> Request<Body> {
    let body = format!(
        r#"{{"model":"client-model","messages":[{{"role":"user","content":{}}}],"stream":{},"stream_options":{{"include_usage":true}}}}"#,
        serde_json::to_string(user).expect("quote"),
        stream
    );
    Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("x-conversation-id", "conversation")
        .body(Body::from(body))
        .expect("valid request")
}

async fn response_parts(res: axum::response::Response) -> (StatusCode, String) {
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 4 << 20)
        .await
        .expect("response body");
    (status, String::from_utf8(bytes.to_vec()).expect("utf8 body"))
}

/// Go `TestChatCompletionCancellationDoesNotCommit` (one
/// stream×failingWriter subcase).
async fn cancellation_case(stream: bool, failing_writer: bool) {
    let cancel_slot: Arc<Mutex<Option<CancellationToken>>> = Arc::new(Mutex::new(None));
    let recorded: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));

    // Go's cancelingHarness + real runtime: prompts ending in "interrupted"
    // emit partial text, cancel the request context, and drain through a
    // canceled stop event (no ErrorEvent); everything else answers.
    let runner = StubRunner::default();
    {
        let cancel_slot = Arc::clone(&cancel_slot);
        let recorded = Arc::clone(&recorded);
        *runner
            .0
            .run_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move |ctx, sess, tx| {
            *cancel_slot.lock().unwrap() = Some(ctx.cancel.clone());
            let (id, last_user) = {
                let s = sess.read().unwrap();
                (s.id.clone(), s.get_last_user_message_content())
            };
            let send = |ev: Event| {
                recorded.lock().unwrap().push(ev.clone());
                let _ = tx.send(ev);
            };
            if last_user.ends_with("interrupted") {
                send(Event::agent_choice("root", &id, "partial", ""));
                ctx.cancel.cancel();
                send(Event::stream_stopped(
                    &id,
                    "root",
                    TURN_END_REASON_CANCELED,
                    None,
                ));
            } else {
                sess.write().unwrap().add_message(assistant_msg("answer"));
                send(Event::agent_choice("root", &id, "answer", ""));
                send(Event::stream_stopped(
                    &id,
                    "root",
                    TURN_END_REASON_NORMAL,
                    None,
                ));
            }
        }));
    }
    let rt: Arc<dyn RuntimeRunner> = Arc::new(runner);

    let gate = Arc::new(FailingGate::default());
    let mut server = new_cancel_server(Arc::clone(&rt));
    if failing_writer {
        server.terminal_gate = Some(Arc::clone(&gate) as Arc<dyn TerminalGate>);
    }
    let server = Arc::new(server);
    let seed = seed_conversation(&server);

    let router = new_router(Arc::clone(&server), &Options::default());
    let res = router.clone().oneshot(chat_request("interrupted", stream)).await.unwrap();
    let (status, body) = response_parts(res).await;

    // Go: require.ErrorIs(t, ctx.Err(), context.Canceled).
    let token = cancel_slot
        .lock()
        .unwrap()
        .clone()
        .expect("the hook captured the request context");
    assert!(token.is_cancelled(), "the cancellation must reach the request context");

    // Cancellation must not advance the cached turn.
    let cached = server.conversations.get("conversation").expect("cached");
    assert!(
        Arc::ptr_eq(&seed, &cached),
        "cancellation must not advance the cached turn"
    );
    assert_eq!(seed.read().unwrap().get_last_user_message_content(), "seed");
    assert_eq!(seed.read().unwrap().own_message_count(), 1);

    // The real runtime reports cancellation without an ErrorEvent and is
    // drained through its terminal event.
    {
        let events = recorded.lock().unwrap();
        assert!(
            !events.iter().any(|ev| matches!(ev, Event::Error { .. })),
            "the real runtime reports cancellation without an ErrorEvent"
        );
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, Event::StreamStopped { .. })),
            "the runtime must be drained through its terminal event"
        );
        for ev in events.iter() {
            if let Event::StreamStopped { reason, .. } = ev {
                assert_eq!(reason, TURN_END_REASON_CANCELED);
            }
        }
    }

    // Response shape: error envelope, cancellation text, never "stop".
    let attempted = if failing_writer {
        format!(
            "{}{}",
            String::from_utf8_lossy(&gate.attempted.lock().unwrap()),
            body
        )
    } else {
        body.clone()
    };
    assert!(
        attempted.contains("\"error\":"),
        "body must carry the error envelope: {attempted}"
    );
    assert!(
        attempted.contains("context canceled"),
        "body must carry the cancellation text: {attempted}"
    );
    assert!(
        !attempted.contains("\"finish_reason\":\"stop\""),
        "a canceled run never reports stop: {attempted}"
    );
    if stream {
        assert!(
            attempted.contains("\"finish_reason\":\"error\""),
            "stream must report the error finish reason: {attempted}"
        );
        assert!(
            attempted.contains("data: [DONE]\n\n"),
            "stream must terminate: {attempted}"
        );
    } else {
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    // The canceled runtime returns to the pool and stays reusable.
    assert_eq!(
        server.runtimes.idle_len("root"),
        1,
        "the runtime must be recycled after cancellation"
    );
    let pooled = server.runtimes.take_idle("root").expect("pooled");
    assert!(Arc::ptr_eq(&pooled, &rt));
    server.runtimes.put("root", Some(pooled));

    // Retry against the unchanged cache succeeds.
    let res = router.oneshot(chat_request("retry", stream)).await.unwrap();
    let (status, body) = response_parts(res).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("\"content\":\"answer\""),
        "retry must answer: {body}"
    );
    assert!(
        !body.contains("\"error\":"),
        "retry must not error: {body}"
    );
    assert_eq!(
        server.conversations
            .get("conversation")
            .expect("cached")
            .read()
            .unwrap()
            .get_last_user_message_content(),
        "retry"
    );
    let pooled = server.runtimes.take_idle("root").expect("pooled");
    assert!(
        Arc::ptr_eq(&pooled, &rt),
        "the canceled runtime must remain reusable"
    );
}

#[tokio::test]
async fn test_chat_completion_cancellation_does_not_commit_nonstream_recorder() {
    cancellation_case(false, false).await;
}

#[tokio::test]
async fn test_chat_completion_cancellation_does_not_commit_nonstream_failing_writer() {
    cancellation_case(false, true).await;
}

#[tokio::test]
async fn test_chat_completion_cancellation_does_not_commit_stream_recorder() {
    cancellation_case(true, false).await;
}

#[tokio::test]
async fn test_chat_completion_cancellation_does_not_commit_stream_failing_writer() {
    cancellation_case(true, true).await;
}

/// Go `TestChatCompletionCancellationDuringCleanupKeepsCompletedTurn` (one
/// stream subcase). The runner completes the turn, then cancels *during*
/// cleanup and blocks the stream open until released: the completed turn
/// must survive, and nothing may commit or recycle before cleanup ends.
async fn cleanup_cancellation_case(stream: bool) {
    let cancel_slot: Arc<Mutex<Option<CancellationToken>>> = Arc::new(Mutex::new(None));
    let (cs_tx, mut cs_rx) = mpsc::channel::<()>(1);
    let (rel_tx, rel_rx) = std::sync::mpsc::channel::<()>();
    // std Receiver is Send-but-not-Sync; the run_hook trait object requires
    // Sync, so the receiving half rides in a Mutex.
    let rel_rx = Arc::new(Mutex::new(rel_rx));

    let runner = StubRunner::default();
    {
        let cancel_slot = Arc::clone(&cancel_slot);
        *runner
            .0
            .run_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move |ctx, sess, tx| {
            *cancel_slot.lock().unwrap() = Some(ctx.cancel.clone());
            sess.write().unwrap().add_message(assistant_msg("answer"));
            let id = sess.read().unwrap().id.clone();
            let _ = tx.send(Event::agent_choice("root", &id, "answer", ""));
            let _ = tx.send(Event::stream_stopped(
                &id,
                "root",
                TURN_END_REASON_NORMAL,
                None,
            ));
            // The second send acknowledges that the stop was processed.
            let _ = tx.send(Event::agent_info("root", "", "", "", 0));
            ctx.cancel.cancel();
            // Std-thread → async test handoff: blocking_send is the
            // tokio-mpsc equivalent of Go's channel send from the harness.
            let _ = cs_tx.blocking_send(());
            // Cleanup is "in progress": the stream stays open, holding the
            // handler inside the run loop.
            let _ = rel_rx.lock().unwrap().recv();
        }));
    }
    let rt: Arc<dyn RuntimeRunner> = Arc::new(runner);
    let server = Arc::new(new_cancel_server(Arc::clone(&rt)));
    let seed = seed_conversation(&server);
    let router = new_router(Arc::clone(&server), &Options::default());

    let req_future = router.oneshot(chat_request("completed", stream));
    tokio::pin!(req_future);
    let cleanup_started = async { cs_rx.recv().await.expect("cleanup to start") };
    tokio::pin!(cleanup_started);
    tokio::select! {
        _ = &mut cleanup_started => {}
        _ = &mut req_future => {
            panic!("handler returned before runtime cleanup finished");
        }
    }

    let token = cancel_slot
        .lock()
        .unwrap()
        .clone()
        .expect("the hook captured the request context");
    assert!(token.is_cancelled());
    let cached = server.conversations.get("conversation").expect("cached");
    assert!(
        Arc::ptr_eq(&seed, &cached),
        "the turn must not commit before cleanup finishes"
    );
    assert_eq!(
        server.runtimes.idle_len("root"),
        0,
        "the runtime must stay owned until channel close"
    );
    let probe = tokio::time::timeout(Duration::from_millis(50), &mut req_future);
    assert!(
        probe.await.is_err(),
        "handler returned before runtime cleanup finished"
    );

    rel_tx.send(()).expect("release cleanup");
    let res = req_future.await.unwrap();
    let (status, body) = response_parts(res).await;

    let cached = server.conversations.get("conversation").expect("committed");
    assert!(!Arc::ptr_eq(&seed, &cached), "the completed turn commits");
    assert_eq!(
        cached.read().unwrap().get_last_user_message_content(),
        "completed"
    );
    assert_eq!(cached.read().unwrap().get_last_assistant_message_content(), "answer");
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("\"finish_reason\":\"stop\""),
        "the completed turn reports stop: {body}"
    );
    assert!(
        !body.contains("\"error\":"),
        "cleanup cancellation must not fail the run: {body}"
    );
    let pooled = server.runtimes.take_idle("root").expect("pooled");
    assert!(Arc::ptr_eq(&pooled, &rt));
}

#[tokio::test]
async fn test_chat_completion_cancellation_during_cleanup_nonstream() {
    cleanup_cancellation_case(false).await;
}

#[tokio::test]
async fn test_chat_completion_cancellation_during_cleanup_stream() {
    cleanup_cancellation_case(true).await;
}

/// Go `TestRunAgentLoopCancellationWithoutErrorEvent` (8 table subcases).
#[tokio::test]
async fn test_run_agent_loop_cancellation_without_error_event() {
    struct Stop {
        session_id: &'static str,
        reason: &'static str,
    }
    let cases: Vec<(&str, bool, Vec<Stop>, bool)> = vec![
        ("already canceled without events", true, vec![], true),
        (
            "root canceled with live context",
            false,
            vec![Stop {
                session_id: "root-session",
                reason: TURN_END_REASON_CANCELED,
            }],
            true,
        ),
        (
            "nested normal cannot mask cancellation",
            true,
            vec![Stop {
                session_id: "nested-session",
                reason: TURN_END_REASON_NORMAL,
            }],
            true,
        ),
        (
            "nested canceled is not root failure",
            false,
            vec![
                Stop {
                    session_id: "nested-session",
                    reason: TURN_END_REASON_CANCELED,
                },
                Stop {
                    session_id: "root-session",
                    reason: TURN_END_REASON_NORMAL,
                },
            ],
            false,
        ),
        (
            "nested canceled cannot replace root success",
            false,
            vec![
                Stop {
                    session_id: "root-session",
                    reason: TURN_END_REASON_NORMAL,
                },
                Stop {
                    session_id: "nested-session",
                    reason: TURN_END_REASON_CANCELED,
                },
            ],
            false,
        ),
        (
            "nested normal cannot replace root cancellation",
            false,
            vec![
                Stop {
                    session_id: "root-session",
                    reason: TURN_END_REASON_CANCELED,
                },
                Stop {
                    session_id: "nested-session",
                    reason: TURN_END_REASON_NORMAL,
                },
            ],
            true,
        ),
        (
            "explicit normal survives canceled context",
            true,
            vec![Stop {
                session_id: "root-session",
                reason: TURN_END_REASON_NORMAL,
            }],
            false,
        ),
        (
            "empty root reason with canceled context",
            true,
            vec![Stop {
                session_id: "root-session",
                reason: "",
            }],
            true,
        ),
    ];
    for (name, canceled, stops, want_err) in cases {
        let ctx = Context::background();
        if canceled {
            ctx.cancel.cancel();
        }
        let mut sess = Session::new();
        sess.id = "root-session".to_string();
        let runner = StubRunner::default();
        runner.set_events(
            stops
                .iter()
                .map(|s| Event::stream_stopped(s.session_id, "root", s.reason, None))
                .collect(),
        );
        let err = run_agent_loop(
            &ctx,
            &runner,
            &Arc::new(RwLock::new(sess)),
            AgentEmit::default(),
        )
        .await
        .err();
        if want_err {
            assert_eq!(
                err.map(|e| e.to_string()),
                Some("context canceled".to_string()),
                "case {name:?}"
            );
        } else {
            assert!(err.is_none(), "case {name:?}: expected success, got {err:?}");
        }
    }
}
