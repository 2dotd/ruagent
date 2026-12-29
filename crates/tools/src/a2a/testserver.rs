//! Fake A2A agents for the toolset tests, standing in for the a2a-go
//! servers Go's tests run (`a2asrv.NewJSONRPCHandler` for 0.3 and 1.0,
//! `NewStaticAgentCardHandler`). Each answers `message/stream` (0.3) or
//! `SendStreamingMessage` (1.0) with one SSE frame holding an agent
//! message, and nothing else, so a client speaking the wrong version or
//! posting to the wrong endpoint fails.

use std::collections::BTreeMap;
use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::tools::{NoopRuntime, ToolCall};
use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::client::WELL_KNOWN_AGENT_CARD_PATH;
use super::{A2aToolset, HeaderExpander, Options};
use ruagent_core::tools::ToolSet;

pub(super) fn ctx() -> Context {
    Context::background()
}

fn sse(result: Value) -> ResponseTemplate {
    let frame = json!({"jsonrpc": "2.0", "id": "1", "result": result});
    ResponseTemplate::new(200).set_body_raw(format!("data: {frame}\n\n"), "text/event-stream")
}

/// Go `testA2AHandler` behind `goa2asrv.NewJSONRPCHandler` (A2A 0.3): the
/// agent answers `text`.
pub(super) fn v0_agent(at: &str, text: &str) -> Mock {
    Mock::given(method("POST"))
        .and(path(at))
        .and(body_partial_json(json!({"method": "message/stream"})))
        .respond_with(sse(json!({
            "kind": "message",
            "messageId": "m1",
            "role": "agent",
            "parts": [{"kind": "text", "text": text}],
        })))
}

/// Go `testV1Executor` behind `a2asrvv1.NewJSONRPCHandler` (A2A 1.0).
pub(super) fn v1_agent(at: &str) -> Mock {
    Mock::given(method("POST"))
        .and(path(at))
        .and(body_partial_json(json!({"method": "SendStreamingMessage"})))
        .respond_with(sse(json!({"message": {
            "messageId": "m1",
            "role": "ROLE_AGENT",
            "parts": [{"text": "ok"}],
        }})))
}

/// Serves `card` as JSON at `at`.
pub(super) fn card_at(at: &str, card: Value) -> Mock {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(card))
}

/// Go's `goa2a.AgentCard{...}` literal (A2A 0.3) with a skill, for `url`.
pub(super) fn v0_card(url: &str, with_skill: bool) -> Value {
    let mut card = json!({
        "name": "test",
        "description": "test",
        "url": url,
        "version": "1.0.0",
        "protocolVersion": "0.3.0",
        "preferredTransport": "JSONRPC",
        "capabilities": {"streaming": true},
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [],
    });
    if with_skill {
        card["skills"] =
            json!([{"id": "test", "name": "test", "description": "test", "tags": ["test"]}]);
    }
    card
}

/// Go `testV1Card`.
pub(super) fn v1_card(interfaces: Value) -> Value {
    json!({
        "name": "test",
        "description": "test",
        "version": "1.0.0",
        "supportedInterfaces": interfaces,
        "capabilities": {"streaming": true},
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [{"id": "test", "name": "test", "description": "test", "tags": ["test"]}],
    })
}

/// Go `a2av1.NewAgentInterface(url, binding)`.
pub(super) fn v1_interface(url: &str, binding: &str) -> Value {
    json!({"url": url, "protocolBinding": binding, "protocolVersion": "1.0"})
}

/// Go `legacyCardJSON`: an A2A 0.3 card for rpc_url with fields overridden.
pub(super) fn legacy_card_json(rpc_url: &str, fields: Value) -> Value {
    let mut card = json!({
        "name": "test",
        "description": "test",
        "version": "1.0.0",
        "protocolVersion": "0.3.0",
        "url": rpc_url,
        "preferredTransport": "JSONRPC",
        "capabilities": {"streaming": true},
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [{"id": "test", "name": "test", "description": "test", "tags": ["test"]}],
    });
    if let (Some(card), Value::Object(fields)) = (card.as_object_mut(), fields) {
        card.extend(fields);
    }
    card
}

/// Go `serveAgent`: serves card_json(serverURL) at the well-known path and
/// an A2A 0.3 agent at /invoke.
pub(super) async fn serve_agent(card_json: impl FnOnce(&str) -> Value) -> MockServer {
    let server = MockServer::start().await;
    v0_agent("/invoke", "ok").mount(&server).await;
    card_at(WELL_KNOWN_AGENT_CARD_PATH, card_json(&server.uri()))
        .mount(&server)
        .await;
    server
}

pub(super) fn allow_private() -> Options {
    Options {
        allow_private_ips: true,
        ..Default::default()
    }
}

/// Go `identityExpander`.
pub(super) struct IdentityExpander;

#[async_trait::async_trait]
impl HeaderExpander for IdentityExpander {
    async fn expand_map(
        &self,
        _ctx: &Context,
        values: Option<&BTreeMap<String, String>>,
    ) -> Option<BTreeMap<String, String>> {
        values.cloned()
    }
}

/// Go `assertToolSetCalls`: starts, lists one tool, and gets "ok" back.
pub(super) async fn assert_tool_set_calls(tool_set: A2aToolset) {
    tool_set.start_toolset(&ctx()).await.expect("Start()");
    let tools = tool_set.tools(&ctx()).await.expect("Tools()");
    assert_eq!(tools.len(), 1, "Tools() returned {} tools", tools.len());
    let result = call(&tools[0]).await.expect("Handler()");
    assert_eq!(result.output, "ok", "Handler() result = {result:?}");
}

/// Calls a tool with `{"message":"hello"}`.
pub(super) async fn call(
    tool: &ruagent_core::tools::Tool,
) -> ruagent_core::Result<ruagent_core::tools::ToolCallResult> {
    let handler: Arc<dyn ruagent_core::tools::ToolHandler> =
        tool.handler.clone().expect("tool handler");
    handler.call(&ctx(), &hello_call(), &NoopRuntime).await
}

pub(super) fn hello_call() -> ToolCall {
    let mut call = ToolCall::default();
    call.function.arguments = r#"{"message":"hello"}"#.into();
    call
}
