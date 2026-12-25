//! Ports of `ws_stream_test.go`, `ws_pool_test.go`, `ws_pool_lease_test.go`
//! and `ws_custom_provider_test.go` against a local tokio-tungstenite server.

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfig, ModelConfigExt};
use crate::provider::openai::client::{get_transport, Client};
use crate::provider::options::{self, Opt, TokenSource};
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

#[derive(Default)]
struct Captured {
    connections: AtomicUsize,
    auth: Mutex<Vec<String>>,
    requests: Mutex<Vec<Value>>,
}

/// Replies to every `response.create` with `events` (`{id}` in a
/// terminal event's response id becomes the request number).
async fn ws_server(events: Vec<Value>) -> (String, Arc<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cap = Arc::new(Captured::default());
    let c = cap.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let c = c.clone();
            let events = events.clone();
            tokio::spawn(async move {
                let c2 = c.clone();
                let cb = move |req: &Request, resp: Response| {
                    let auth = req
                        .headers()
                        .get("authorization")
                        .map(|v| v.to_str().unwrap().to_owned())
                        .unwrap_or_default();
                    c2.auth.lock().unwrap().push(auth);
                    Ok(resp)
                };
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tcp, cb).await else {
                    return;
                };
                c.connections.fetch_add(1, Ordering::SeqCst);
                while let Some(Ok(msg)) = ws.next().await {
                    let WsMessage::Text(t) = msg else { continue };
                    let n = {
                        let mut r = c.requests.lock().unwrap();
                        r.push(serde_json::from_str(&t).unwrap());
                        r.len()
                    };
                    for ev in &events {
                        let text = ev.to_string().replace("{id}", &format!("resp_{n}"));
                        if ws.send(WsMessage::text(text)).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    (format!("ws://{addr}/v1/responses"), cap)
}

fn completed() -> Value {
    json!({"type": "response.completed", "response": {"id": "{id}", "output": [], "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}})
}

fn text_events() -> Vec<Value> {
    vec![
        json!({"type": "response.output_text.delta", "item_id": "m", "output_index": 0, "content_index": 0, "delta": "Hi"}),
        completed(),
    ]
}

fn static_headers(auth: &str) -> HeaderFn {
    let auth = auth.to_owned();
    Arc::new(move |_ctx: &Context| {
        let auth = auth.clone();
        Box::pin(async move { Ok(vec![("Authorization".to_owned(), auth)]) })
    })
}

async fn drain(mut s: EventStream) -> Vec<Value> {
    let mut out = vec![];
    while let Some(ev) = s.next().await {
        out.push(serde_json::from_str(&ev.unwrap().data).unwrap());
    }
    out
}

fn body() -> serde_json::Map<String, Value> {
    json!({"model": "gpt-5", "input": [], "stream": true})
        .as_object()
        .cloned()
        .unwrap()
}

#[test]
fn test_http_to_ws_url() {
    for (i, w) in [
        (
            "https://api.openai.com/v1",
            "wss://api.openai.com/v1/responses",
        ),
        (
            "https://api.openai.com/v1/",
            "wss://api.openai.com/v1/responses",
        ),
        (
            "http://localhost:8080/v1",
            "ws://localhost:8080/v1/responses",
        ),
        ("https://x/v1/responses", "wss://x/v1/responses"),
    ] {
        assert_eq!(http_to_ws_url(i), w);
    }
}

#[test]
fn test_get_transport() {
    let with = |v: Value| {
        let mut c = ModelConfig::new("openai", "gpt-5");
        c.provider_opts.insert("transport".into(), v);
        c
    };
    assert_eq!(get_transport(&ModelConfig::new("openai", "gpt-5")), "sse");
    assert_eq!(get_transport(&with(json!("websocket"))), "websocket");
    assert_eq!(get_transport(&with(json!("WebSocket"))), "websocket");
    assert_eq!(get_transport(&with(json!(1))), "sse");
}

#[tokio::test]
async fn ws_stream_text_delta_and_create_envelope() {
    let (url, cap) = ws_server(text_events()).await;
    let pool = WsPool::new(url, static_headers("Bearer k"));
    let evs = drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    assert_eq!(evs.len(), 2);
    assert_eq!(evs[0]["delta"], "Hi");
    let req = cap.requests.lock().unwrap()[0].clone();
    assert_eq!(req["type"], "response.create");
    assert!(
        req.get("stream").is_none(),
        "the WebSocket envelope carries no stream flag"
    );
    assert_eq!(cap.auth.lock().unwrap()[0], "Bearer k");
}

#[tokio::test]
async fn ws_stream_ignores_empty_frames_and_reports_error_event() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        ws.next().await;
        ws.send(WsMessage::text("   ")).await.unwrap();
        ws.send(WsMessage::text(
            json!({"type": "error", "message": "bad", "param": "model"}).to_string(),
        ))
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
    });
    let pool = WsPool::new(
        format!("ws://{addr}/v1/responses"),
        static_headers("Bearer k"),
    );
    let mut s = pool.stream(&Context::background(), body()).await.unwrap();
    let err = s.next().await.unwrap().unwrap_err();
    assert_eq!(
        err.to_string(),
        "provider: openai websocket error: bad (param: model)"
    );
    assert!(s.next().await.is_none());
}

#[tokio::test]
async fn ws_pool_injects_previous_response_id_and_reuses_connection() {
    let (url, cap) = ws_server(text_events()).await;
    let pool = WsPool::new(url, static_headers("Bearer k"));
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    assert_eq!(pool.last_response_id(), "resp_1");
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    let reqs = cap.requests.lock().unwrap().clone();
    assert!(reqs[0].get("previous_response_id").is_none());
    assert_eq!(reqs[1]["previous_response_id"], "resp_1");
    assert_eq!(
        cap.connections.load(Ordering::SeqCst),
        1,
        "completed lease returns to the idle slot"
    );
}

#[tokio::test]
async fn ws_pool_caller_previous_response_id_and_explicit_null_not_overwritten() {
    let (url, cap) = ws_server(text_events()).await;
    let pool = WsPool::new(url, static_headers("Bearer k"));
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    let mut b = body();
    b.insert("previous_response_id".into(), json!("mine"));
    drain(pool.stream(&Context::background(), b).await.unwrap()).await;
    let mut b = body();
    b.insert("previous_response_id".into(), Value::Null);
    drain(pool.stream(&Context::background(), b).await.unwrap()).await;
    let reqs = cap.requests.lock().unwrap().clone();
    assert_eq!(reqs[1]["previous_response_id"], "mine");
    assert_eq!(reqs[2]["previous_response_id"], Value::Null);
}

#[tokio::test]
async fn ws_pool_reauth_invalidates_idle_connection_and_last_response_id() {
    let (url, cap) = ws_server(text_events()).await;
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let header_fn: HeaderFn = Arc::new(move |_ctx: &Context| {
        let v = n2.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(vec![("Authorization".to_owned(), format!("Bearer t{v}"))]) })
    });
    let pool = WsPool::new(url, header_fn);
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    let reqs = cap.requests.lock().unwrap().clone();
    assert!(
        reqs[1].get("previous_response_id").is_none(),
        "new auth drops chained history"
    );
    assert_eq!(cap.connections.load(Ordering::SeqCst), 2);
    assert_eq!(*cap.auth.lock().unwrap(), ["Bearer t0", "Bearer t1"]);
}

#[tokio::test]
async fn ws_pool_header_error_closes_idle_connection() {
    let (url, cap) = ws_server(text_events()).await;
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let f2 = fail.clone();
    let header_fn: HeaderFn = Arc::new(move |_ctx: &Context| {
        let failing = f2.load(Ordering::SeqCst);
        Box::pin(async move {
            if failing {
                Err(Error::Provider("token expired".into()))
            } else {
                Ok(vec![("Authorization".to_owned(), "Bearer k".to_owned())])
            }
        })
    });
    let pool = WsPool::new(url, header_fn);
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    fail.store(true, Ordering::SeqCst);
    let err = pool
        .stream(&Context::background(), body())
        .await
        .err()
        .unwrap();
    assert!(
        err.to_string()
            .contains("websocket pool: headers: provider: token expired"),
        "{err}"
    );
    fail.store(false, Ordering::SeqCst);
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    assert_eq!(
        cap.connections.load(Ordering::SeqCst),
        2,
        "idle connection was discarded"
    );
    assert!(cap.requests.lock().unwrap()[1]
        .get("previous_response_id")
        .is_none());
}

#[tokio::test]
async fn ws_pool_close_before_completion_discards_lease_and_concurrent_requests_dial() {
    let (url, cap) = ws_server(text_events()).await;
    let pool = WsPool::new(url, static_headers("Bearer k"));
    let mut s1 = pool.stream(&Context::background(), body()).await.unwrap();
    // While s1 holds its lease, a second request dials its own connection.
    let s2 = pool.stream(&Context::background(), body()).await.unwrap();
    assert_eq!(cap.connections.load(Ordering::SeqCst), 2);
    s1.next().await; // partial read, then abandon
    drop(s1);
    drain(s2).await;
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    assert_eq!(
        cap.connections.load(Ordering::SeqCst),
        2,
        "the completed lease was reused, the abandoned one was not"
    );
}

#[tokio::test]
async fn ws_pool_close_prevents_completed_lease_return() {
    let (url, cap) = ws_server(text_events()).await;
    let pool = WsPool::new(url, static_headers("Bearer k"));
    let s = pool.stream(&Context::background(), body()).await.unwrap();
    pool.close();
    drain(s).await;
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    assert_eq!(cap.connections.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn ws_pool_cancelled_request_does_not_consume_idle_connection() {
    let (url, cap) = ws_server(text_events()).await;
    let pool = WsPool::new(url, static_headers("Bearer k"));
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    let ctx = Context::background();
    ctx.cancel.cancel();
    assert!(matches!(
        pool.stream(&ctx, body()).await,
        Err(Error::Cancelled)
    ));
    drain(pool.stream(&Context::background(), body()).await.unwrap()).await;
    assert_eq!(cap.connections.load(Ordering::SeqCst), 1);
}

// --- client integration (ws_stream_test.go EndToEnd, Gateway, Unstored; ws_custom_provider_test.go) ---

fn ws_cfg(base: &str) -> ModelConfig {
    let mut c = ModelConfig::new("openai", "gpt-5");
    c.base_url = base.into();
    c.provider_opts
        .insert("transport".into(), json!("websocket"));
    c
}

async fn ws_client(cfg: ModelConfig, opts: Vec<Opt>) -> Client {
    Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "sk-env")])),
        opts,
    )
    .await
    .unwrap()
}

async fn content(c: &Client, msgs: &[Message]) -> String {
    let mut s = c
        .create_chat_completion_stream(&Context::background(), msgs, &[])
        .await
        .unwrap();
    let mut out = String::new();
    while let Some(r) = s.next().await {
        for ch in r.unwrap().choices {
            out.push_str(&ch.delta.content);
        }
    }
    out
}

#[tokio::test]
async fn ws_stream_end_to_end_with_client() {
    let (url, cap) = ws_server(text_events()).await;
    let base = url
        .replace("ws://", "http://")
        .trim_end_matches("/responses")
        .to_owned();
    let c = ws_client(ws_cfg(&base), vec![]).await;
    assert_eq!(content(&c, &[Message::user("hi")]).await, "Hi");
    assert_eq!(cap.auth.lock().unwrap()[0], "Bearer sk-env");
    assert_eq!(
        cap.requests.lock().unwrap()[0]["input"],
        json!([{"role": "user", "content": "hi"}])
    );
}

#[tokio::test]
async fn ws_dial_failure_falls_back_to_sse_and_unstored_skips_websocket() {
    let srv = crate::provider::openai::client::tests::server().await;
    let c = ws_client(ws_cfg(&format!("{}/v1", srv.uri())), vec![]).await;
    assert!(c.ws_pool.is_some());
    assert_eq!(
        content(&c, &[Message::user("hi")]).await,
        "Hi",
        "SSE fallback"
    );

    let (url, cap) = ws_server(text_events()).await;
    let base = url
        .replace("ws://", "http://")
        .trim_end_matches("/responses")
        .to_owned();
    let c = ws_client(ws_cfg(&base), vec![]).await;
    let unstored = Message {
        unstored: true,
        ..Message::user("once")
    };
    // SSE to a WebSocket-only server fails; the point is that no WS request was sent.
    let _ = c
        .create_chat_completion_stream(&Context::background(), &[unstored], &[])
        .await;
    assert!(cap.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn websocket_disabled_with_gateway_wrapper_or_title() {
    let srv = crate::provider::openai::client::tests::server().await;
    let base = format!("{}/v1", srv.uri());
    let c = ws_client(ws_cfg(&base), vec![options::with_generating_title()]).await;
    assert!(c.ws_pool.is_none());
    let opts = options::apply(&[options::with_gateway("https://gw")]);
    assert!(!crate::provider::openai::client::web_socket_enabled(
        &ws_cfg(&base),
        &opts
    ));
}

#[tokio::test]
async fn build_ws_header_fn_auth_rows() {
    let (url, cap) = ws_server(text_events()).await;
    let base = url
        .replace("ws://", "http://")
        .trim_end_matches("/responses")
        .to_owned();

    // Custom provider without token_key: no key.
    let mut cfg = ws_cfg(&base);
    cfg.provider = "my_vllm".into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_responses"));
    content(&ws_client(cfg.clone(), vec![]).await, &[Message::user("a")]).await;

    // Custom provider with token_key.
    cfg.token_key = "MY_KEY".into();
    let c = Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("MY_KEY", "custom-secret")])),
        vec![],
    )
    .await
    .unwrap();
    content(&c, &[Message::user("b")]).await;

    // Token source wins and refreshes per handshake.
    let source: TokenSource =
        Arc::new(|_ctx: &Context| Box::pin(async { Ok::<_, String>("src-token".to_string()) }));
    content(
        &ws_client(ws_cfg(&base), vec![options::with_token_source(source)]).await,
        &[Message::user("c")],
    )
    .await;

    assert_eq!(
        *cap.auth.lock().unwrap(),
        ["", "Bearer custom-secret", "Bearer src-token"]
    );
}
