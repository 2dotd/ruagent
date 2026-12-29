//! Port of `tool_deferrals_test.go`.

use super::client::tests::{client, drain, mc, server, unchecked_client};
use crate::config::{ModelConfig, ModelConfigExt};
use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::tools::{Tool, ToolCall};
use serde_json::{json, Value};

#[tokio::test]
async fn supports_deferred_tools_compatibility() {
    assert!(unchecked_client(ModelConfig::new("openai", "gpt-5.4"))
        .await
        .supports_deferred_tools());
    assert!(
        !unchecked_client(ModelConfig::new("openai", "gpt-5.4-nano"))
            .await
            .supports_deferred_tools()
    );
    let mut custom = ModelConfig::new("custom", "gpt-5.4");
    custom
        .provider_opts
        .insert("supports_deferred_tools".into(), json!(true));
    assert!(unchecked_client(custom).await.supports_deferred_tools());
}

#[tokio::test]
async fn responses_api_loads_deferred_tools_through_client_tool_search() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-5.4", &srv.uri());
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_responses"));
    let client = client(cfg, vec![]).await;

    let read = Tool {
        name: "read".into(),
        parameters: json!({"type": "object"}),
        ..Default::default()
    };
    let search = Tool {
        name: "search".into(),
        parameters: json!({"type": "object"}),
        deferred: true,
        deferred_at_tool_call_id: "call-1".into(),
        ..Default::default()
    };
    let initial_messages = vec![Message::user("hi")];
    let loaded_messages = vec![
        Message::user("hi"),
        Message {
            role: MessageRole::Assistant,
            tool_calls: vec![ToolCall::function("call-1", "add_tool", "{}")],
            ..Default::default()
        },
        Message::tool_result("call-1", "activated", false),
    ];

    drain(&client, &initial_messages, std::slice::from_ref(&read)).await;
    drain(&client, &loaded_messages, &[read, search]).await;

    let requests = srv.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    let requests: Vec<Value> = requests
        .iter()
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert_eq!(requests[0]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(requests[0]["tools"][0]["name"], "read");
    assert_eq!(requests[1]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(requests[1]["tools"][0]["name"], "read");

    let input = requests[1]["input"].as_array().unwrap();
    let call = input
        .iter()
        .find(|item| item["type"] == "tool_search_call")
        .expect("client tool_search call");
    let output = input
        .iter()
        .find(|item| item["type"] == "tool_search_output")
        .expect("client tool_search output");
    assert_eq!(call["execution"], "client");
    assert_eq!(call["call_id"], output["call_id"]);
    assert_eq!(output["tools"].as_array().unwrap().len(), 1);
    assert_eq!(output["tools"][0]["name"], "search");
    assert_eq!(output["tools"][0]["defer_loading"], true);
}
