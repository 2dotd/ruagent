//! Port of `pkg/chatserver/lifecycle_test.go` (docker-agent, read-only).
//!
//! The suite pins the ordering contract of `handleChatCompletions`:
//! finalisation (commit + runtime return + lock release) happens *before*
//! the terminal bytes leave the handler, early-error paths release before
//! writing, a run panic discards the runtime, and response values are
//! snapshotted before the runtime is reused.
//!
//! Deviations:
//! - Go installs a gated `http.ResponseWriter` per request
//!   (`terminalWriter`); the port gates via the server-wide
//!   [`TerminalGate`] seam, awaited inside the handler (ledger deviation
//!   5). The gate here fires on the *first* terminal call only and later
//!   calls pass straight through — Go's writer is per-request, so Go's
//!   second request writes ungated while the port's shared gate must not
//!   re-block. Observable outcomes (first request's body, finalisation
//!   ordering, panics) are identical; only "which terminal frames of the
//!   *first* request the recorder keeps in error mode" differs (Go drops
//!   every terminal write, the port drops the first), and no Go assertion
//!   covers that.
//! - Go's `startChat` goroutine + `done` channel becomes `tokio::spawn`
//!   plus the join handle; `recover()`ed panics become `JoinError`
//!   payloads.
//! - Go's `gatedJSONSerializer` pauses *before* JSON encoding; the port's
//!   `respond_json` gate fires *after* encoding (the encoded bytes are the
//!   snapshot either way — the response value is captured before
//!   `finish`, which is what the test observes).
//! - Go's blocking channel waits (`nextStarted`, `waitForChat`) become
//!   std-mpsc handoffs from the stub's worker thread + `spawn_blocking`
//!   / `tokio::time::timeout` on the test side.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use futures::future::BoxFuture;
use tokio::sync::{mpsc, oneshot};
use tower::ServiceExt;

use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::{Context, Result};
use ruagent_runtime::runtime::{ElicitationAction, Event, ResumeRequest};
use ruagent_runtime::session::{Message as SessionMessage, SafetyPolicy, Session, SharedSession};

use crate::chatserver::agent::AgentPolicy;
use crate::chatserver::conversation_lock::ConversationLockSet;
use crate::chatserver::conversations::ConversationStore;
use crate::chatserver::runtime_pool::{err_invalid_runtime, RuntimePool, RuntimeRunner};
use crate::chatserver::server::{new_router, Options, Server, TerminalGate};
use crate::chatserver::tests::stubs::StubRunner;

/// Go `terminalWriter` modes: record normally / fail every terminal write /
/// panic on the terminal write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GateMode {
    Success,
    Error,
    Panic,
}

/// Go `terminalWriter` as a [`TerminalGate`]: the first terminal call
/// signals `entered`, blocks until released, then applies the mode.
struct BlockingGate {
    mode: GateMode,
    entered: mpsc::UnboundedSender<()>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
    fired: AtomicBool,
}

impl TerminalGate for BlockingGate {
    fn before_terminal(&self, _bytes: &[u8]) -> BoxFuture<'_, bool> {
        let mode = self.mode;
        // Only the first (gated request's) terminal call blocks; later
        // requests write ungated, mirroring Go's per-request writer.
        if self.fired.swap(true, Ordering::SeqCst) {
            return Box::pin(std::future::ready(true));
        }
        let rx = self
            .release
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let entered = self.entered.clone();
        Box::pin(async move {
            let _ = entered.send(());
            if let Some(rx) = rx {
                let _ = rx.await;
            }
            match mode {
                GateMode::Success => true,
                GateMode::Error => false,
                GateMode::Panic => panic!("writer panic"),
            }
        })
    }
}

fn new_gate(
    mode: GateMode,
) -> (
    Arc<BlockingGate>,
    mpsc::UnboundedReceiver<()>,
    oneshot::Sender<()>,
) {
    let (entered_tx, entered_rx) = mpsc::unbounded_channel();
    let (release_tx, release_rx) = oneshot::channel();
    (
        Arc::new(BlockingGate {
            mode,
            entered: entered_tx,
            release: Mutex::new(Some(release_rx)),
            fired: AtomicBool::new(false),
        }),
        entered_rx,
        release_tx,
    )
}

/// Server with a failing runtime factory (tests `Put` real runners) and an
/// optional terminal gate.
fn new_life_server(max_idle: i64, gate: Option<Arc<dyn TerminalGate>>) -> Server {
    Server {
        policy: AgentPolicy {
            exposed: vec!["root".to_string()],
            fallback: "root".to_string(),
        },
        safety: SafetyPolicy::default(),
        conversations: ConversationStore::new(8, Duration::from_secs(60 * 60)),
        conversation_locks: ConversationLockSet::new(),
        runtimes: RuntimePool::new(Arc::new(|_| Err(err_invalid_runtime())), max_idle),
        working_dir: String::new(),
        terminal_gate: gate,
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

/// Go `waitForChat(t, writer.entered)` with the 5s gate timeout.
async fn wait_entered(rx: &mut mpsc::UnboundedReceiver<()>, case: &str) {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap_or_else(|_| panic!("{case}: lifecycle gate timed out"))
        .expect("entered signal sender alive");
}

/// A third request onto the locked conversation: must 409 while a run is
/// in flight (Go `assertOverlap`).
async fn overlap_status(router: &Router, case: &str) -> StatusCode {
    let req = chat_request("overlap", false);
    tokio::time::timeout(Duration::from_secs(5), router.clone().oneshot(req))
        .await
        .unwrap_or_else(|_| panic!("{case}: overlap request timed out"))
        .expect("router is infallible")
        .status()
}

/// Go `TestChatCompletionFinalizesBeforeTerminalWrite` (12 subcases:
/// stream × failed × writer mode).
async fn finalizes_case(stream: bool, failed: bool, mode: GateMode) {
    let case = format!("stream={stream}/failed={failed}/writer={mode:?}");

    let (gate, mut entered_rx, release_tx) = new_gate(mode);
    let server = new_life_server(2, Some(gate as Arc<dyn TerminalGate>));
    // Seed the conversation with one user turn (Go: `seed`).
    let seed: SharedSession = Arc::new(RwLock::new(Session::new()));
    seed.write().unwrap().add_message(user_msg("seed"));
    server.conversations.put("conversation", Arc::clone(&seed));
    let server = Arc::new(server);

    // Go's stubRunner onRun: "next" parks until released; everything else
    // answers with tokens 10/20, an AgentChoice, and (when failed) an
    // ErrorEvent, then appends the assistant turn.
    let runner = StubRunner::default();
    let inner = runner.0.clone();
    let (next_started_tx, next_started_rx) = std::sync::mpsc::channel::<SharedSession>();
    let (next_release_tx, next_release_rx) = std::sync::mpsc::channel::<()>();
    // std channel halves are Send-but-not-Sync; the on_run trait object
    // requires Sync, so the halves the closure captures ride in a Mutex.
    let next_started_tx = Arc::new(Mutex::new(next_started_tx));
    let next_release_rx = Arc::new(Mutex::new(next_release_rx));
    runner.set_on_run(move |_ctx, sess| {
        *inner.events.lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        let (id, last_user) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.get_last_user_message_content())
        };
        if last_user == "next" {
            let _ = next_started_tx.lock().unwrap().send(Arc::clone(sess));
            let _ = next_release_rx.lock().unwrap().recv();
        } else {
            {
                let mut s = sess.write().unwrap();
                s.input_tokens = 10;
                s.output_tokens = 20;
            }
            let mut events = vec![Event::agent_choice("root", &id, "answer", "")];
            if failed {
                events.push(Event::error_for_session(&id, "", "run failed"));
            }
            *inner.events.lock().unwrap_or_else(|e| e.into_inner()) = events;
        }
        sess.write().unwrap().add_message(assistant_msg("answer"));
    });
    let rt: Arc<dyn RuntimeRunner> = Arc::new(runner);
    server.runtimes.put("root", Some(Arc::clone(&rt)));

    let router = new_router(Arc::clone(&server), &Options::default());
    let first = {
        let router = router.clone();
        let req = chat_request("first", stream);
        tokio::spawn(async move { router.oneshot(req).await.expect("router is infallible") })
    };
    wait_entered(&mut entered_rx, &case).await;

    // Finalisation already happened while the terminal write is held.
    let cached = server.conversations.get("conversation").expect("cached");
    let want_count = if failed { 1 } else { 3 };
    if failed {
        assert!(
            Arc::ptr_eq(&seed, &cached),
            "{case}: a failed run must not advance the cache"
        );
    } else {
        assert_eq!(
            cached.read().unwrap().get_last_user_message_content(),
            "first",
            "{case}"
        );
    }
    assert_eq!(
        cached.read().unwrap().own_message_count(),
        want_count,
        "{case}"
    );
    assert_eq!(
        server.runtimes.idle_len("root"),
        1,
        "{case}: runtime must be returned before terminal Write"
    );

    // The next request reuses the returned runtime and sees the committed
    // state, then parks before finishing.
    let next = {
        let router = router.clone();
        let req = chat_request("next", false);
        tokio::spawn(async move { router.oneshot(req).await.expect("router is infallible") })
    };
    let next_sess = tokio::task::spawn_blocking(move || next_started_rx.recv())
        .await
        .expect("blocking pool join")
        .expect("next run started");
    assert_eq!(
        next_sess.read().unwrap().own_message_count(),
        want_count + 1,
        "{case}: next run must see the committed state"
    );
    assert_eq!(
        server.runtimes.idle_len("root"),
        0,
        "{case}: next run must reuse the returned runtime"
    );

    assert_eq!(
        overlap_status(&router, &case).await,
        StatusCode::CONFLICT,
        "{case}: overlap must conflict while next is in flight"
    );

    // Release the writer; the first request completes (or panics).
    let _ = release_tx.send(());
    match mode {
        GateMode::Panic => {
            let join = first.await;
            let err = match join {
                Ok(_) => panic!("{case}: panic mode must panic through the handler"),
                Err(e) => e,
            };
            let payload = err.into_panic();
            let msg = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
            assert_eq!(msg, Some("writer panic"), "{case}");
        }
        _ => {
            let res = first
                .await
                .unwrap_or_else(|e| panic!("{case}: first request failed to join: {e:?}"));
            if mode == GateMode::Success {
                let (status, body) = response_parts(res).await;
                if stream {
                    assert!(
                        body.contains("data: [DONE]\n\n"),
                        "{case}: {body}"
                    );
                    assert!(body.contains("\"total_tokens\":30"), "{case}: {body}");
                    if failed {
                        assert!(
                            body.contains("\"finish_reason\":\"error\""),
                            "{case}: {body}"
                        );
                        assert!(
                            body.contains("\"message\":\"run failed\""),
                            "{case}: {body}"
                        );
                    } else {
                        assert!(body.contains("\"finish_reason\":\"stop\""), "{case}: {body}");
                    }
                } else if failed {
                    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{case}");
                    assert!(body.contains("run failed"), "{case}: {body}");
                } else {
                    let v: serde_json::Value =
                        serde_json::from_str(&body).expect("{case}: valid JSON");
                    assert_eq!(v["model"].as_str(), Some("client-model"), "{case}: {body}");
                    assert_eq!(
                        v["choices"][0]["message"]["content"].as_str(),
                        Some("answer"),
                        "{case}: {body}"
                    );
                    assert_eq!(v["usage"]["total_tokens"].as_i64(), Some(30), "{case}: {body}");
                }
            }
        }
    }

    // Still 409 (next in flight), and the finished guard must not return
    // the active runtime a second time.
    assert_eq!(
        overlap_status(&router, &case).await,
        StatusCode::CONFLICT,
        "{case}: overlap must still conflict"
    );
    assert_eq!(
        server.runtimes.idle_len("root"),
        0,
        "{case}: old defer must not return an active runtime twice"
    );

    // Release next: it completes, commits, and returns its runtime.
    let _ = next_release_tx.send(());
    let next_res = next
        .await
        .unwrap_or_else(|e| panic!("{case}: next request failed to join: {e:?}"));
    assert_eq!(next_res.status(), StatusCode::OK, "{case}");
    let cached = server
        .conversations
        .get("conversation")
        .expect("{case}: committed");
    assert_eq!(
        cached.read().unwrap().get_last_user_message_content(),
        "next",
        "{case}"
    );
    assert_eq!(server.runtimes.idle_len("root"), 1, "{case}");
    assert!(
        server.conversation_locks.try_acquire("conversation"),
        "{case}: the lock must be free after both runs finish"
    );
    server.conversation_locks.release("conversation");
}

/// Go `TestChatCompletionFinalizesBeforeTerminalWrite`.
#[tokio::test]
async fn test_chat_completion_finalizes_before_terminal_write() {
    for stream in [false, true] {
        for failed in [false, true] {
            for mode in [GateMode::Success, GateMode::Error, GateMode::Panic] {
                finalizes_case(stream, failed, mode).await;
            }
        }
    }
}

/// Go `TestChatCompletionEarlyErrorReleasesBeforeWrite` (subcases "" and
/// "no runtime"): the 400/500 rejection paths release the lock and runtime
/// *before* the terminal write, and their guard must not release a lock a
/// later owner has acquired.
async fn early_error_case(user: &str, want_status: StatusCode) {
    let (gate, mut entered_rx, release_tx) = new_gate(GateMode::Success);
    let server = Arc::new(new_life_server(0, Some(gate as Arc<dyn TerminalGate>)));
    let router = new_router(Arc::clone(&server), &Options::default());
    let first = {
        let req = chat_request(user, false);
        tokio::spawn(async move { router.oneshot(req).await.expect("router is infallible") })
    };
    wait_entered(&mut entered_rx, user).await;

    // While the terminal write is held, the lock must already be free.
    assert!(
        server.conversation_locks.try_acquire("conversation"),
        "{user:?}: early error must release the lock before the write"
    );
    let _ = release_tx.send(());
    let res = first
        .await
        .unwrap_or_else(|e| panic!("{user:?}: early-error request failed to join: {e:?}"));
    assert_eq!(res.status(), want_status, "{user:?}");

    // The handler's guard (dropped after the test took the lock) must not
    // release the new owner.
    assert!(
        !server.conversation_locks.try_acquire("conversation"),
        "{user:?}: old defer must not release the new owner"
    );
    server.conversation_locks.release("conversation");
    assert!(
        server.conversations.get("conversation").is_none(),
        "{user:?}: an early error must not commit"
    );
}

/// Go `TestChatCompletionEarlyErrorReleasesBeforeWrite`.
#[tokio::test]
async fn test_chat_completion_early_error_releases_before_write() {
    early_error_case("", StatusCode::BAD_REQUEST).await;
    early_error_case("no runtime", StatusCode::INTERNAL_SERVER_ERROR).await;
}

/// Go's `stubRunner{onRun: panic(...)}` — here the panic happens inside
/// `run_stream` itself so it unwinds the handler exactly like Go's
/// synchronous onRun panic through `RunStream`.
struct PanickingRunner;

impl RuntimeRunner for PanickingRunner {
    fn run_stream(&self, _ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        panic!("run panic")
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }
}

/// Go `TestChatCompletionRunPanicDiscardsRuntime`: a panic inside the run
/// escapes the handler, discards the runtime (no recycle), commits nothing,
/// and releases the lock.
#[tokio::test]
async fn test_chat_completion_run_panic_discards_runtime() {
    let server = new_life_server(1, None);
    server.runtimes.put("root", Some(Arc::new(PanickingRunner)));
    let server = Arc::new(server);
    let router = new_router(Arc::clone(&server), &Options::default());
    let req = chat_request("first", false);
    let handle = tokio::spawn(async move {
        router.oneshot(req).await.expect("router is infallible")
    });
    let join = handle.await;
    let err = match join {
        Ok(_) => panic!("run panic must escape the handler"),
        Err(e) => e,
    };
    let payload = err.into_panic();
    let msg = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
    assert_eq!(msg, Some("run panic"));

    assert_eq!(
        server.runtimes.idle_len("root"),
        0,
        "the panicked runtime must be discarded, not recycled"
    );
    assert!(
        server.conversations.get("conversation").is_none(),
        "a panicked run must not commit"
    );
    assert!(
        server.conversation_locks.try_acquire("conversation"),
        "the panic must release the lock"
    );
    server.conversation_locks.release("conversation");
}

/// Go `TestChatCompletionSnapshotsBeforeRuntimeReuse` (stream subcases):
/// while the first response is paused at its terminal write, a second run
/// reuses the runtime and mutates the committed session; the first
/// response must still carry the pre-mutation snapshot.
async fn snapshot_case(stream: bool) {
    let case = format!("stream={stream}");
    // Go: `previous *session.Session` captured across runs.
    let previous: Arc<Mutex<Option<SharedSession>>> = Arc::new(Mutex::new(None));
    let prev_cell = Arc::clone(&previous);
    let runner = StubRunner::default();
    runner.set_on_run(move |_ctx, sess| {
        if let Some(prev) = prev_cell.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            {
                let mut p = prev.write().unwrap();
                p.input_tokens = 100;
                p.output_tokens = 200;
            }
            prev.write().unwrap().add_message(assistant_msg("changed"));
        }
        {
            let mut s = sess.write().unwrap();
            s.input_tokens = 10;
            s.output_tokens = 20;
        }
        sess.write().unwrap().add_message(assistant_msg("original"));
        *prev_cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(sess));
    });

    let (gate, mut entered_rx, release_tx) = new_gate(GateMode::Success);
    let server = new_life_server(1, Some(gate as Arc<dyn TerminalGate>));
    let rt: Arc<dyn RuntimeRunner> = Arc::new(runner);
    server.runtimes.put("root", Some(Arc::clone(&rt)));
    let server = Arc::new(server);
    let router = new_router(Arc::clone(&server), &Options::default());

    let first = {
        let router = router.clone();
        let req = chat_request("first", stream);
        tokio::spawn(async move { router.oneshot(req).await.expect("router is infallible") })
    };
    wait_entered(&mut entered_rx, &case).await;

    // While the first response is paused, a full second run mutates the
    // committed session (Go: synchronous `ServeHTTP` on a fresh router).
    let next_req = chat_request("next", false);
    let next_res = router
        .clone()
        .oneshot(next_req)
        .await
        .expect("router is infallible");
    assert_eq!(next_res.status(), StatusCode::OK, "{case}");

    let _ = release_tx.send(());
    let res = first
        .await
        .unwrap_or_else(|e| panic!("{case}: first request failed to join: {e:?}"));
    let (_status, body) = response_parts(res).await;
    assert!(
        body.contains("\"total_tokens\":30"),
        "{case}: the snapshot must keep the pre-mutation usage: {body}"
    );
    assert!(
        !body.contains("\"total_tokens\":300"),
        "{case}: mutated usage must not leak into the response: {body}"
    );
    if !stream {
        assert!(
            body.contains("\"content\":\"original\""),
            "{case}: {body}"
        );
        assert!(
            !body.contains("changed"),
            "{case}: mutated content must not leak into the response: {body}"
        );
    }
}

/// Go `TestChatCompletionSnapshotsBeforeRuntimeReuse`.
#[tokio::test]
async fn test_chat_completion_snapshots_before_runtime_reuse() {
    snapshot_case(false).await;
    snapshot_case(true).await;
}
