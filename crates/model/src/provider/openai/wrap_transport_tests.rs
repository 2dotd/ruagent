//! Ports of `provider/openai/wrap_transport_test.go` (3 funcs): the
//! transport-wrapper middleware sees every outbound request on the direct
//! path; the gateway path is a typed construction error in RU (`with_gateway`
//! is not ported yet), and `transport: websocket` falls back to SSE (no ws
//! pool) when a wrapper is registered, because websocket dials bypass the
//! HTTP middleware chain.

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::ModelConfigExt;
use crate::httpclient::{HttpResult, Middleware, Next};
use crate::provider::options::{with_gateway, with_http_transport_wrapper};

const MINIMAL_CHAT_SSE: &str =
    "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n";

/// Go `oaiCountingTransport`: counts every outbound request, then passes it
/// through. RU's seam is the transport-wrapper middleware (Deviation 6:
/// reqwest has no RoundTripper injection point).
struct CountingWrapper(Arc<AtomicUsize>);

#[async_trait]
impl Middleware for CountingWrapper {
    async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
        self.0.fetch_add(1, Ordering::SeqCst);
        next.run(ctx, req).await
    }
}

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_owned())
}

fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

#[tokio::test]
async fn transport_wrapper_invoked_direct_path() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(sse(MINIMAL_CHAT_SSE))
        .mount(&srv)
        .await;

    let counter = Arc::new(AtomicUsize::new(0));
    let mut cfg = ModelConfig::new("openai", "gpt-4o");
    cfg.base_url = srv.uri();
    cfg.token_key = "OPENAI_API_KEY".into();

    let client = Client::new(
        &Context::background(),
        cfg,
        env(&[("OPENAI_API_KEY", "test-key")]),
        vec![with_http_transport_wrapper(Arc::new(CountingWrapper(
            counter.clone(),
        )))],
    )
    .await
    .unwrap();

    // Drain the stream so the wrapper is fully exercised.
    let mut stream = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
        .await
        .unwrap();
    while let Some(item) = stream.next().await {
        item.expect("stream item");
    }

    assert!(
        counter.load(Ordering::SeqCst) > 0,
        "transport wrapper should have been called at least once"
    );
}

#[tokio::test]
async fn transport_wrapper_invoked_gateway_path() {
    // Go TestNewClient_TransportWrapperInvokedGatewayPath: the gateway
    // client's transport carries the wrapper, so the wrapper sees the
    // gateway request on the wire.
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(MINIMAL_CHAT_SSE))
        .mount(&srv)
        .await;

    let counter = Arc::new(AtomicUsize::new(0));
    let client = Client::new(
        &Context::background(),
        ModelConfig::new("openai", "gpt-4o"),
        env(&[]),
        vec![
            with_gateway(srv.uri()),
            with_http_transport_wrapper(Arc::new(CountingWrapper(
                counter.clone(),
            ))),
        ],
    )
    .await
    .unwrap();

    let mut stream = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
        .await
        .unwrap();
    while let Some(item) = stream.next().await {
        item.expect("stream item");
    }

    assert!(
        counter.load(Ordering::SeqCst) > 0,
        "transport wrapper should have been called at least once"
    );
}

#[tokio::test]
async fn websocket_falls_back_to_sse_when_transport_wrapper_set() {
    let srv = MockServer::start().await;

    let counter = Arc::new(AtomicUsize::new(0));
    let mut cfg = ModelConfig::new("openai", "gpt-4o-realtime-preview");
    cfg.base_url = srv.uri();
    cfg.token_key = "OPENAI_API_KEY".into();
    cfg.provider_opts
        .insert("transport".into(), json!("websocket"));

    let client = Client::new(
        &Context::background(),
        cfg,
        env(&[("OPENAI_API_KEY", "test-key")]),
        vec![with_http_transport_wrapper(Arc::new(CountingWrapper(
            counter.clone(),
        )))],
    )
    .await
    .unwrap();

    // The ws pool must not be created when a transport wrapper is registered:
    // websocket dials bypass the HTTP middleware chain.
    assert!(
        client.ws_pool.is_none(),
        "ws_pool should be None when a transport wrapper is set"
    );
}