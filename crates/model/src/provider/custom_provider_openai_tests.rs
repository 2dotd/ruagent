//! Port of `pkg/model/provider/custom_provider_openai_test.go`: custom
//! OpenAI-compatible providers reach the configured server with the right
//! credentials, endpoint and model.

use std::collections::BTreeMap;

use ruagent_core::chat::Message;
use ruagent_core::Context;
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer};

use super::options;
use super::test_registry::{
    chat_hello_sse, drain_stream, full_test_registry, last_body, last_header, last_path, map_env,
    responses_sse, sse, sse_chunk,
};
use crate::config::{ModelConfig, ModelConfigExt, ProviderConfig};

async fn server(body: String) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(body))
        .mount(&srv)
        .await;
    srv
}

/// The model config names the custom provider; base_url, token_key and
/// api_type come from the `providers:` entry, as teamloader passes it.
#[tokio::test]
async fn with_providers_option() {
    let srv = server(chat_hello_sse("gpt-4o")).await;
    let mut providers = BTreeMap::new();
    providers.insert(
        "my_custom_gateway".to_owned(),
        ProviderConfig {
            api_type: "openai_chatcompletions".into(),
            base_url: srv.uri(),
            token_key: "MY_GATEWAY_TOKEN".into(),
            ..Default::default()
        },
    );
    let cfg = ModelConfig::new("my_custom_gateway", "gpt-4o");
    let p = full_test_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            map_env(&[("MY_GATEWAY_TOKEN", "secret-from-provider")]),
            vec![options::with_providers(providers)],
        )
        .await
        .unwrap();
    let stream = p
        .create_chat_completion_stream(&Context::background(), &[Message::user("Hi")], &[])
        .await
        .unwrap();
    drain_stream(stream).await;

    assert_eq!(
        last_header(&srv, "authorization").await,
        "Bearer secret-from-provider",
        "token should come from the custom provider's token_key"
    );
    assert_eq!(last_path(&srv).await, "/chat/completions");
}

#[tokio::test]
async fn request_reaches_server() {
    let chunk = |delta: serde_json::Value, finish: serde_json::Value| {
        sse_chunk(&json!({
            "id": "test", "object": "chat.completion.chunk", "model": "gpt-4o",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        }))
    };
    let body = chunk(json!({"content": "Hello"}), json!(null))
        + &chunk(json!({}), json!("stop"))
        + &sse_chunk(&json!({
            "id": "test", "object": "chat.completion.chunk", "model": "gpt-4o",
            "choices": [],
            "usage": {"prompt_tokens": 5, "completion_tokens": 1, "total_tokens": 6},
        }))
        + "data: [DONE]\n\n";
    let srv = server(body).await;

    let mut cfg = ModelConfig::new("my_custom_provider", "gpt-4o");
    cfg.base_url = srv.uri();
    cfg.token_key = "MY_CUSTOM_GATEWAY_TOKEN".into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let p = full_test_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            map_env(&[("MY_CUSTOM_GATEWAY_TOKEN", "test-secret-key-123")]),
            vec![],
        )
        .await
        .unwrap();
    let stream = p
        .create_chat_completion_stream(&Context::background(), &[Message::user("Hello")], &[])
        .await
        .unwrap();
    drain_stream(stream).await;

    assert_eq!(
        last_header(&srv, "authorization").await,
        "Bearer test-secret-key-123",
        "token from the custom env var should be used"
    );
    assert_eq!(last_path(&srv).await, "/chat/completions");
    assert_eq!(last_body(&srv).await["model"], json!("gpt-4o"));
}

#[tokio::test]
async fn responses_api_type() {
    let srv = server(responses_sse(&[
        json!({"type": "response.created", "response_id": "resp_test"}),
        json!({"type": "response.output_item.added", "item": {"type": "message", "role": "assistant"}}),
        json!({"type": "response.output_text.delta", "delta": {"text": "Hello"}}),
        json!({"type": "response.done", "status": "completed"}),
    ]))
    .await;
    let mut cfg = ModelConfig::new("responses_provider", "gpt-4o-pro");
    cfg.base_url = srv.uri();
    cfg.token_key = "API_KEY".into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_responses"));
    let p = full_test_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            map_env(&[("API_KEY", "test")]),
            vec![],
        )
        .await
        .unwrap();
    // The mock format may not parse fully; only the path matters.
    let stream = p
        .create_chat_completion_stream(&Context::background(), &[Message::user("Hello")], &[])
        .await
        .unwrap();
    drain_stream(stream).await;
    assert_eq!(last_path(&srv).await, "/responses");
}

/// `api_type: openai_chatcompletions` wins over the `-pro` suffix that would
/// otherwise select the Responses API.
#[tokio::test]
async fn chat_completions_api_type() {
    let srv = server(chat_hello_sse("gpt-4o-pro")).await;
    let mut cfg = ModelConfig::new("openai", "gpt-4o-pro");
    cfg.base_url = srv.uri();
    cfg.token_key = "OPENAI_API_KEY".into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let p = full_test_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            map_env(&[("OPENAI_API_KEY", "test")]),
            vec![],
        )
        .await
        .unwrap();
    let stream = p
        .create_chat_completion_stream(&Context::background(), &[Message::user("Test")], &[])
        .await
        .unwrap();
    drain_stream(stream).await;
    assert_eq!(last_path(&srv).await, "/chat/completions");
}

#[tokio::test]
async fn missing_api_key() {
    let mut cfg = ModelConfig::new("custom_provider", "test-model");
    cfg.base_url = "http://localhost:8888".into();
    cfg.token_key = "MISSING_API_KEY".into();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    let err = full_test_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            map_env(&[]), // Go NewNoEnvProvider: key not set
            vec![],
        )
        .await
        .err()
        .expect("a missing token must fail construction");
    assert!(
        err.to_string().contains("MISSING_API_KEY"),
        "error should name the missing env var: {err}"
    );
}
