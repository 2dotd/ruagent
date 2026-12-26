//! Ports of `searchfilescontent/searchfilescontent_test.go`.

use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_tools::builtin::filesystem::types::SearchFilesContentMeta;
use serde_json::{json, Value};

use crate::components::tool::searchfilescontent::{extract_args, extract_result};
use crate::types::{tool_call_message, Message, ToolStatus};

fn msg_with_meta(meta: Option<Value>) -> Message {
    let mut msg = tool_call_message(
        "root",
        ToolCall {
            function: FunctionCall {
                name: "search_files_content".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool {
            name: "search_files_content".into(),
            ..Default::default()
        },
        ToolStatus::Completed,
    );
    msg.tool_result = meta.map(|meta| ToolCallResult {
        meta: Some(meta),
        ..Default::default()
    });
    msg
}

fn meta_value(match_count: usize, file_count: usize) -> Value {
    serde_json::to_value(SearchFilesContentMeta {
        match_count,
        file_count,
    })
    .expect("meta serializes")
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
            expected: "no matches",
        },
        Case {
            name: "zero matches",
            meta: Some(meta_value(0, 0)),
            expected: "no matches",
        },
        Case {
            name: "single match in single file",
            meta: Some(meta_value(1, 1)),
            expected: "1 match in 1 file",
        },
        Case {
            name: "multiple matches in single file",
            meta: Some(meta_value(5, 1)),
            expected: "5 matches in 1 file",
        },
        Case {
            name: "single match in multiple files",
            meta: Some(meta_value(1, 3)),
            expected: "1 match in 3 files",
        },
        Case {
            name: "multiple matches in multiple files",
            meta: Some(meta_value(42, 7)),
            expected: "42 matches in 7 files",
        },
    ];

    for tc in cases {
        assert_eq!(
            extract_result(&msg_with_meta(tc.meta)),
            tc.expected,
            "{}",
            tc.name
        );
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
        assert_eq!(extract_result(&message), "no matches", "meta {debug}");
    }
}

/// `TestExtractArgs`.
#[test]
fn test_extract_args() {
    struct Case {
        name: &'static str,
        args: &'static str,
        expected: &'static str,
    }
    let cases = [
        Case {
            name: "simple path and query",
            args: r#"{"path": "src", "query": "TODO"}"#,
            expected: "src (TODO)",
        },
        Case {
            name: "regex query",
            args: r#"{"path": ".", "query": "func.*Test", "is_regex": true}"#,
            expected: ". (regex: func.*Test)",
        },
        Case {
            name: "long query gets truncated",
            args: r#"{"path": "pkg", "query": "this is a very long search query that should be truncated"}"#,
            expected: "pkg (this is a very long search ...)",
        },
        Case {
            name: "invalid json",
            args: "invalid",
            expected: "",
        },
    ];

    for tc in cases {
        assert_eq!(extract_args(tc.args), tc.expected, "{}", tc.name);
    }
}
