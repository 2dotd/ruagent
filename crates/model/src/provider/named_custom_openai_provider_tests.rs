//! Port of `pkg/model/provider/named_custom_openai_provider_test.go`.
//!
//! Go's `httptest` server becomes a wiremock server answering with the same
//! minimal SSE stream for the selected OpenAI API; the request body is read
//! from the server's received requests.

use std::sync::Arc;

use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use serde_json::{json, Value};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::config::environment::{self, MapEnvProvider};
use crate::config::{ModelConfig, ModelConfigExt, ProviderConfig, Providers, ThinkingBudget};
use crate::provider::contracts::ModelProvider;
use crate::provider::options::{self, Opt};
use crate::provider::providers::new_default_registry;

/// Go `captureNamedCustomProviderRequestBody`.
async fn capture_server(api_type: &str) -> MockServer {
    let body = if api_type == "openai_responses" {
        let mut out = String::new();
        for event in [
            json!({"type": "response.created", "response_id": "resp_test"}),
            json!({"type": "response.done", "status": "completed"}),
        ] {
            out.push_str(&format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            ));
        }
        out
    } else {
        let chunk = json!({
            "id": "test", "object": "chat.completion.chunk", "model": "gpt-5.6",
            "choices": [{"index": 0, "delta": {"content": "Hello"}, "finish_reason": "stop"}],
        });
        format!("data: {chunk}\n\ndata: [DONE]\n\n")
    };
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .mount(&server)
        .await;
    server
}

async fn last_body(server: &MockServer) -> Value {
    let requests = server.received_requests().await.unwrap();
    let last = requests.last().expect("a request reached the server");
    serde_json::from_slice(&last.body).expect("request body is JSON")
}

fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().copied()))
}

fn my_openai(server: &MockServer, token_key: &str, api_type: &str) -> Opt {
    let mut providers = Providers::new();
    providers.insert(
        "my_openai".into(),
        ProviderConfig {
            base_url: server.uri(),
            token_key: token_key.into(),
            api_type: api_type.into(),
            ..Default::default()
        },
    );
    options::with_providers(providers)
}

/// Go `drainStream` after `CreateChatCompletionStream`.
async fn stream_once(p: &Arc<dyn ModelProvider>, tools: &[Tool]) {
    let mut stream = p
        .create_chat_completion_stream(&Context::background(), &[Message::user("Hi")], tools)
        .await
        .expect("stream created");
    while stream.next().await.is_some() {}
}

async fn new_provider(
    cfg: &ModelConfig,
    env: Arc<dyn environment::Provider>,
    opts: Vec<Opt>,
) -> Arc<dyn ModelProvider> {
    new_default_registry()
        .new_provider(&Context::background(), cfg, env, opts)
        .await
        .expect("provider created")
}

fn alias_cfg(server: &MockServer, provider: &str, spoof: Option<bool>) -> ModelConfig {
    let mut cfg = ModelConfig::new(provider, "gpt-5.6");
    cfg.base_url = server.uri();
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    if let Some(spoof) = spoof {
        cfg.provider_opts
            .insert("openai_vendor".into(), json!(spoof));
    }
    cfg
}

/// Go `TestNamedCustomOpenAIProvider_ChatCompletions_NoThinking_SendsNoneEffort`.
#[tokio::test]
async fn named_custom_openai_provider_chat_completions_no_thinking_sends_none_effort() {
    let server = capture_server("openai_chatcompletions").await;
    let cfg = ModelConfig::new("my_openai", "gpt-5.6");
    let p = new_provider(
        &cfg,
        env(&[("MY_OPENAI_TOKEN", "secret")]),
        vec![
            my_openai(&server, "MY_OPENAI_TOKEN", "openai_chatcompletions"),
            options::with_no_thinking(),
        ],
    )
    .await;
    stream_once(&p, &[]).await;
    assert_eq!(last_body(&server).await["reasoning_effort"], "none");
}

/// Go `TestNamedCustomOpenAIProvider_Responses_NoThinking_SendsNoneEffort`.
#[tokio::test]
async fn named_custom_openai_provider_responses_no_thinking_sends_none_effort() {
    let server = capture_server("openai_responses").await;
    let cfg = ModelConfig::new("my_openai", "gpt-5.6");
    let p = new_provider(
        &cfg,
        env(&[("MY_OPENAI_TOKEN", "secret")]),
        vec![
            my_openai(&server, "MY_OPENAI_TOKEN", "openai_responses"),
            options::with_no_thinking(),
        ],
    )
    .await;
    stream_once(&p, &[]).await;
    assert_eq!(last_body(&server).await["reasoning"]["effort"], "none");
}

/// Go `TestNamedCustomOpenAIProvider_UnrecognizedAlias_KeepsLowFallback`
/// (xai, mistral).
#[tokio::test]
async fn named_custom_openai_provider_unrecognized_alias_keeps_low_fallback() {
    for (provider, token_key) in [("xai", "XAI_API_KEY"), ("mistral", "MISTRAL_API_KEY")] {
        let server = capture_server("openai_chatcompletions").await;
        let p = new_provider(
            &alias_cfg(&server, provider, None),
            env(&[(token_key, "secret")]),
            vec![options::with_no_thinking()],
        )
        .await;
        stream_once(&p, &[]).await;
        assert_eq!(
            last_body(&server).await["reasoning_effort"],
            "low",
            "{provider}"
        );
    }
}

/// Go `TestNamedCustomOpenAIProvider_SpoofedProviderOptsCannotForceNone`.
#[tokio::test]
async fn named_custom_openai_provider_spoofed_provider_opts_cannot_force_none() {
    for (provider, token_key) in [("xai", "XAI_API_KEY"), ("mistral", "MISTRAL_API_KEY")] {
        let server = capture_server("openai_chatcompletions").await;
        let p = new_provider(
            &alias_cfg(&server, provider, Some(true)),
            env(&[(token_key, "secret")]),
            vec![options::with_no_thinking()],
        )
        .await;
        stream_once(&p, &[]).await;
        assert_eq!(
            last_body(&server).await["reasoning_effort"],
            "low",
            "{provider}"
        );
    }
}

/// Go `TestNamedCustomOpenAIProvider_SpoofedProviderOptsCannotSuppressNone`.
#[tokio::test]
async fn named_custom_openai_provider_spoofed_provider_opts_cannot_suppress_none() {
    let server = capture_server("openai_chatcompletions").await;
    let mut cfg = ModelConfig::new("my_openai", "gpt-5.6");
    cfg.provider_opts
        .insert("openai_vendor".into(), json!(false));
    let p = new_provider(
        &cfg,
        env(&[("MY_OPENAI_TOKEN", "secret")]),
        vec![
            my_openai(&server, "MY_OPENAI_TOKEN", "openai_chatcompletions"),
            options::with_no_thinking(),
        ],
    )
    .await;
    stream_once(&p, &[]).await;
    assert_eq!(last_body(&server).await["reasoning_effort"], "none");
}

/// Go `TestNamedCustomOpenAIProvider_GPT6NoneEffort` (2 APIs × 2 models ×
/// explicit/no_thinking).
#[tokio::test]
async fn named_custom_openai_provider_gpt6_none_effort() {
    let tool = Tool {
        name: "get_time".into(),
        description: "get the time".into(),
        parameters: json!({"type": "object", "properties": {}}),
        ..Default::default()
    };
    for api_type in ["openai_responses", "openai_chatcompletions"] {
        for model in ["gpt-6-sol", "gpt-6-luna"] {
            for mode in ["explicit", "no_thinking"] {
                let name = format!("{api_type}/{model}/{mode}");
                let server = capture_server(api_type).await;
                let mut cfg = ModelConfig::new("my_openai", model);
                let mut opts = vec![my_openai(&server, "MY_TOKEN", api_type)];
                if mode == "explicit" {
                    cfg.thinking_budget = Some(ThinkingBudget::effort("none"));
                } else {
                    opts.push(options::with_no_thinking());
                }
                let p = new_provider(&cfg, env(&[("MY_TOKEN", "secret")]), opts).await;
                stream_once(&p, std::slice::from_ref(&tool)).await;
                let body = last_body(&server).await;
                let effort = if api_type == "openai_responses" {
                    &body["reasoning"]["effort"]
                } else {
                    &body["reasoning_effort"]
                };
                assert_eq!(effort, "none", "{name}");
            }
        }
    }
}
