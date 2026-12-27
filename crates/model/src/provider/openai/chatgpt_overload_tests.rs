//! Port of `provider/openai/chatgpt_overload_test.go`
//! (`TestChatGPTOverloadedStreamErrorIsStructured503`).
//!
//! The ChatGPT backend reports an overloaded server as an in-band SSE error
//! on an HTTP 200 response. The SDK surfaces it as a `*ssestream.StreamError`,
//! so it must still reach the retry loop as a structured 503 carrying the
//! provider-supplied retry interval.
//!
//! Adaptation (same pattern as `chatgpt_tests.rs`): the Go test drives a
//! `chatgpt`-provider client end to end, but `Client::new` still rejects that
//! provider (pending wiring — see the `super::chatgpt` module docs), so the
//! identical wire scenario runs on an `openai`-typed Responses client pointed
//! at a wiremock backend. The in-band-error decode + wrap
//! (`oaistream::decode_sse_json` → `wrap_stream_error`) is
//! provider-agnostic; once the chatgpt branch lands, the only difference is
//! the auth headers on the request.

use super::client::Client;
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{ModelConfig, ModelConfigExt};
use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use ruagent_core::{Context, Error};
use ruagent_support::modelerrors;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The exact in-band overload event the Codex backend sends (Go: the
/// `httptest` handler body).
const OVERLOAD_EVENT: &str = r#"{"type":"error","error":{"message":"Our servers are currently overloaded. Please try again later.","type":"service_unavailable_error","param":null,"code":"server_is_overloaded","headers":{"retry-after":"330","retry-after-ms":"330000"}}}"#;

fn map_env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(
        pairs.iter().map(|(k, v)| (*k, *v)),
    ))
}

/// Go `TestChatGPTOverloadedStreamErrorIsStructured503`.
#[tokio::test]
async fn chatgpt_overloaded_stream_error_is_structured_503() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(format!("data: {OVERLOAD_EVENT}\n\n")),
        )
        .mount(&srv)
        .await;

    let mut cfg = ModelConfig::new("openai", "gpt-5.2");
    cfg.base_url = srv.uri();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_responses"));
    let client = Client::new(
        &Context::background(),
        cfg,
        map_env(&[("OPENAI_API_KEY", "sk-test")]),
        vec![],
    )
    .await
    .expect("client constructs");

    // Go: the stream opens on the HTTP 200 and fails at the first `Recv`.
    let mut stream = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .expect("stream opens on the 200 response");
    let err = match stream.next().await {
        Some(Err(e)) => e,
        other => panic!("expected a stream error, got {other:?}"),
    };

    // Go: `require.ErrorAs(&statusErr)` — the in-band error reaches the
    // retry loop as a structured 503 (Go `*modelerrors.StatusError`).
    match &err {
        Error::Status {
            status,
            retry_after,
            ..
        } => {
            assert_eq!(*status, 503);
            // Go asserts RetryAfter == 330s: `retry-after-ms: 330000` wins
            // over `retry-after: 330`, the same interval either way.
            assert_eq!(*retry_after, Some(Duration::from_secs(330)));
        }
        other => panic!("expected a structured 503, got {other:?}"),
    }
    assert!(
        err.to_string().contains("overloaded"),
        "the provider's message must survive: {err}"
    );

    // Go: `ClassifyModelError` keeps overloaded errors retryable and not
    // rate-limited, so the retry loop honours the hint instead of giving up.
    let (retryable, rate_limited, _) = modelerrors::classify_model_error(&err);
    assert!(retryable, "overloaded server errors must stay retryable");
    assert!(!rate_limited);
}