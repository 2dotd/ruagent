//! Port of `pkg/tools/builtin/environment/environment_test.go`.

use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, NoopRuntime, ToolCall};

use super::*;

/// Go `TestGetEnvironmentInfo_ShapeAndValues`.
#[tokio::test]
async fn test_get_environment_info_shape_and_values() {
    let result = get(Args {});

    let got: Info = serde_json::from_str(&result.output).expect("output is Info JSON");

    assert!(!got.os.is_empty(), "os must be populated");
    assert!(!got.shell.is_empty(), "shell must be populated");

    match std::env::consts::OS {
        "windows" => assert_eq!(got.os, "Windows"),
        "macos" => assert_eq!(got.os, "macOS"),
        "linux" => assert_eq!(got.os, "Linux"),
        _ => {}
    }
}

/// Go `TestGetEnvironmentInfo_ReadOnlyHint` anchors the auto-approval
/// contract: the tool's whole reason to exist as a *tool* (instead of a hook)
/// is that it rides the ReadOnlyHint gate to skip user approval. Dropping the
/// hint would silently reintroduce a modal per call.
#[tokio::test]
async fn test_get_environment_info_read_only_hint() {
    let tool_list = EnvironmentToolSet::new().tools(&Context::background()).await.unwrap();
    assert_eq!(tool_list.len(), 1);
    assert_eq!(
        tool_list[0].annotations.read_only_hint,
        Some(true),
        "get_environment_info must set ReadOnlyHint so the safety layer auto-approves it"
    );
    assert_eq!(tool_list[0].name, TOOL_NAME_GET_ENVIRONMENT_INFO);
}

/// Go `TestGetEnvironmentInfo_NoArguments` guards the "no user-controlled
/// inputs" promise the auto-approval relies on: adding fields to Args would
/// let the model steer what the tool reads, which invalidates the safety
/// argument.
#[tokio::test]
async fn test_get_environment_info_no_arguments() {
    let tool_list = EnvironmentToolSet::new().tools(&Context::background()).await.unwrap();
    assert_eq!(tool_list.len(), 1);

    let schema = args_schema().to_string();
    assert!(
        !schema.contains("\"properties\":{"),
        "Args must remain a zero-field struct so the model cannot steer what the tool reads"
    );
}

/// Go exercises the handler through `ts.get`; the Rust port reaches the same
/// code path through the registered tool handler (args are ignored).
#[tokio::test]
async fn test_environment_handler_matches_direct_call() {
    let tool_list = EnvironmentToolSet::new().tools(&Context::background()).await.unwrap();
    let call = ToolCall {
        function: FunctionCall {
            name: TOOL_NAME_GET_ENVIRONMENT_INFO.into(),
            arguments: "{}".into(),
        },
        ..Default::default()
    };
    let result = tool_list[0]
        .handler
        .as_ref()
        .unwrap()
        .call(&Context::background(), &call, &NoopRuntime)
        .await
        .unwrap();
    assert_eq!(result.output, get(Args {}).output);
}
