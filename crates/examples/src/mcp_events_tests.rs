//! Go has no tests for `examples/mcp-events`; these cover the wire contract
//! the README documents (discover, events/list, a finite stream, cancel,
//! limits) plus the HTTP framing.

use super::*;
use pretty_assertions::assert_eq;

fn capture() -> (Sink, Arc<Mutex<Vec<Value>>>) {
    let out = Arc::new(Mutex::new(Vec::new()));
    let o = out.clone();
    (
        Arc::new(move |v| {
            o.lock().unwrap().push(v);
            Ok(())
        }),
        out,
    )
}

fn req(line: &str) -> Request {
    serde_json::from_str(line).unwrap()
}

#[tokio::test]
async fn discover_advertises_events_extension() {
    let (sink, out) = capture();
    let s = Server::new(sink);
    s.handle(
        &CancellationToken::new(),
        req(r#"{"id":1,"method":"server/discover"}"#),
    )
    .unwrap();
    let got = out.lock().unwrap()[0].clone();
    assert_eq!(got["id"], 1);
    assert_eq!(got["result"]["supportedVersions"], json!(["2026-07-28"]));
    assert!(got["result"]["capabilities"]["extensions"][EXTENSION].is_object());
}

#[tokio::test]
async fn events_list_describes_demo_message() {
    let (sink, out) = capture();
    Server::new(sink)
        .handle(
            &CancellationToken::new(),
            req(r#"{"id":"a","method":"events/list"}"#),
        )
        .unwrap();
    let ev = &out.lock().unwrap()[0]["result"]["events"][0];
    assert_eq!(ev["name"], "demo.message");
    assert_eq!(ev["inputSchema"]["properties"]["count"]["default"], 3);
}

#[tokio::test]
async fn unknown_method_fails_but_notification_is_ignored() {
    let (sink, out) = capture();
    let s = Server::new(sink);
    let ctx = CancellationToken::new();
    s.handle(&ctx, req(r#"{"method":"nope"}"#)).unwrap();
    s.handle(&ctx, req(r#"{"id":2,"method":"nope"}"#)).unwrap();
    let out = out.lock().unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["error"]["code"], -32601);
}

#[tokio::test]
async fn stream_rejects_bad_arguments() {
    for params in [
        json!({"name": "other"}),
        json!({"name": "demo.message", "arguments": {"count": 0}}),
        json!({"name": "demo.message", "arguments": {"interval_seconds": 61}}),
    ] {
        let (sink, out) = capture();
        let line = json!({"id": 3, "method": "events/stream", "params": params}).to_string();
        Server::new(sink)
            .handle(&CancellationToken::new(), req(&line))
            .unwrap();
        assert_eq!(out.lock().unwrap()[0]["error"]["code"], -32602, "{params}");
    }
}

#[tokio::test(start_paused = true)]
async fn stream_emits_count_events_then_completes() {
    let (sink, out) = capture();
    let s = Server::new(sink);
    let line = r#"{"id":7,"method":"events/stream","params":{"name":"demo.message","arguments":{"interval_seconds":1,"count":2}}}"#;
    s.handle(&CancellationToken::new(), req(line)).unwrap();
    s.wait().await;
    let out = out.lock().unwrap();
    let methods: Vec<&str> = out
        .iter()
        .map(|v| v["method"].as_str().unwrap_or("result"))
        .collect();
    assert_eq!(
        methods,
        [
            "notifications/events/active",
            "notifications/events/event",
            "notifications/events/event",
            "result"
        ]
    );
    assert_eq!(out[1]["params"]["data"]["sequence"], 1);
    assert_eq!(out[2]["params"]["_meta"][SUBSCRIPTION_META], 7);
    assert_eq!(out[3]["result"]["resultType"], "complete");
}

#[tokio::test(start_paused = true)]
async fn cancelled_notification_stops_stream() {
    let (sink, out) = capture();
    let s = Server::new(sink);
    let ctx = CancellationToken::new();
    let line = r#"{"id":9,"method":"events/stream","params":{"name":"demo.message","arguments":{"count":100}}}"#;
    s.handle(&ctx, req(line)).unwrap();
    // Duplicate IDs are rejected while the first stream is live.
    s.handle(&ctx, req(line)).unwrap();
    tokio::task::yield_now().await;
    s.handle(
        &ctx,
        req(r#"{"method":"notifications/cancelled","params":{"requestId":9}}"#),
    )
    .unwrap();
    s.wait().await;
    let out = out.lock().unwrap();
    assert!(out.iter().any(|v| v["error"]["code"] == -32600));
    assert!(!out.iter().any(|v| v.get("result").is_some()));
}

#[tokio::test(start_paused = true)]
async fn subscription_limit_is_enforced() {
    let (sink, out) = capture();
    let s = Server::new(sink);
    let ctx = CancellationToken::new();
    for id in 0..=MAX_STREAMS {
        let line = json!({"id": id, "method": "events/stream", "params": {"name": "demo.message"}})
            .to_string();
        s.handle(&ctx, req(&line)).unwrap();
    }
    assert_eq!(out.lock().unwrap().last().unwrap()["error"]["code"], -32025);
    ctx.cancel();
    s.wait().await;
}

#[tokio::test]
async fn run_rejects_malformed_line() {
    let (sink, _) = capture();
    let err = run(&CancellationToken::new(), &b"{not json\n"[..], sink)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn run_serves_until_eof() {
    let (sink, out) = capture();
    run(
        &CancellationToken::new(),
        &b"{\"id\":1,\"method\":\"ping\"}\n"[..],
        sink,
    )
    .await
    .unwrap();
    assert_eq!(out.lock().unwrap()[0]["result"]["resultType"], "complete");
}

mod http_tests {
    use super::*;
    use axum::body::{to_bytes, Bytes};
    use axum::http::{Method, StatusCode, Uri};
    use pretty_assertions::assert_eq;

    async fn call(method: Method, path: &str, body: &str) -> (StatusCode, String, String) {
        let resp = http::serve(
            method,
            path.parse::<Uri>().unwrap(),
            Bytes::from(body.to_string()),
        )
        .await;
        let status = resp.status();
        let ct = resp
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        (status, ct, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn rejects_wrong_path_method_and_json() {
        assert_eq!(
            call(Method::POST, "/x", "{}").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(Method::GET, "/mcp", "").await.0,
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            call(Method::POST, "/mcp", "{").await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(Method::POST, "/mcp", r#"{"method":"x"}"#).await.0,
            StatusCode::ACCEPTED
        );
    }

    #[tokio::test]
    async fn plain_request_answers_json() {
        let (status, ct, body) = call(Method::POST, "/mcp", r#"{"id":1,"method":"ping"}"#).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct, "application/json");
        let v: Value = serde_json::from_str(body.trim()).unwrap();
        assert_eq!(v["result"]["resultType"], "complete");
    }

    #[tokio::test(start_paused = true)]
    async fn stream_answers_sse_frames() {
        let body = r#"{"id":1,"method":"events/stream","params":{"name":"demo.message","arguments":{"interval_seconds":1,"count":1}}}"#;
        let (status, ct, body) = call(Method::POST, "/mcp", body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ct, "text/event-stream");
        let frames: Vec<&str> = body.split("\n\n").filter(|f| !f.is_empty()).collect();
        assert_eq!(frames.len(), 3);
        assert!(frames
            .iter()
            .all(|f| f.starts_with("event: message\ndata: ")));
    }
}
