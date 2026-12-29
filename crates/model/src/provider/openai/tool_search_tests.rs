//! Port of `tool_search_test.go`.

use super::client::tests::unchecked_client;
use crate::config::{ModelConfig, ModelConfigExt};
use pretty_assertions::assert_eq;
use ruagent_core::tools::Tool;
use serde_json::{json, Value};

fn config(provider: &str, model: &str, opts: Value) -> ModelConfig {
    let mut cfg = ModelConfig::new(provider, model);
    cfg.provider_opts = serde_json::from_value(opts).unwrap();
    cfg
}

fn request_tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "read".into(),
            parameters: json!({"type": "object"}),
            ..Default::default()
        },
        Tool {
            name: "activated".into(),
            parameters: json!({"type": "object"}),
            deferred: true,
            deferred_at_tool_call_id: "call-1".into(),
            ..Default::default()
        },
        Tool {
            name: "write_file".into(),
            description: "Writes a file".into(),
            parameters: json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
            }),
            in_catalog: true,
            search_only: true,
            ..Default::default()
        },
        Tool {
            name: "list_dir".into(),
            parameters: json!({"type": "object"}),
            in_catalog: true,
            search_only: true,
            deferred: true,
            deferred_at_tool_call_id: "call-2".into(),
            ..Default::default()
        },
    ]
}

fn after_add_tool(tools: &[Tool]) -> Vec<Tool> {
    let mut activated = tools[2].clone();
    activated.search_only = false;
    vec![
        tools[0].clone(),
        tools[1].clone(),
        activated,
        tools[3].clone(),
    ]
}

#[tokio::test]
async fn hosted_tool_search_tools_declares_deferred_functions_and_server_search() {
    let client = unchecked_client(config(
        "openai",
        "gpt-5.4",
        json!({"native_tool_search": true}),
    ))
    .await;
    let original_tools = request_tools();

    let (regular, hosted) = client.hosted_tool_search_tools(&original_tools).unwrap();

    assert_eq!(regular.len(), 2);
    assert_eq!(regular[0].name, "read");
    assert_eq!(regular[1].name, "activated");
    assert!(!regular[1].deferred);
    assert!(regular[1].deferred_at_tool_call_id.is_empty());
    assert!(
        original_tools[1].deferred,
        "shared tools must not be mutated"
    );

    assert_eq!(hosted.len(), 3);
    assert_eq!(
        hosted[0],
        json!({
            "type": "function",
            "name": "list_dir",
            "description": "",
            "parameters": {
                "type": "object",
                "properties": {},
                "additionalProperties": false,
                "required": [],
            },
            "strict": true,
            "defer_loading": true,
        })
    );
    assert_eq!(hosted[0]["name"], "list_dir");
    assert_eq!(hosted[0]["defer_loading"], true);
    assert_eq!(hosted[0]["strict"], true);
    assert_eq!(hosted[1]["name"], "write_file");
    assert_eq!(hosted[1]["defer_loading"], true);
    assert_eq!(hosted[1]["strict"], true);
    assert_eq!(
        hosted[2],
        json!({"type": "tool_search", "execution": "server"})
    );

    for (name, again) in [
        ("same list", request_tools()),
        ("after add_tool", after_add_tool(&request_tools())),
    ] {
        let (regular_again, hosted_again) = client.hosted_tool_search_tools(&again).unwrap();
        assert_eq!(regular_again, regular, "{name}");
        assert_eq!(hosted_again, hosted, "{name}");
    }
}

#[tokio::test]
async fn hosted_tool_search_tools_drops_catalog_when_unsupported() {
    let cases = [
        ("not opted in", config("openai", "gpt-5.4", json!({}))),
        (
            "unsupported model",
            config("openai", "gpt-5.2", json!({"native_tool_search": true})),
        ),
        (
            "chatgpt backend",
            config("chatgpt", "gpt-5.4", json!({"native_tool_search": true})),
        ),
        ("custom base_url", {
            let mut cfg = config("openai", "gpt-5.4", json!({"native_tool_search": true}));
            cfg.base_url = "https://vllm.internal/v1".into();
            cfg
        }),
        (
            "chat completions",
            config(
                "openai",
                "gpt-5.4",
                json!({
                    "native_tool_search": true,
                    "api_type": "openai_chatcompletions",
                }),
            ),
        ),
    ];

    for (name, cfg) in cases {
        let client = unchecked_client(cfg).await;
        let request_tools = request_tools();
        let (regular, hosted) = client.hosted_tool_search_tools(&request_tools).unwrap();
        assert!(hosted.is_empty(), "{name}");
        assert_eq!(regular.len(), 2, "{name}");
        assert_eq!(regular[0].name, "read", "{name}");
        assert_eq!(regular[1].name, "activated", "{name}");
        assert!(regular[1].deferred, "{name}: legacy deferral stays active");

        let (regular, hosted) = client
            .hosted_tool_search_tools(&after_add_tool(&request_tools))
            .unwrap();
        assert!(hosted.is_empty(), "{name}");
        assert_eq!(regular.len(), 3, "{name}");
        assert_eq!(regular[2].name, "write_file", "{name}");
    }
}

#[tokio::test]
async fn hosted_tool_search_tools_no_catalog_is_pass_through() {
    let client = unchecked_client(config(
        "openai",
        "gpt-5.4",
        json!({"native_tool_search": true}),
    ))
    .await;
    let request_tools = request_tools()[..2].to_vec();

    let (regular, hosted) = client.hosted_tool_search_tools(&request_tools).unwrap();

    assert!(hosted.is_empty());
    assert_eq!(regular, request_tools);
}

#[tokio::test]
async fn hosted_tool_search_tools_invalid_schema() {
    let client = unchecked_client(config(
        "openai",
        "gpt-5.4",
        json!({"native_tool_search": true}),
    ))
    .await;
    let broken = Tool {
        name: "broken".into(),
        parameters: json!("not an object"),
        in_catalog: true,
        search_only: true,
        ..Default::default()
    };

    assert!(client.hosted_tool_search_tools(&[broken]).is_err());
}
