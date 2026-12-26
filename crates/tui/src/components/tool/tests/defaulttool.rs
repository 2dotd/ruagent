//! Ports of `defaulttool/render_test.go` (package `defaulttool`).

use std::sync::{Arc, Mutex};

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use serde_json::json;

use crate::ansi;
use crate::components::tool::defaulttool::{decode_arguments, format_value, Kv};
use crate::service::{SessionStateReader, StaticSessionState};
use crate::types::{tool_call_message, ToolStatus};

/// `TestFormatValue_String`.
#[test]
fn test_format_value_string() {
    assert_eq!("hello", format_value(&json!("hello")));
}

/// `TestFormatValue_SingleElementArray`.
#[test]
fn test_format_value_single_element_array() {
    assert_eq!(
        r#"["/src/main/cmd/root/run.go"]"#,
        format_value(&json!(["/src/main/cmd/root/run.go"]))
    );
}

/// `TestFormatValue_MultiElementArray`.
#[test]
fn test_format_value_multi_element_array() {
    let expected = "[\n  \"file1.go\",\n  \"file2.go\",\n  \"file3.go\"\n]";
    assert_eq!(
        expected,
        format_value(&json!(["file1.go", "file2.go", "file3.go"]))
    );
}

/// `TestFormatValue_EmptyArray`.
#[test]
fn test_format_value_empty_array() {
    assert_eq!("[]", format_value(&json!([])));
}

/// `TestFormatValue_Map`.
#[test]
fn test_format_value_map() {
    let expected = "{\n  \"key\": \"value\"\n}";
    assert_eq!(expected, format_value(&json!({"key": "value"})));
}

/// `TestFormatValue_Number`. Deviation: Go passes a `float64(42)`;
/// serde_json keeps the integer literal (see the module's float
/// rendering deviation note).
#[test]
fn test_format_value_number() {
    assert_eq!("42", format_value(&json!(42)));
}

/// `TestDecodeArgumentsAcceptsPartialStringValue`.
#[test]
fn test_decode_arguments_accepts_partial_string_value() {
    let args = decode_arguments(r#"{"path": "/tmp/file", "content": "hello"#).expect("no error");
    assert_eq!(
        vec![
            Kv { key: "path".into(), value: json!("/tmp/file") },
            Kv { key: "content".into(), value: json!("hello") },
        ],
        args
    );
}

/// `TestRendererKeepsLastArgsWhenJSONTemporarilyInvalid`.
#[test]
fn test_renderer_keeps_last_args_when_json_temporarily_invalid() {
    let msg = Arc::new(Mutex::new(tool_call_message(
        "agent",
        ToolCall {
            id: "call-1".into(),
            function: FunctionCall {
                name: "Write".into(),
                arguments: r#"{"path": "/tmp/file", "content": "hello"#.into(),
            },
            ..Default::default()
        },
        Tool {
            name: "Write".into(),
            ..Default::default()
        },
        ToolStatus::Pending,
    )));
    let state: Arc<dyn SessionStateReader> = Arc::new(StaticSessionState::default());

    let mut view = crate::components::tool::defaulttool::new(
        crate::animation::Runtime::new(),
        msg.clone(),
        state,
    );
    view.set_size(80, 0);

    let first = ansi::strip(&view.view());
    assert!(first.contains("content"), "first render: {first}");
    assert!(first.contains("hello"), "first render: {first}");

    msg.lock().unwrap().tool_call.function.arguments.push(',');
    let next = ansi::strip(&view.view());
    assert!(next.contains("content"), "next render: {next}");
    assert!(next.contains("hello"), "next render: {next}");
}
