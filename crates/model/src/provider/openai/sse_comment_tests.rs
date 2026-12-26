//! Ports of the SSE comment-line regression tests (`sse_comment_test.go`,
//! docker-agent#2349): OpenRouter prefixes SSE streams with
//! `: OPENROUTER PROCESSING` comment lines on both the Chat Completions and
//! the Responses API path; the decoder must ignore them.

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::ModelConfigExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Go `writeSSEWithComments`: two `:` comment lines (as OpenRouter sends
/// during processing) prefix the SSE frames.
fn sse_with_comments(body: String) -> ResponseTemplate {
    let mut full = String::from(": OPENROUTER PROCESSING\n: OPENROUTER PROCESSING\n");
    full.push_str(&body);
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(full)
}

fn openrouter_cfg(base_url: &str, api_type: &str) -> ModelConfig {
    let mut cfg = ModelConfig::new("openrouter", "test-model");
    cfg.base_url = base_url.to_owned();
    cfg.token_key = "OPENROUTER_API_KEY".into();
    cfg.provider_opts.insert("api_type".into(), json!(api_type));
    cfg
}

fn env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

/// Drains the stream and concatenates every delta content, as both Go tests do.
async fn drain_content(client: &Client) -> String {
    let stream = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &[])
        .await
        .unwrap();
    let mut content = String::new();
    for chunk in stream.collect::<Vec<_>>().await {
        let chunk = chunk.unwrap();
        for choice in &chunk.choices {
            content.push_str(&choice.delta.content);
        }
    }
    content
}

#[tokio::test]
async fn sse_comment_lines_chat_completions() {
    let chunks = [
        json!({"id": "gen-123", "object": "chat.completion.chunk", "model": "test", "choices": [{"index": 0, "delta": {"role": "assistant", "content": ""}, "finish_reason": null}]}),
        json!({"id": "gen-123", "object": "chat.completion.chunk", "model": "test", "choices": [{"index": 0, "delta": {"content": "hello"}, "finish_reason": null}]}),
        json!({"id": "gen-123", "object": "chat.completion.chunk", "model": "test", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
        json!({"id": "gen-123", "object": "chat.completion.chunk", "model": "test", "choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 1, "total_tokens": 11}}),
    ];
    let mut body = String::new();
    for chunk in &chunks {
        body.push_str(&format!("data: {chunk}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");

    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(sse_with_comments(body))
        .mount(&srv)
        .await;

    let client = Client::new(
        &Context::background(),
        openrouter_cfg(&srv.uri(), "openai_chatcompletions"),
        env(&[("OPENROUTER_API_KEY", "test-key")]),
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(drain_content(&client).await, "hello");
}

#[tokio::test]
async fn sse_comment_lines_responses() {
    let events = [
        (
            "response.output_text.delta",
            json!({"type": "response.output_text.delta", "delta": "hello", "item_id": "item-1"}),
        ),
        (
            "response.completed",
            json!({"type": "response.completed", "response": {"id": "resp-123", "status": "completed", "output": [{"type": "message", "id": "item-1"}], "usage": {"input_tokens": 10, "output_tokens": 1, "total_tokens": 11, "input_tokens_details": {"cached_tokens": 0}, "output_tokens_details": {"reasoning_tokens": 0}}}}),
        ),
    ];
    let mut body = String::new();
    for (event_type, event) in &events {
        body.push_str(&format!("event: {event_type}\ndata: {event}\n\n"));
    }

    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .respond_with(sse_with_comments(body))
        .mount(&srv)
        .await;

    let client = Client::new(
        &Context::background(),
        openrouter_cfg(&srv.uri(), "openai_responses"),
        env(&[("OPENROUTER_API_KEY", "test-key")]),
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(drain_content(&client).await, "hello");
}