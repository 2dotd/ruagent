//! Ports of `provider/anthropic/opencode_test.go` (2 funcs): the OpenCode
//! session header on a real anthropic client. Go lets a client configured
//! for `https://opencode.ai/zen` hit a local server through a redirect
//! `http.RoundTripper`; RU's seam is the transport-wrapper middleware —
//! [`RedirectWrapper`] records the header it saw and rewrites the request
//! origin to the local mock, so no test touches the real network.
//!
//! Chain order mirrors Go (`anthropic/client.go:95-99`): `Client::new`
//! installs the user wrapper first (`options::wrap_transport`) and the
//! opencode middleware last (`base::wrap_opencode_session`, outermost), so
//! the wrapper — and then the server — see the header on every request.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use ruagent_core::Context;
use uuid::Uuid;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::client::Client;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfig, ModelConfigExt};
use crate::httpclient::{context_with_session_id, HttpError, HttpResult, Middleware, Next};
use crate::provider::base::{opencode_session_id, OPENCODE_SESSION_HEADER};
use crate::provider::options::with_http_transport_wrapper;

/// Go `writeMinimalAnthropicSSE`: the stream adapter treats `message_stop`
/// as a first-class event, so a single event finalizes the stream.
const MINIMAL_SSE: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

/// Go `redirectTransport`: records the session header the wrapper itself
/// saw, then rewrites the request origin to the local server (Go changes
/// only scheme/host; RU rebuilds the request from parts with a local
/// origin — the caller's request is never structurally modified).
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

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_owned())
}

/// Go `startOpenCodeCapture`: answers every POST with the minimal SSE and
/// records the header the server saw.
async fn capture_server() -> (MockServer, Arc<RedirectWrapper>) {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(MINIMAL_SSE))
        .mount(&srv)
        .await;
    let wrapper = Arc::new(RedirectWrapper {
        to: srv.uri(),
        seen: Mutex::new(Vec::new()),
    });
    (srv, wrapper)
}

/// Go `streamOnce`: one full stream on `ctx`.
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

/// Port of `TestOpenCodeSessionHeaderOnCustomProvider`: provider
/// `anthropic` on an opencode.ai base URL still gets the header — a UUIDv5
/// of the context session id, stable per conversation, distinct across
/// conversations — and a registered transport wrapper sees it on every
/// request (Go asserts the wrapper's seen-list equals the server's).
#[tokio::test]
async fn opencode_session_header_on_custom_provider() {
    let (srv, wrapper) = capture_server().await;
    let mut cfg = ModelConfig::new("anthropic", "claude-sonnet-4-6");
    cfg.base_url = "https://opencode.ai/zen".to_owned();
    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("ANTHROPIC_API_KEY", "test-key")])),
        vec![with_http_transport_wrapper(wrapper.clone())],
    )
    .await
    .expect("client should construct");

    let ctx_a = context_with_session_id(&Context::background(), "conversation-a");
    let ctx_b = context_with_session_id(&Context::background(), "conversation-b");
    stream_once(&client, &ctx_a).await;
    stream_once(&client, &ctx_a).await;
    stream_once(&client, &ctx_b).await;

    let reqs = srv.received_requests().await.unwrap();
    let got: Vec<Option<String>> = reqs.iter().map(header_of).collect();
    assert_eq!(got.len(), 3, "3 requests: ctxA twice, ctxB once");
    let got0 = got[0].clone().expect("header must be set");
    Uuid::parse_str(&got0).expect("header value must be a UUID");
    assert_ne!(got0, "conversation-a", "raw session ID must not leak");
    assert_eq!(
        Some(&got0),
        got[1].as_ref(),
        "one conversation must keep one stable ID across requests"
    );
    assert_ne!(
        got0,
        got[2].clone().expect("header"),
        "distinct conversations on a shared client must not share an ID"
    );
    // The wire value is exactly base's UUIDv5 derivation.
    assert_eq!(got0, opencode_session_id("conversation-a"));
    assert_eq!(
        got,
        wrapper.seen(),
        "a registered transport wrapper must see the header on every request"
    );
}

/// Port of `TestOpenCodeSessionHeaderNotSentToAnthropic`: a non-OpenCode
/// base URL never receives the session header (the middleware is not
/// installed). Go asserts the recorded value is empty; RU records absence,
/// so the assertion is `is_none()` — same guarantee.
#[tokio::test]
async fn opencode_session_header_not_sent_to_anthropic() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(MINIMAL_SSE))
        .mount(&srv)
        .await;
    let mut cfg = ModelConfig::new("anthropic", "claude-sonnet-4-6");
    cfg.base_url = srv.uri().to_string();
    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("ANTHROPIC_API_KEY", "test-key")])),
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
