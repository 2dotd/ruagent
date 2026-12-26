//! Ports of `listdirectory/listdirectory_test.go`.
//!
//! Deviation: `TestExtractResultRedactedMetadata` is skipped — it
//! exercises the hooks executor's secret-redaction transform (a
//! cross-crate hooks-wave integration, like the evaluator-cost skip in
//! the service ledger). Go's dual raw/decoded `any` meta
//! representations collapse to one `serde_json::Value` here, and the
//! tui-side behaviour (counts from absent/foreign meta) is covered by
//! the ports below.

use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_tools::builtin::filesystem::types::ListDirectoryMeta;
use serde_json::{json, Value};

use crate::components::tool::listdirectory::extract_result;
use crate::types::{tool_call_message, Message, ToolStatus};

fn msg_with_meta(meta: Option<Value>) -> Message {
    let mut msg = tool_call_message(
        "root",
        ToolCall {
            function: FunctionCall {
                name: "list_directory".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool {
            name: "list_directory".into(),
            ..Default::default()
        },
        ToolStatus::Completed,
    );
    msg.tool_result =
        meta.map(|meta| ToolCallResult {
            meta: Some(meta),
            ..Default::default()
        });
    msg
}

fn meta_value(files: Option<Vec<&str>>, dirs: Option<Vec<&str>>, truncated: bool) -> Value {
    let meta = ListDirectoryMeta {
        files: files.map(|f| f.into_iter().map(String::from).collect()),
        dirs: dirs.map(|d| d.into_iter().map(String::from).collect()),
        truncated,
    };
    serde_json::to_value(meta).expect("meta serializes")
}

/// `TestExtractResult`.
#[test]
fn test_extract_result() {
    struct Case {
        name: &'static str,
        meta: Option<Value>,
        expected: &'static str,
    }
    let cases = [
        Case {
            name: "nil meta",
            meta: None,
            expected: "empty directory",
        },
        Case {
            name: "empty directory",
            meta: Some(meta_value(None, None, false)),
            expected: "empty directory",
        },
        Case {
            name: "only files",
            meta: Some(meta_value(Some(vec!["a", "b", "c"]), None, false)),
            expected: "3 files",
        },
        Case {
            name: "only one file",
            meta: Some(meta_value(Some(vec!["a"]), None, false)),
            expected: "1 file",
        },
        Case {
            name: "only directories",
            meta: Some(meta_value(None, Some(vec!["a", "b"]), false)),
            expected: "2 directories",
        },
        Case {
            name: "only one directory",
            meta: Some(meta_value(None, Some(vec!["a"]), false)),
            expected: "1 directory",
        },
        Case {
            name: "mixed files and directories",
            meta: Some(meta_value(
                Some(vec!["a", "b", "c"]),
                Some(vec!["d", "e"]),
                false,
            )),
            expected: "3 files and 2 directories",
        },
        Case {
            name: "truncated output",
            meta: Some(meta_value(
                Some(vec!["a", "b"]),
                Some(vec!["c"]),
                true,
            )),
            expected: "2 files and 1 directory (truncated)",
        },
    ];

    for tc in cases {
        assert_eq!(extract_result(&msg_with_meta(tc.meta)), tc.expected, "{}", tc.name);
    }
}

/// `TestExtractResult_NilOrForeignMeta`.
#[test]
fn test_extract_result_nil_or_foreign_meta() {
    // Go iterates `[]any{nil, "unexpected"}` with the meta set on the
    // result; Rust mirrors nil as `meta: None` (the crate's
    // `decode_result_meta` also maps `Value::Null` to None, so the
    // explicit-null case is covered too).
    for meta in [None, Some(Value::Null), Some(json!("unexpected"))] {
        let debug = format!("{meta:?}");
        let message = msg_with_meta(meta);
        assert_eq!(
            extract_result(&message),
            "empty directory",
            "meta {debug}"
        );
    }
}
