//! Port of `pkg/model/provider/anthropic/features_integration_test.go`:
//! feature behaviour driven end to end through a real client against the
//! scripted Anthropic server (`anthropictest`, Go `scriptedServer`).
//!
//! Rows are added as their production features land; the ledger in
//! docs/port/model.md tracks which rows are ported.

use std::sync::Arc;

use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use serde_json::{json, Map, Value};

use super::anthropictest::{text_reply, Request, Server};
use super::strict_tools::tests::{strict_object, strict_tool};
use super::strict_tools::MAX_STRICT_OPTIONAL;
use super::Client;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfig, ModelConfigExt, StructuredOutput};
use crate::provider::options::{self, Opt};

/// Go `newScriptedClient`.
async fn scripted_client(srv: &Server, mut cfg: ModelConfig, opts: Vec<Opt>) -> Client {
    cfg.base_url = srv.url().to_owned();
    Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([("ANTHROPIC_API_KEY", "test-key")])),
        opts,
    )
    .await
    .unwrap()
}

fn anthropic_cfg(model: &str, provider_opts: Value) -> ModelConfig {
    let mut cfg = ModelConfig::new("anthropic", model);
    cfg.provider_opts = provider_opts
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    cfg
}

/// Go `chatTurn`: one full streamed turn; stream errors fail the test.
async fn chat_turn(client: &Client, messages: &[Message], tools: &[Tool]) {
    let mut stream = client
        .create_chat_completion_stream(&Context::background(), messages, tools)
        .await
        .unwrap();
    while let Some(item) = stream.next().await {
        item.expect("stream item must be Ok");
    }
}

fn request(srv: &Server, i: usize) -> Request {
    let reqs = srv.requests();
    assert!(i < reqs.len(), "request {i} was never sent");
    reqs[i].clone()
}

/// Go `capturedRequest.tools`.
fn wire_tools(r: &Request) -> Vec<Map<String, Value>> {
    r.body
        .get("tools")
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(|t| t.as_object().cloned()).collect())
        .unwrap_or_default()
}

/// Go `capturedRequest.outputConfig`.
fn output_config(r: &Request) -> Map<String, Value> {
    r.body
        .get("output_config")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// Go `strictSchemaWithDefs`: strict-eligible, with root keywords beyond
/// type/properties/required.
fn strict_schema_with_defs() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {"type": "string"},
            "mode": {"$ref": "#/$defs/mode"},
        },
        "required": ["path"],
        "additionalProperties": false,
        "$defs": {"mode": {"type": "string", "enum": ["read", "write"]}},
    })
}

fn loose_tool() -> Tool {
    strict_tool(
        "loose",
        json!({"type": "object", "properties": {"q": {"type": "string"}}}),
    )
}

/// Go `optionalProps`: a strict object with `n` optional string properties.
fn optional_props(n: usize) -> Value {
    let props: Map<String, Value> = (0..n)
        .map(|i| (format!("p{i}"), json!({"type": "string"})))
        .collect();
    strict_object(Value::Object(props), &[])
}

#[tokio::test]
async fn test_strict_tools_wire_format() {
    let tools = [strict_tool("edit", strict_schema_with_defs()), loose_tool()];
    for (name, provider_opts) in [
        ("standard", json!({"strict_tools": true})),
        (
            "beta",
            json!({"strict_tools": true, "interleaved_thinking": true}),
        ),
    ] {
        let srv = Server::new([text_reply("msg_1", "ok", 10)]).await;
        let client = scripted_client(
            &srv,
            anthropic_cfg("claude-sonnet-4-6", provider_opts),
            vec![],
        )
        .await;
        chat_turn(&client, &[Message::user("hello")], &tools).await;

        let wire = wire_tools(&request(&srv, 0));
        assert_eq!(wire.len(), 2, "{name}");
        let edit = &wire[0];
        assert_eq!(edit["name"], json!("edit"), "{name}");
        assert_eq!(edit["strict"], json!(true), "{name}");
        let schema = &edit["input_schema"];
        let want = strict_schema_with_defs();
        assert_eq!(
            schema["additionalProperties"],
            json!(false),
            "{name}: root additionalProperties survives"
        );
        assert_eq!(
            schema["$defs"], want["$defs"],
            "{name}: root $defs survives"
        );
        assert_eq!(
            schema["required"],
            json!(["path"]),
            "{name}: optional fields stay optional"
        );
        assert_eq!(
            schema["properties"]["mode"],
            json!({"$ref": "#/$defs/mode"}),
            "{name}"
        );

        let loose = &wire[1];
        assert!(
            !loose.contains_key("strict"),
            "{name}: ineligible tool is left non-strict"
        );
        assert!(
            loose["input_schema"].get("additionalProperties").is_none(),
            "{name}: schemas are never rewritten"
        );
    }
}

#[tokio::test]
async fn test_strict_tools_named_tool_fails_request() {
    let srv = Server::new([text_reply("msg_1", "ok", 10)]).await;
    let client = scripted_client(
        &srv,
        anthropic_cfg("claude-sonnet-4-6", json!({"strict_tools": ["loose"]})),
        vec![],
    )
    .await;
    let err = client
        .create_chat_completion_stream(
            &Context::background(),
            &[Message::user("hello")],
            &[loose_tool()],
        )
        .await
        .err()
        .expect("an ineligible named strict tool fails the request");
    assert!(
        err.to_string().contains(r#"strict_tools: tool "loose""#),
        "{err}"
    );
    assert_eq!(srv.requests().len(), 0, "no request is sent");
}

#[tokio::test]
async fn test_strict_tools_output_schema_shares_optional_budget() {
    let output = StructuredOutput {
        name: "report".into(),
        schema: serde_json::from_value(optional_props(MAX_STRICT_OPTIONAL - 1)).unwrap(),
        ..Default::default()
    };
    let tools = [
        strict_tool("fits", optional_props(1)),
        strict_tool("overflows", optional_props(1)),
    ];

    // blanket skips the tool that overflows
    let srv = Server::new([text_reply("msg_1", "{}", 10)]).await;
    let client = scripted_client(
        &srv,
        anthropic_cfg("claude-sonnet-4-6", json!({"strict_tools": true})),
        vec![options::with_structured_output(Some(output.clone()))],
    )
    .await;
    chat_turn(&client, &[Message::user("hello")], &tools).await;
    let req = request(&srv, 0);
    assert!(
        req.betas
            .iter()
            .any(|b| b == "structured-outputs-2025-11-13"),
        "{:?}",
        req.betas
    );
    let wire = wire_tools(&req);
    assert_eq!(wire.len(), 2);
    assert_eq!(wire[0]["strict"], json!(true));
    assert!(!wire[1].contains_key("strict"));
    let format = &output_config(&req)["format"];
    assert_eq!(
        format["schema"]["properties"].as_object().map(Map::len),
        Some(MAX_STRICT_OPTIONAL - 1)
    );

    // named tool over budget fails the request
    let srv = Server::new([text_reply("msg_1", "{}", 10)]).await;
    let client = scripted_client(
        &srv,
        anthropic_cfg(
            "claude-sonnet-4-6",
            json!({"strict_tools": ["fits", "overflows"]}),
        ),
        vec![options::with_structured_output(Some(output))],
    )
    .await;
    let err = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hello")], &tools)
        .await
        .err()
        .expect("over-budget named tool fails");
    assert!(err.to_string().contains(r#"tool "overflows""#), "{err}");
    assert!(err.to_string().contains("optional parameters"), "{err}");
    assert_eq!(srv.requests().len(), 0);
}
