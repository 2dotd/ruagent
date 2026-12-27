//! Port of `pkg/tools/builtin/think/think_test.go` — the runtime-independent
//! tests, 1:1. The `scratchpadRuntime` tests (`TestThinkTool_Handler`,
//! `_SequentialOutput`, `_ConcurrentCalls`) and `_Failures` stay in Go: they
//! exercise `tools.ScratchpadAppender`, which has no Rust counterpart yet
//! (see the module docs).

use ruagent_core::schema::schema_to_map;
use ruagent_core::tools::{NoopRuntime, ToolCall};

use super::*;

/// Go `callThink`.
async fn call_think(
    handler: &dyn ruagent_core::tools::ToolHandler,
    thought: &str,
    rt: &dyn ruagent_core::tools::ToolRuntime,
) -> String {
    let args = format!(
        r#"{{"thought":{}}}"#,
        serde_json::Value::String(thought.into())
    );
    let call = ToolCall::function("1", TOOL_NAME_THINK, args);
    let result = handler
        .call(&Context::background(), &call, rt)
        .await
        .expect("handler call");
    assert!(!result.is_error, "{}", result.output);
    result.output
}

/// Go `TestThinkTool_UnscopedIsEphemeral` — with the scratchpad unported,
/// every runtime sees the Go NopRuntime branch.
#[tokio::test]
async fn think_tool_unscoped_is_ephemeral() {
    let tool = ThinkToolSet::new();
    let all_tools = tool.tools(&Context::background()).await.unwrap();
    let handler = all_tools.into_iter().next().unwrap().handler.unwrap();
    for thought in ["first\nline", "second", ""] {
        let output = call_think(handler.as_ref(), thought, &NoopRuntime).await;
        assert_eq!(output, format!("Thoughts:\n{thought}"));
    }
}

/// Go `TestThinkTool_OutputSchema`.
#[tokio::test]
async fn think_tool_output_schema() {
    let tool = ThinkToolSet::new();
    let all_tools = tool.tools(&Context::background()).await.unwrap();
    assert!(!all_tools.is_empty());
    for tool in all_tools {
        assert!(!tool.output_schema.is_null());
    }
}

/// Go `TestThinkTool_ParametersAreObjects`.
#[tokio::test]
async fn think_tool_parameters_are_objects() {
    let tool = ThinkToolSet::new();
    let all_tools = tool.tools(&Context::background()).await.unwrap();
    assert!(!all_tools.is_empty());
    for tool in all_tools {
        let m = schema_to_map(&tool.parameters).unwrap();
        assert_eq!(
            m.get("type").and_then(serde_json::Value::as_str),
            Some("object")
        );
    }
}
