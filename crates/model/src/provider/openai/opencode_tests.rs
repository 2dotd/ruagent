//! Ports of `provider/openai/opencode_test.go` (8 funcs): the OpenCode
//! session header on a real client. Go lets a client configured for
//! `https://opencode.ai/...` hit a local server through a redirect
//! `http.RoundTripper`; RU's seam is the transport-wrapper middleware —
//! [`RedirectWrapper`] records the header it saw and rewrites the request
//! origin to the local mock, so no test touches the real network.
//!
//! Chain order mirrors Go: `Client::new` installs the user wrapper first
//! (`options::wrap_transport`) and the opencode middleware last
//! (`base::wrap_opencode_session`, outermost), so the wrapper — and then the
//! server — see the header on every request.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use ruagent_core::Context;
use serde_json::json;
use uuid::Uuid;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer};

use super::client::tests::{mc, server, sse, CHAT_SSE};
use super::client::Client;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfig, ModelConfigExt};
use crate::httpclient::{
    context_with_session_id, HttpError, HttpResult, Middleware, Next,
};
use crate::provider::base::{opencode_session_id, OPENCODE_SESSION_HEADER};
use crate::provider::options::{with_gateway, with_http_transport_wrapper};

/// Go `redirectTransport`: records the session header the wrapper itself
/// saw, then rewrites the request to the local server (Go changes only
/// scheme/host; RU rebuilds the request from parts with a local origin).
struct RedirectWrapper {
    to: String,
    seen: Mutex<Vec<Option<String>>>,
}

impl RedirectWrapper {
    fn seen(&self) -> Vec<Option<String>> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl Middleware for RedirectWrapper {
    async fn handle(
        &self,
        ctx: &Context,
        mut req: reqwest::Request,
        next: Next<'_>,
    ) -> HttpResult {
        self.seen.lock().unwrap().push(
            req.headers()
                .get(OPENCODE_SESSION_HEADER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
        );
        let mut target = format!("{}{}", self.to, req.url().path());
        if let Some(q) = req.url().query() {
            target.push('?');
            target.push_str(q);
        }
        let parsed: reqwest::Url = target
            .parse()
            .map_err(|e| HttpError::Other(format!("redirect target: {e}")))?;
        *req.url_mut() = parsed;
        next.run(ctx, req).await
    }
}

/// A catch-all mock server answering every POST with the chat SSE fixture.
async fn capture_server() -> (MockServer, Arc<RedirectWrapper>) {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(CHAT_SSE))
        .mount(&srv)
        .await;
    let wrapper = Arc::new(RedirectWrapper {
        to: srv.uri(),
        seen: Mutex::new(Vec::new()),
    });
    (srv, wrapper)
}

/// Go `newOpenCodeTestClient`: alias config with the token key the test env
/// provides, plus the redirect wrapper.
fn opencode_cfg(provider: &str, model: &str, base_url: &str) -> ModelConfig {
    let mut cfg = ModelConfig::new(provider, model);
    cfg.base_url = base_url.to_owned();
    cfg.token_key = "OPENCODE_API_KEY".into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    cfg
}

async fn opencode_client(cfg: ModelConfig, wrapper: Arc<RedirectWrapper>) -> Client {
    Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("OPENCODE_API_KEY", "test-key")])),
        vec![with_http_transport_wrapper(wrapper)],
    )
    .await
    .expect("client should construct")
}

/// Go `streamOnce`: one full chat-completions stream on `ctx`.
async fn stream_once(client: &Client, ctx: &Context) {
    let mut stream = client
        .create_chat_completion_stream(ctx, &[Message::user("hello")], &[])
        .await
        .expect("stream should start");
    while let Some(item) = stream.next().await {
        item.expect("stream item");
    }
}

fn header_of(req: &wiremock::Request) -> Option<String> {
    req.headers
        .get(OPENCODE_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

/// Port of `TestOpenCodeSessionHeaderDerivedFromContext`: the header is a
/// UUIDv5 of the context session id — stable per conversation, distinct
/// across conversations on a shared client, never the raw session id.
#[tokio::test]
async fn opencode_session_header_derived_from_context() {
    let (srv, wrapper) = capture_server().await;
    let client = opencode_client(
        opencode_cfg("opencode-go", "deepseek-v4-flash", "https://opencode.ai/zen/go/v1"),
        wrapper.clone(),
    )
    .await;

    let ctx_a = context_with_session_id(&Context::background(), "conversation-a");
    let ctx_b = context_with_session_id(&Context::background(), "conversation-b");
    stream_once(&client, &ctx_a).await;
    stream_once(&client, &ctx_a).await;
    stream_once(&client, &ctx_b).await;

    let seen = wrapper.seen();
    assert_eq!(seen.len(), 3);
    let got0 = seen[0].clone().expect("header must be set");
    Uuid::parse_str(&got0).expect("header value must be a UUID");
    assert_ne!(got0, "conversation-a", "raw session ID must not leak");
    assert_eq!(
        Some(&got0),
        seen[1].as_ref(),
        "one conversation must keep one stable ID across requests"
    );
    assert_ne!(
        got0,
        seen[2].clone().expect("header"),
        "distinct conversations on a shared client must not share an ID"
    );
    // The wire value is exactly base's UUIDv5 derivation.
    assert_eq!(got0, opencode_session_id("conversation-a"));

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 3);
    assert_eq!(header_of(&reqs[0]).as_deref(), Some(got0.as_str()));
}

/// Port of `TestOpenCodeSessionHeaderOnCustomProvider`: provider `openai`
/// on an opencode.ai base URL still gets the header, and a registered
/// transport wrapper sees it on every request (Go asserts the wrapper's
/// seen-list equals the server's).
#[tokio::test]
async fn opencode_session_header_on_custom_provider() {
    let (srv, wrapper) = capture_server().await;
    let client = opencode_client(
        opencode_cfg("openai", "kimi-k2.6", "https://opencode.ai/zen/v1"),
        wrapper.clone(),
    )
    .await;

    let ctx_a = context_with_session_id(&Context::background(), "conversation-a");
    let ctx_b = context_with_session_id(&Context::background(), "conversation-b");
    stream_once(&client, &ctx_a).await;
    stream_once(&client, &ctx_b).await;

    let seen = wrapper.seen();
    assert_eq!(seen.len(), 2);
    let got0 = seen[0].clone().expect("header must be set");
    Uuid::parse_str(&got0).expect("header value must be a UUID");
    assert_ne!(
        got0,
        seen[1].clone().expect("header"),
        "distinct conversations on a shared client must not share an ID"
    );

    let reqs = srv.received_requests().await.unwrap();
    let server_seen: Vec<Option<String>> = reqs.iter().map(header_of).collect();
    assert_eq!(
        server_seen, seen,
        "a registered transport wrapper must see the header on every request"
    );
}

/// Port of `TestOpenCodeSessionHeaderFallsBackWithoutSession`: no session on
/// the context → the per-client random UUIDv4 fallback, stable for the
/// client's lifetime.
#[tokio::test]
async fn opencode_session_header_falls_back_without_session() {
    let (srv, wrapper) = capture_server().await;
    let client = opencode_client(
        opencode_cfg("opencode-zen", "gpt-5", "https://opencode.ai/zen/v1"),
        wrapper.clone(),
    )
    .await;

    stream_once(&client, &Context::background()).await;
    stream_once(&client, &Context::background()).await;

    let seen = wrapper.seen();
    assert_eq!(seen.len(), 2);
    let got0 = seen[0].clone().expect("header must still be sent when no session is on the context");
    Uuid::parse_str(&got0).expect("fallback must be a UUID");
    assert_eq!(Uuid::parse_str(&got0).unwrap().get_version_num(), 4);
    assert_eq!(Some(&got0), seen[1].as_ref(), "fallback ID must be stable for the client's lifetime");

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(header_of(&reqs[0]).as_deref(), Some(got0.as_str()));
}

/// Port of `TestOpenCodeSessionHeaderUserOverrideWins`: a header pinned via
/// `provider_opts.http_headers` survives — the middleware leaves it alone.
#[tokio::test]
async fn opencode_session_header_user_override_wins() {
    let (srv, wrapper) = capture_server().await;
    let mut cfg = opencode_cfg("opencode-go", "deepseek-v4-flash", "https://opencode.ai/zen/go/v1");
    cfg.provider_opts.insert(
        "http_headers".into(),
        json!({"X-OpenCode-Session": "pinned-by-user"}),
    );
    let client = opencode_client(cfg, wrapper.clone()).await;

    let ctx = context_with_session_id(&Context::background(), "conversation-a");
    stream_once(&client, &ctx).await;

    let seen = wrapper.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].as_deref(), Some("pinned-by-user"));

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(header_of(&reqs[0]).as_deref(), Some("pinned-by-user"));
}

/// Port of `TestOpenCodeSessionHeaderNotSentToOtherProviders`: session
/// identifiers must not leak to unrelated providers (local base URL → the
/// middleware is not installed).
#[tokio::test]
async fn opencode_session_header_not_sent_to_other_providers() {
    let srv = server().await;
    let cfg = mc("openai", "gpt-4o", &srv.uri());
    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("OPENAI_API_KEY", "test-key")])),
        vec![],
    )
    .await
    .expect("client should construct");

    let ctx = context_with_session_id(&Context::background(), "conversation-a");
    stream_once(&client, &ctx).await;

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(
        header_of(&reqs[0]).is_none(),
        "session identifiers must not leak to unrelated providers"
    );
}

/// ADAPTED port of `TestOpenCodeSessionHeaderNotSentThroughGateway`: Go
/// creates a gateway-backed client (Desktop token) and asserts the session
/// header never reaches the gateway server. RU rejects the gateway at
/// construction with a typed error (`Client::new`), so no request can be
/// sent at all — the assertion becomes the typed rejection + an empty mock
/// (deviation documented in docs/port/model.md).
#[tokio::test]
async fn opencode_session_header_not_sent_through_gateway() {
    let srv = MockServer::start().await;
    let mut cfg = ModelConfig::new("opencode-go", "deepseek-v4-flash");
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));

    let err = Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("OPENCODE_API_KEY", "test-key")])),
        vec![with_gateway(srv.uri())],
    )
    .await
    .expect_err("gateway must be rejected at construction");
    assert!(
        err.to_string()
            .contains("models gateway is not supported yet for OpenAI clients"),
        "unexpected error: {err}"
    );

    let reqs = srv.received_requests().await.unwrap();
    assert!(reqs.is_empty(), "no request may reach the gateway");
}

/// Port of `TestOpenCodeSessionHeaderNotSentToAliasWithOtherBaseURL`: an
/// alias pointed at another host must not receive the session header — the
/// provider name alone never counts.
#[tokio::test]
async fn opencode_session_header_not_sent_to_alias_with_other_base_url() {
    let srv = server().await;
    let mut cfg = mc("opencode-go", "deepseek-v4-flash", &srv.uri());
    cfg.token_key = "OPENCODE_API_KEY".into();
    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("OPENCODE_API_KEY", "test-key")])),
        vec![],
    )
    .await
    .expect("client should construct");

    let ctx = context_with_session_id(&Context::background(), "conversation-a");
    stream_once(&client, &ctx).await;

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(
        header_of(&reqs[0]).is_none(),
        "an alias pointed at another host must not receive the session header"
    );
}

/// Port of `TestOpenCodeWebSocketFallsBackToSSE`: `transport: websocket` on
/// an OpenCode host is ignored (the WS dial bypasses the HTTP middleware
/// chain, so the session header would be lost) — no WS pool is built.
#[tokio::test]
async fn opencode_websocket_falls_back_to_sse() {
    let mut cfg = ModelConfig::new("opencode-zen", "gpt-5");
    cfg.base_url = "https://opencode.ai/zen/v1".to_owned();
    cfg.token_key = "OPENCODE_API_KEY".into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_responses"));
    cfg.provider_opts.insert("transport".into(), json!("websocket"));

    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("OPENCODE_API_KEY", "test-key")])),
        vec![],
    )
    .await
    .expect("client should construct");

    assert!(
        client.ws_pool.is_none(),
        "transport=websocket must be ignored for OpenCode"
    );
}
