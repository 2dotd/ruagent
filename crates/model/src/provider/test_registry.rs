//! Port of `pkg/model/provider/test_registry_test.go` plus the shared HTTP
//! helpers of the provider-root wire tests (`writeSSEChunk`, `drainStream`;
//! `collectStreamContent` lives with the integration tests that use it).

use std::sync::Arc;

use futures::StreamExt;
use ruagent_core::provider::MessageStream;
use serde_json::Value;
use wiremock::{MockServer, ResponseTemplate};

use super::factory::Registry;
use super::providers::new_default_registry;
use crate::config::environment::{self, MapEnvProvider};

/// Go `fullTestRegistry`: every built-in factory.
pub(crate) fn full_test_registry() -> Arc<Registry> {
    new_default_registry()
}

pub(crate) fn map_env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

/// Go `writeSSEChunk`: one `data:` frame.
pub(crate) fn sse_chunk(data: &Value) -> String {
    format!("data: {data}\n\n")
}

/// A Chat Completions stream that sends one content delta and stops.
pub(crate) fn chat_hello_sse(model: &str) -> String {
    sse_chunk(&serde_json::json!({
        "id": "test", "object": "chat.completion.chunk", "model": model,
        "choices": [{"index": 0, "delta": {"content": "Hello"}, "finish_reason": "stop"}],
    })) + "data: [DONE]\n\n"
}

/// The minimal Responses stream Go's helpers emit: `event:` + `data:` frames.
pub(crate) fn responses_sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap_or("")))
        .collect()
}

pub(crate) fn sse(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

pub(crate) async fn last_body(srv: &MockServer) -> Value {
    let reqs = srv.received_requests().await.unwrap();
    serde_json::from_slice(&reqs.last().expect("a request reached the mock").body).unwrap()
}

pub(crate) async fn last_header(srv: &MockServer, name: &str) -> String {
    let reqs = srv.received_requests().await.unwrap();
    reqs.last()
        .and_then(|r| r.headers.get(name))
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

pub(crate) async fn last_path(srv: &MockServer) -> String {
    let reqs = srv.received_requests().await.unwrap();
    reqs.last()
        .expect("a request reached the mock")
        .url
        .path()
        .to_owned()
}

/// Go `drainStream`: reads until EOF or the first error.
pub(crate) async fn drain_stream(mut stream: MessageStream) {
    while let Some(item) = stream.next().await {
        if item.is_err() {
            return;
        }
    }
}
