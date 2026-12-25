use std::sync::Mutex as StdMutex;
use std::time::Duration;

use serde_json::json;
use tokio::io::{
    duplex, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf,
};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;

const WAIT: Duration = Duration::from_secs(2);

fn cancelled() -> RequestError {
    RequestError::request_cancelled(Some(json!({"error": "context canceled"})))
}

/// Handler from a closure over (ctx, method, params).
struct FnHandler<F>(F);

#[async_trait]
impl<F, Fut> MethodHandler for FnHandler<F>
where
    F: Fn(Context, String, Option<Box<RawValue>>) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<Value, RequestError>> + Send,
{
    async fn handle(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        (self.0)(ctx, method.to_string(), params).await
    }
}

fn handler<F, Fut>(f: F) -> Option<Arc<dyn MethodHandler>>
where
    F: Fn(Context, String, Option<Box<RawValue>>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<Value, RequestError>> + Send + 'static,
{
    Some(Arc::new(FnHandler(f)))
}

/// A connection under test plus the raw peer side of the pipe.
struct Peer {
    write: WriteHalf<DuplexStream>,
    lines: UnboundedReceiver<String>,
}

impl Peer {
    async fn send(&mut self, line: &str) {
        self.write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    /// Half-close: the connection reads EOF (dropping one split half would not).
    async fn close(&mut self) {
        self.write.shutdown().await.unwrap();
    }

    async fn next(&mut self) -> Value {
        let l = tokio::time::timeout(WAIT, self.lines.recv())
            .await
            .expect("timed out")
            .expect("closed");
        serde_json::from_str(&l).unwrap()
    }
}

fn raw_pair(h: Option<Arc<dyn MethodHandler>>) -> (Connection, Peer) {
    let (ours, theirs) = duplex(1 << 20);
    let (r, w) = tokio::io::split(ours);
    let conn = Connection::new(h, w, r);
    let (tr, tw): (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) = tokio::io::split(theirs);
    let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut br = BufReader::new(tr).lines();
        while let Ok(Some(l)) = br.next_line().await {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    (conn, Peer { write: tw, lines })
}

/// Two connections wired back to back (client side, agent side).
fn conn_pair(
    client: Option<Arc<dyn MethodHandler>>,
    agent: Option<Arc<dyn MethodHandler>>,
) -> (Connection, Connection) {
    let (a, b) = duplex(1 << 20);
    let (ar, aw) = tokio::io::split(a);
    let (br, bw) = tokio::io::split(b);
    (
        Connection::new(client, aw, ar),
        Connection::new(agent, bw, br),
    )
}

fn block_until_cancelled() -> Option<Arc<dyn MethodHandler>> {
    handler(|ctx: Context, _, _| async move {
        ctx.cancel.cancelled().await;
        Err(cancelled())
    })
}

#[tokio::test]
async fn inbound_cancel_request_cancels_handler() {
    let (started_tx, mut started) = tokio::sync::mpsc::unbounded_channel();
    let h = handler(move |ctx: Context, _, _| {
        let tx = started_tx.clone();
        async move {
            let _ = tx.send(());
            ctx.cancel.cancelled().await;
            Err(cancelled())
        }
    });
    let (_c, mut peer) = raw_pair(h);
    peer.send(r#"{"jsonrpc":"2.0","id":1,"method":"test","params":{}}"#)
        .await;
    tokio::time::timeout(WAIT, started.recv()).await.unwrap();
    peer.send(r#"{"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":1}}"#)
        .await;
    let msg = peer.next().await;
    assert_eq!(msg["id"], json!(1));
    assert_eq!(msg["error"]["code"], json!(-32800));
}

#[tokio::test]
async fn inbound_cancel_request_canonicalizes_equivalent_ids() {
    for (id, cancel_id) in [(r#""\u0061""#, r#""a""#), ("1e0", "1")] {
        let (_c, mut peer) = raw_pair(block_until_cancelled());
        peer.send(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"test","params":{{}}}}"#
        ))
        .await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        peer.send(&format!(r#"{{"jsonrpc":"2.0","method":"$/cancel_request","params":{{"requestId":{cancel_id}}}}}"#)).await;
        let msg = peer.next().await;
        assert_eq!(msg["error"]["code"], json!(-32800), "{id}");
    }
}

#[test]
fn canonical_id_large_numeric_ids_do_not_collide() {
    let k1 = canonical_id_key("9007199254740992").unwrap();
    let k2 = canonical_id_key("9007199254740993").unwrap();
    assert_eq!(k1, "9007199254740992");
    assert_eq!(k2, "9007199254740993");
    assert_ne!(k1, k2);
}

#[test]
fn canonical_id_numeric_representations_match() {
    for (a, b) in [("1", "1e0"), ("1", "1.0"), ("0.1", "1e-1"), ("-0", "0")] {
        assert_eq!(
            canonical_id_key(a).unwrap(),
            canonical_id_key(b).unwrap(),
            "{a} vs {b}"
        );
    }
    assert_eq!(canonical_id_key(r#""\u0061""#).unwrap(), r#""a""#);
    assert_eq!(canonical_id_key("null").unwrap(), "null");
    assert_eq!(canonical_id_key("-12.50").unwrap(), "-12.5");
    assert_eq!(canonical_id_key("5e-3").unwrap(), "0.005");
}

#[test]
fn canonical_id_rejects_oversized_exponent_and_bad_ids() {
    for raw in ["1e4097", "1e-4097"] {
        assert_eq!(
            canonical_id_key(raw).unwrap_err(),
            "json-rpc numeric id too large",
            "{raw}"
        );
    }
    assert!(canonical_id_key("").is_err());
    assert!(canonical_id_key("[1]").is_err());
    assert!(canonical_id_key("{}").is_err());
}

#[tokio::test]
async fn response_id_canonicalizes_equivalent_numeric_representations() {
    let (c, mut peer) = raw_pair(None);
    let req = tokio::spawn({
        let c = c.clone();
        async move {
            c.send_request::<HashMap<String, bool>, _>(
                &Context::background(),
                "test/method",
                Some(&json!({"x": 1})),
            )
            .await
        }
    });
    let msg = peer.next().await;
    assert_eq!(
        msg,
        json!({"jsonrpc": "2.0", "id": 1, "method": "test/method", "params": {"x": 1}})
    );
    peer.send(r#"{"jsonrpc":"2.0","id":1e0,"result":{"ok":true}}"#)
        .await;
    let got = req.await.unwrap().unwrap();
    assert!(got["ok"]);
}

#[tokio::test]
async fn inbound_cancel_request_immediate_cancel_no_race() {
    let (_c, mut peer) = raw_pair(block_until_cancelled());
    for i in 1..=25 {
        peer.send(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{i},\"method\":\"test\",\"params\":{{}}}}\n{{\"jsonrpc\":\"2.0\",\"method\":\"$/cancel_request\",\"params\":{{\"requestId\":{i}}}}}"
        ))
        .await;
        let msg = peer.next().await;
        assert_eq!(msg["id"], json!(i));
        assert_eq!(msg["error"]["code"], json!(-32800), "iteration {i}");
    }
}

#[tokio::test]
async fn outbound_cancel_request_sends_notification() {
    let (c, mut peer) = raw_pair(None);
    let ctx = Context::background();
    let req = tokio::spawn({
        let (c, ctx) = (c.clone(), ctx.clone());
        async move { c.send_request_raw(&ctx, "test/method", None).await }
    });
    let msg = peer.next().await;
    assert_eq!(msg["method"], json!("test/method"));
    let id = msg["id"].clone();
    ctx.cancel.cancel();
    let cancel = peer.next().await;
    assert!(cancel.get("id").is_none());
    assert_eq!(cancel["method"], json!("$/cancel_request"));
    assert_eq!(cancel["params"]["requestId"], id);
    let err = req.await.unwrap().unwrap_err();
    assert_eq!(err.code, -32800);
}

#[tokio::test]
async fn outbound_request_timeout_cleans_up_pending() {
    let (c, _peer) = raw_pair(None);
    let r = tokio::time::timeout(
        Duration::from_millis(50),
        c.send_request_raw(&Context::background(), "test/method", None),
    )
    .await;
    assert!(r.is_err(), "timeout expected");
    assert_eq!(
        c.pending_len(),
        0,
        "pending map must be cleaned up after timeout"
    );
}

#[tokio::test]
async fn outbound_cancel_request_does_not_block_when_peer_stops_reading() {
    // A tiny pipe the peer never drains after the request.
    let (ours, theirs) = duplex(256);
    let (r, w) = tokio::io::split(ours);
    let c = Connection::new(None, w, r);
    let (tr, _tw) = tokio::io::split(theirs);
    let mut br = BufReader::new(tr);
    let ctx = Context::background();
    let req = tokio::spawn({
        let (c, ctx) = (c.clone(), ctx.clone());
        async move { c.send_request_raw(&ctx, "test/method", None).await }
    });
    let mut line = String::new();
    tokio::time::timeout(WAIT, br.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert!(line.contains("test/method"));
    ctx.cancel.cancel();
    let err = tokio::time::timeout(Duration::from_secs(1), req)
        .await
        .expect("blocked")
        .unwrap()
        .unwrap_err();
    assert_eq!(err.code, -32800);
}

#[tokio::test]
async fn send_cancel_request_bounds_pending_queue() {
    // No peer reader: the background sender blocks on a full pipe.
    let (ours, _theirs) = duplex(1);
    let (r, w) = tokio::io::split(ours);
    let c = Connection::new(None, w, r);
    for i in 0..MAX_PENDING_CANCEL_REQUESTS + 128 {
        c.queue_cancel_for_test(&i.to_string());
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    let q = c.pending_cancel_snapshot();
    // The sender may have popped the first id before blocking on the write.
    assert!(
        q.len() >= MAX_PENDING_CANCEL_REQUESTS - 1 && q.len() <= MAX_PENDING_CANCEL_REQUESTS,
        "{}",
        q.len()
    );
    assert_eq!(
        q.last().unwrap(),
        &(MAX_PENDING_CANCEL_REQUESTS - 1).to_string()
    );
}

#[tokio::test]
async fn wait_for_response_peer_disconnect_wins_over_context_cancel() {
    for _ in 0..16 {
        let (ours, theirs) = duplex(1 << 16);
        let (r, w) = tokio::io::split(ours);
        let c = Connection::new(None, w, r);
        let (tr, mut tw) = tokio::io::split(theirs);
        let mut br = BufReader::new(tr);
        let ctx = Context::background();
        let req = tokio::spawn({
            let (c, ctx) = (c.clone(), ctx.clone());
            async move { c.send_request_raw(&ctx, "m", None).await }
        });
        let mut line = String::new();
        br.read_line(&mut line).await.unwrap();
        tw.shutdown().await.unwrap();
        c.done().cancelled().await;
        ctx.cancel.cancel();
        let err = req.await.unwrap().unwrap_err();
        assert_eq!(err.code, -32603);
        assert_eq!(c.pending_len(), 0);
    }
}

// ---- notification barrier (connection_notification_barrier_test.go) ----

/// Agent handler for "load": sends `n` notifications then responds.
fn notifying_agent(
    peer: Arc<StdMutex<Option<Connection>>>,
    n: usize,
    gate: Option<Arc<Notify>>,
) -> Option<Arc<dyn MethodHandler>> {
    handler(move |ctx: Context, _, _| {
        let peer = peer.clone();
        let gate = gate.clone();
        async move {
            let conn = peer.lock().unwrap().clone().unwrap();
            for i in 0..n {
                conn.send_notification(&ctx, "session/update", Some(&json!({"seq": i})))
                    .await?;
            }
            if let Some(g) = gate {
                g.notified().await;
            }
            Ok(json!({}))
        }
    })
}

#[tokio::test]
async fn send_request_waits_for_pre_response_notification() {
    let release = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let client = handler({
        let (release, started, finished) = (release.clone(), started.clone(), finished.clone());
        move |_, _, _| {
            let (release, started, finished) = (release.clone(), started.clone(), finished.clone());
            async move {
                started.notify_one();
                release.notified().await;
                finished.store(true, Ordering::SeqCst);
                Ok(Value::Null)
            }
        }
    });
    let slot = Arc::new(StdMutex::new(None));
    let (client_conn, agent_conn) = conn_pair(client, notifying_agent(slot.clone(), 1, None));
    *slot.lock().unwrap() = Some(agent_conn);
    let req = tokio::spawn({
        let c = client_conn.clone();
        async move {
            c.send_request_raw(&Context::background(), "session/load", None)
                .await
        }
    });
    tokio::time::timeout(WAIT, started.notified())
        .await
        .unwrap();
    // The response has arrived but must wait for the handler.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !req.is_finished(),
        "returned before notification handler finished"
    );
    release.notify_one();
    tokio::time::timeout(WAIT, req)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(finished.load(Ordering::SeqCst));
}

#[tokio::test]
async fn send_request_does_not_wait_for_post_response_notification() {
    let release = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let client = handler({
        let (release, started) = (release.clone(), started.clone());
        move |_, _, _| {
            let (release, started) = (release.clone(), started.clone());
            async move {
                started.notify_one();
                release.notified().await;
                Ok(Value::Null)
            }
        }
    });
    let slot: Arc<StdMutex<Option<Connection>>> = Arc::new(StdMutex::new(None));
    let agent = handler({
        let slot = slot.clone();
        move |_, _, _| {
            let slot = slot.clone();
            async move {
                let conn = slot.lock().unwrap().clone().unwrap();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    let _ = conn
                        .send_notification(
                            &Context::background(),
                            "session/update",
                            Some(&json!({})),
                        )
                        .await;
                });
                Ok(json!({}))
            }
        }
    });
    let (client_conn, agent_conn) = conn_pair(client, agent);
    *slot.lock().unwrap() = Some(agent_conn);
    tokio::time::timeout(
        Duration::from_millis(500),
        client_conn.send_request_raw(&Context::background(), "session/load", None),
    )
    .await
    .expect("blocked on post-response notification")
    .unwrap();
    tokio::time::timeout(WAIT, started.notified())
        .await
        .unwrap();
    release.notify_one();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn send_request_concurrent_requests_do_not_panic() {
    let client = handler(|_, _, _| async {
        tokio::time::sleep(Duration::from_millis(2)).await;
        Ok(Value::Null)
    });
    let slot = Arc::new(StdMutex::new(None));
    let (client_conn, agent_conn) = conn_pair(client, notifying_agent(slot.clone(), 2, None));
    *slot.lock().unwrap() = Some(agent_conn);
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..32 {
        let c = client_conn.clone();
        set.spawn(async move {
            c.send_request_raw(&Context::background(), "session/load", None)
                .await
        });
    }
    while let Some(r) = set.join_next().await {
        r.unwrap().unwrap();
    }
}

#[tokio::test]
async fn load_session_notification_replay_ordering() {
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let client = handler({
        let seen = seen.clone();
        move |_, _, params: Option<Box<RawValue>>| {
            let seen = seen.clone();
            async move {
                let v: Value = serde_json::from_str(params.unwrap().get()).unwrap();
                seen.lock().unwrap().push(v["seq"].as_u64().unwrap());
                Ok(Value::Null)
            }
        }
    });
    let slot = Arc::new(StdMutex::new(None));
    let (client_conn, agent_conn) = conn_pair(client, notifying_agent(slot.clone(), 5, None));
    *slot.lock().unwrap() = Some(agent_conn);
    client_conn
        .send_request_raw(&Context::background(), "session/load", None)
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![0, 1, 2, 3, 4]);
}

#[tokio::test]
async fn shutdown_drains_notifications_before_cancelling_inbound_context() {
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let h = handler({
        let seen = seen.clone();
        move |ctx: Context, _, params: Option<Box<RawValue>>| {
            let seen = seen.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                let v: Value = serde_json::from_str(params.unwrap().get()).unwrap();
                seen.lock()
                    .unwrap()
                    .push((v["seq"].as_u64().unwrap(), ctx.is_cancelled()));
                Ok(Value::Null)
            }
        }
    });
    let (c, mut peer) = raw_pair(h);
    for i in 0..5 {
        peer.send(&format!(
            r#"{{"jsonrpc":"2.0","method":"n","params":{{"seq":{i}}}}}"#
        ))
        .await;
    }
    peer.close().await;
    tokio::time::timeout(WAIT, c.done().cancelled())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let got = seen.lock().unwrap().clone();
    assert_eq!(got, (0..5).map(|i| (i, false)).collect::<Vec<_>>());
    assert_eq!(c.close_cause().as_deref(), Some("peer connection closed"));
}

// ---- acp_test.go connection cases ----

#[tokio::test]
async fn handles_errors_bidirectionally() {
    let failing = || handler(|_, _, _| async { Err(RequestError::internal("boom")) });
    let (client, agent) = conn_pair(failing(), failing());
    let e = client
        .send_request_raw(&Context::background(), "x", None)
        .await
        .unwrap_err();
    assert_eq!(e, RequestError::internal("boom"));
    let e = agent
        .send_request_raw(&Context::background(), "y", None)
        .await
        .unwrap_err();
    assert_eq!(e.code, -32603);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn handles_concurrent_requests() {
    let h = handler(|_, method: String, _| async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        Ok(json!({ "method": method }))
    });
    let (client, _agent) = conn_pair(None, h);
    let mut set = tokio::task::JoinSet::new();
    for i in 0..20 {
        let c = client.clone();
        set.spawn(async move {
            let m = format!("m{i}");
            let v: Value = c
                .send_request(&Context::background(), &m, None::<&Value>)
                .await
                .unwrap();
            assert_eq!(v["method"], json!(m));
        });
    }
    while let Some(r) = set.join_next().await {
        r.unwrap();
    }
}

#[tokio::test]
async fn handles_notifications_in_order() {
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let h = handler({
        let seen = seen.clone();
        move |_, method: String, _| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(method);
                Ok(Value::Null)
            }
        }
    });
    let (client, agent) = conn_pair(None, h);
    for i in 0..10 {
        client
            .send_notification(&Context::background(), &format!("n{i}"), None::<&Value>)
            .await
            .unwrap();
    }
    // A request after the notifications is answered after they are handled.
    let _ = client
        .send_request_raw(&Context::background(), "ping", None)
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let got = seen.lock().unwrap().clone();
    assert_eq!(
        &got[..10],
        &(0..10).map(|i| format!("n{i}")).collect::<Vec<_>>()[..]
    );
    drop(agent);
}

#[tokio::test]
async fn cancels_request_handlers_on_disconnect_even_with_notification_backlog() {
    let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel();
    let h = handler(move |ctx: Context, method: String, _| {
        let req_tx = req_tx.clone();
        async move {
            if method == "slow-notify" {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return Ok(Value::Null);
            }
            ctx.cancel.cancelled().await;
            let _ = req_tx.send(());
            Err(cancelled())
        }
    });
    let (_c, mut peer) = raw_pair(h);
    peer.send(r#"{"jsonrpc":"2.0","method":"slow-notify"}"#)
        .await;
    peer.send(r#"{"jsonrpc":"2.0","id":1,"method":"req"}"#)
        .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    peer.close().await;
    tokio::time::timeout(WAIT, req_rx.recv())
        .await
        .expect("request handler not cancelled")
        .unwrap();
}

#[tokio::test]
async fn fails_fast_on_notification_queue_overflow() {
    let h = handler(|ctx: Context, _, _| async move {
        ctx.cancel.cancelled().await;
        Ok(Value::Null)
    });
    let (ours, theirs) = duplex(1 << 20);
    let (r, w) = tokio::io::split(ours);
    let c = Connection::with_queue_capacity(h, w, r, 2);
    let (_tr, mut tw) = tokio::io::split(theirs);
    for i in 0..10 {
        tw.write_all(
            format!("{{\"jsonrpc\":\"2.0\",\"method\":\"n\",\"params\":{{\"i\":{i}}}}}\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    }
    tokio::time::timeout(WAIT, c.done().cancelled())
        .await
        .expect("connection did not close");
    assert_eq!(
        c.close_cause().as_deref(),
        Some("notification queue overflow")
    );
}

#[tokio::test]
async fn request_handler_can_make_nested_request() {
    let slot: Arc<StdMutex<Option<Connection>>> = Arc::new(StdMutex::new(None));
    let agent = handler({
        let slot = slot.clone();
        move |ctx: Context, _, _| {
            let slot = slot.clone();
            async move {
                let conn = slot.lock().unwrap().clone().unwrap();
                let v: Value = conn
                    .send_request(&ctx, "fs/read_text_file", Some(&json!({"path": "/x"})))
                    .await?;
                Ok(json!({ "nested": v }))
            }
        }
    });
    let client = handler(|_, _, _| async { Ok(json!({"content": "hi"})) });
    let (client_conn, agent_conn) = conn_pair(client, agent);
    *slot.lock().unwrap() = Some(agent_conn);
    let v: Value = client_conn
        .send_request(&Context::background(), "session/prompt", None::<&Value>)
        .await
        .unwrap();
    assert_eq!(v, json!({"nested": {"content": "hi"}}));
}

#[tokio::test]
async fn unknown_method_without_handler_returns_method_not_found() {
    let (client, _agent) = conn_pair(None, None);
    let e = client
        .send_request_raw(&Context::background(), "nope", None)
        .await
        .unwrap_err();
    assert_eq!(e, RequestError::method_not_found("nope"));
}

#[tokio::test]
async fn null_result_and_missing_result() {
    let (c, mut peer) = raw_pair(None);
    let req = tokio::spawn({
        let c = c.clone();
        async move {
            c.send_request::<Option<Value>, _>(&Context::background(), "m", None::<&Value>)
                .await
        }
    });
    let _ = peer.next().await;
    peer.send(r#"{"jsonrpc":"2.0","id":1}"#).await;
    assert_eq!(req.await.unwrap().unwrap(), None);
}

#[tokio::test]
async fn malformed_and_blank_lines_are_skipped() {
    let h = handler(|_, _, _| async { Ok(json!("ok")) });
    let (_c, mut peer) = raw_pair(h);
    peer.send("not json").await;
    peer.send("   ").await;
    peer.send(r#"{"jsonrpc":"2.0"}"#).await;
    peer.send(r#"{"jsonrpc":"2.0","id":"x","method":"m"}"#)
        .await;
    let msg = peer.next().await;
    assert_eq!(msg, json!({"jsonrpc": "2.0", "id": "x", "result": "ok"}));
}

#[tokio::test]
async fn notification_after_cancelled_context_errors() {
    let (c, _peer) = raw_pair(None);
    let ctx = Context::background();
    ctx.cancel.cancel();
    let e = c
        .send_notification(&ctx, "n", None::<&Value>)
        .await
        .unwrap_err();
    assert_eq!(e.code, -32603);
}
