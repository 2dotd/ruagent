//! Unit tests for the `pkg/acp/toolcall.go` wire builders. The lifecycle
//! wire behavior (report/complete/interrupt send ordering) is covered 1:1
//! in `tool_lifecycle_wire_tests.rs`; these tests pin the builders'
//! content decisions: kinds, titles/details, locations, argument parsing,
//! and the todo plan-update trio.

use ruagent_core::tools::{Tool, ToolAnnotations, ToolCall, ToolCallResult};
use serde_json::{json, Map, Value};

use super::*;
use crate::sdk::types_gen::{SessionUpdate, ToolCallStatus};
use crate::tool_name::TOOL_NAME_KEY;

fn shell_tool() -> Tool {
    Tool {
        name: "shell".into(),
        ..Default::default()
    }
}

fn call(id: &str, name: &str, args: &str) -> ToolCall {
    ToolCall::function(id, name, args)
}

/// Serialize a builder's `SessionUpdate` to a JSON value for wire-shape
/// assertions (the manual `Serialize` impls force the union discriminators).
fn wire(update: &SessionUpdate) -> Value {
    serde_json::to_value(update).expect("update serializes")
}

fn tool_call_variant(update: &SessionUpdate) -> serde_json::Map<String, Value> {
    let v = wire(update);
    assert_eq!(v["sessionUpdate"], "tool_call");
    v.as_object().unwrap().clone()
}

// --- parseToolCallArguments ---

#[test]
fn parse_arguments_object_null_and_fallbacks() {
    assert_eq!(
        parse_tool_call_arguments(r#"{"cmd":"ls"}"#),
        Some(json!({ "cmd": "ls" }).as_object().unwrap().clone())
    );
    // Go: `json.Unmarshal("null", &map)` leaves a nil map, no error.
    assert_eq!(parse_tool_call_arguments("null"), None);
    // Truncated document → the raw fallback.
    let raw = parse_tool_call_arguments(r#"{"secret":"partial"#).expect("fallback");
    assert_eq!(
        raw.get("raw").and_then(Value::as_str),
        Some(r#"{"secret":"partial"#)
    );
    // Valid JSON that is not an object → Go's unmarshal type error → fallback.
    let raw = parse_tool_call_arguments("[1,2]").expect("fallback");
    assert_eq!(raw.get("raw").and_then(Value::as_str), Some("[1,2]"));
    // Empty document → unexpected end of input → fallback.
    let raw = parse_tool_call_arguments("").expect("fallback");
    assert_eq!(raw.get("raw").and_then(Value::as_str), Some(""));
    // Empty object decodes to an empty map (not the fallback).
    assert_eq!(parse_tool_call_arguments("{}"), Some(Map::new()));
}

// --- toolCallTitle / toolCallDetail ---

#[test]
fn title_appends_detail_and_prefers_annotation() {
    let args = json!({ "cmd": "ls -la" });
    let args = args.as_object().unwrap();
    // No annotation: base is the tool name.
    assert_eq!(tool_call_title("shell", "", Some(args)), "shell: ls -la");
    // Annotation wins over the name (cmp.Or).
    assert_eq!(
        tool_call_title("shell", "Terminal", Some(args)),
        "Terminal: ls -la"
    );
    // Detail-less tools fall back to the bare base.
    assert_eq!(tool_call_title("think", "", Some(args)), "think");
    // nil args (JSON null document): no detail, no panic.
    assert_eq!(tool_call_title("shell", "", None), "shell");
}

#[test]
fn detail_picks_first_string_key_and_collapses_whitespace() {
    let args = json!({ "command": "  ls    -la\n" })
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(tool_call_detail("shell", Some(&args)), "ls -la");
    // Key order: cmd first when present.
    let args = json!({ "cmd": "a", "command": "b" })
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(tool_call_detail("shell", Some(&args)), "a");
    // Non-string first hit is skipped in favor of the next key.
    let args = json!({ "cmd": 5, "command": "b" })
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(tool_call_detail("shell", Some(&args)), "b");
    // Blank values are skipped.
    let args = json!({ "cmd": "   ", "command": "b" })
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(tool_call_detail("shell", Some(&args)), "b");
    // Path-key family for read_/write_/edit_/delete_/create_ + directory_tree.
    let args = json!({ "file": "x.txt" }).as_object().unwrap().clone();
    assert_eq!(tool_call_detail("edit_file", Some(&args)), "x.txt");
    // URL family for fetch/http_.
    let args = json!({ "url": "https://x.dev" })
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(tool_call_detail("http_get", Some(&args)), "https://x.dev");
    // Other tools have no detail.
    let args = json!({ "cmd": "a" }).as_object().unwrap().clone();
    assert_eq!(tool_call_detail("think", Some(&args)), "");
}

#[test]
fn detail_truncates_at_80_runes_with_ellipsis() {
    let long = "a".repeat(81);
    let args = json!({ "cmd": long }).as_object().unwrap().clone();
    let detail = tool_call_detail("shell", Some(&args));
    assert_eq!(detail.chars().count(), 80);
    assert!(detail.ends_with('\u{2026}'));
    assert_eq!(detail, format!("{}…", "a".repeat(79)));
    // Exactly 80 runes is untouched.
    let exact = "b".repeat(80);
    let args = json!({ "cmd": exact }).as_object().unwrap().clone();
    assert_eq!(tool_call_detail("shell", Some(&args)), exact);
    // Runes, not bytes: multibyte characters count once.
    let uni = "é".repeat(81);
    let args = json!({ "cmd": uni }).as_object().unwrap().clone();
    let detail = tool_call_detail("shell", Some(&args));
    assert_eq!(detail.chars().count(), 80);
}

// --- determineToolKind ---

#[test]
fn kind_maps_name_prefixes() {
    let tool = shell_tool();
    let cases = [
        ("read_file", ToolKind::read()),
        ("get_thing", ToolKind::read()),
        ("list_dir", ToolKind::read()),
        ("directory_tree", ToolKind::read()),
        ("edit_file", ToolKind::edit()),
        ("write_file", ToolKind::edit()),
        ("update_x", ToolKind::edit()),
        ("create_x", ToolKind::edit()),
        ("add_x", ToolKind::edit()),
        ("delete_file", ToolKind::delete()),
        ("remove_x", ToolKind::delete()),
        ("search_web", ToolKind::search()),
        ("find_x", ToolKind::search()),
        ("think", ToolKind::think()),
        ("fetch", ToolKind::fetch()),
        ("http_get", ToolKind::fetch()),
        ("shell", ToolKind::execute()),
        ("run_cmd", ToolKind::execute()),
        ("exec_cmd", ToolKind::execute()),
        ("stop_x", ToolKind::execute()),
        ("transfer_task", ToolKind::switch_mode()),
        ("handoff", ToolKind::switch_mode()),
        ("mystery", ToolKind::other()),
    ];
    for (name, expected) in cases {
        assert_eq!(determine_tool_kind(name, &tool), expected, "{name}");
    }
}

#[test]
fn kind_falls_back_to_read_only_hint() {
    let read_only = Tool {
        name: "mystery".into(),
        annotations: ToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(determine_tool_kind("mystery", &read_only), ToolKind::read());
    let not_read_only = Tool {
        annotations: ToolAnnotations {
            read_only_hint: Some(false),
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        determine_tool_kind("mystery", &not_read_only),
        ToolKind::other()
    );
    assert_eq!(
        determine_tool_kind("mystery", &shell_tool()),
        ToolKind::other()
    );
}

// --- extractLocations / toolLocationPath ---

#[test]
fn locations_join_relative_and_clean_absolute() {
    let args = json!({ "file": "sub/../before.txt" })
        .as_object()
        .unwrap()
        .clone();
    let locs = extract_locations(Some(&args), "/work");
    assert_eq!(locs.len(), 1);
    assert_eq!(locs[0].path, "/work/before.txt");
    assert_eq!(locs[0].line, None);

    // Absolute paths bypass the working dir but are cleaned.
    let args = json!({ "path": "/abs/./x.txt" })
        .as_object()
        .unwrap()
        .clone();
    let locs = extract_locations(Some(&args), "/work");
    assert_eq!(locs[0].path, "/abs/x.txt");
}

#[test]
fn locations_use_first_path_key_then_break() {
    // Key priority: path, file, filepath, filename, file_path.
    let args = json!({ "file_path": "f.txt" }).as_object().unwrap().clone();
    assert_eq!(
        extract_locations(Some(&args), "/work")[0].path,
        "/work/f.txt"
    );
    // A rejected first key breaks the loop (Go: toolcall.go:190-192):
    // "path" is rejected as a URL scheme → break → no single-path
    // location, but the paths array is still processed.
    let args = json!({ "path": "http://example.com", "paths": ["a.txt"] })
        .as_object()
        .unwrap()
        .clone();
    let locs = extract_locations(Some(&args), "/work");
    assert_eq!(locs.len(), 1);
    assert_eq!(locs[0].path, "/work/a.txt");
    // Empty values fall through to the next key.
    let args = json!({ "path": "", "file": "f.txt" })
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(
        extract_locations(Some(&args), "/work")[0].path,
        "/work/f.txt"
    );
}

#[test]
fn locations_relative_paths_need_absolute_working_dir() {
    let args = json!({ "path": "rel.txt" }).as_object().unwrap().clone();
    assert!(extract_locations(Some(&args), "").is_empty());
    assert!(extract_locations(Some(&args), "relative/wd").is_empty());
    // nil args (JSON null document) → nothing.
    assert!(extract_locations(None, "/work").is_empty());
}

#[test]
fn locations_line_number_guards() {
    let mk = |line: Value| {
        json!({ "path": "a.txt", "line": line })
            .as_object()
            .unwrap()
            .clone()
    };
    let loc = extract_locations(Some(&mk(json!(5))), "/work");
    assert_eq!(loc[0].line, Some(5));
    // Below 1, fractional, and negative values are dropped (Go guards).
    assert_eq!(
        extract_locations(Some(&mk(json!(0))), "/work")[0].line,
        None
    );
    assert_eq!(
        extract_locations(Some(&mk(json!(-1))), "/work")[0].line,
        None
    );
    assert_eq!(
        extract_locations(Some(&mk(json!(2.5))), "/work")[0].line,
        None
    );
    // Non-numbers never satisfy Go's float64 type assertion.
    assert_eq!(
        extract_locations(Some(&mk(json!("5"))), "/work")[0].line,
        None
    );
    // Integers beyond the float64 MaxInt guard are dropped.
    assert_eq!(
        extract_locations(Some(&mk(json!(9_223_372_036_854_775_807_i64))), "/work")[0].line,
        None
    );
}

#[test]
fn locations_paths_array_skips_non_strings() {
    let args = json!({ "paths": ["a.txt", 5, "b.txt", null] })
        .as_object()
        .unwrap()
        .clone();
    let locs = extract_locations(Some(&args), "/work");
    let paths: Vec<&str> = locs.iter().map(|l| l.path.as_str()).collect();
    assert_eq!(paths, vec!["/work/a.txt", "/work/b.txt"]);
}

#[test]
fn location_path_rejects_control_nul_and_urls() {
    assert_eq!(tool_location_path("", "/work"), None);
    assert_eq!(tool_location_path("a\0b", "/work"), None);
    // Scheme-bearing documents are display metadata, not files.
    assert_eq!(tool_location_path("http://example.com/x", "/work"), None);
    assert_eq!(tool_location_path("mailto:x@y.com", "/work"), None);
    // "C:\..." reads as scheme "c" before any separator (Go: url.Parse).
    assert_eq!(tool_location_path("C:\\Users\\x", "/work"), None);
    // A digit-first document has no scheme and joins normally.
    assert_eq!(
        tool_location_path("1st/x.txt", "/work").as_deref(),
        Some("/work/1st/x.txt")
    );
    // Schemes allow + and - after the leading alpha.
    assert_eq!(tool_location_path("a+b-c:d", "/work"), None);
    // A colon after a separator is not a scheme.
    assert_eq!(
        tool_location_path("dir/name:tag", "/work").as_deref(),
        Some("/work/dir/name:tag")
    );
}

// --- buildToolCallStart ---

#[test]
fn start_sets_meta_kind_status_and_raw_input() {
    let update = build_tool_call_start(
        &call("call-1", "shell", r#"{"cmd":"ls -la"}"#),
        &shell_tool(),
        "/work",
    );
    let v = tool_call_variant(&update);
    assert_eq!(v["toolCallId"], "call-1");
    assert_eq!(v["title"], "shell: ls -la");
    assert_eq!(v["kind"], "execute");
    assert_eq!(v["status"], "in_progress");
    assert_eq!(v["rawInput"], json!({ "cmd": "ls -la" }));
    assert!(v.get("locations").is_none(), "empty locations omitted");
    assert_eq!(v["_meta"][TOOL_NAME_KEY], "shell");
}

#[test]
fn start_locations_do_not_inject_raw_input_path() {
    // Go deliberately avoids WithStartLocations because it injects
    // rawInput.path into non-path arguments (toolcall.go:37-38).
    let update = build_tool_call_start(
        &call("c", "edit_file", r#"{"file":"before.txt"}"#),
        &Tool {
            name: "edit_file".into(),
            annotations: ToolAnnotations {
                title: "Edit".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        "/work",
    );
    let v = tool_call_variant(&update);
    assert_eq!(v["locations"], json!([{ "path": "/work/before.txt" }]));
    assert_eq!(v["rawInput"], json!({ "file": "before.txt" }));
    assert_eq!(v["title"], "Edit: before.txt");
    assert_eq!(v["kind"], "edit");
}

#[test]
fn start_null_arguments_omit_raw_input() {
    // Go: a JSON null document leaves the nil map; WithStartRawInput(nil)
    // keeps the field nil (omitempty).
    let update = build_tool_call_start(&call("c", "shell", "null"), &shell_tool(), "/work");
    let v = tool_call_variant(&update);
    assert!(v.get("rawInput").is_none(), "null arguments omit rawInput");
    // A truncated document still carries the raw fallback.
    let update = build_tool_call_start(
        &call("c", "shell", r#"{"secret":"partial"#),
        &shell_tool(),
        "/work",
    );
    let v = tool_call_variant(&update);
    assert_eq!(v["rawInput"], json!({ "raw": r#"{"secret":"partial"# }));
}

// --- buildToolCallComplete ---

#[test]
fn complete_success_and_failure_shapes() {
    let update = build_tool_call_complete(
        "tid",
        "shell",
        "transformed result",
        Some(&ToolCallResult::success("private result")),
    );
    let v = serde_json::to_value(&update).unwrap();
    assert_eq!(v["sessionUpdate"], "tool_call_update");
    assert_eq!(v["toolCallId"], "tid");
    assert_eq!(v["status"], "completed");
    assert_eq!(v["rawOutput"], json!({ "content": "transformed result" }));
    assert_eq!(
        v["content"],
        json!([{
            "type": "content",
            "content": { "type": "text", "text": "transformed result" }
        }])
    );
    assert_eq!(v["_meta"][TOOL_NAME_KEY], "shell");

    // An error result flips the status to failed; the payload still comes
    // from the response, never from result.output.
    let update =
        build_tool_call_complete("tid", "shell", "boom", Some(&ToolCallResult::error("boom")));
    let v = serde_json::to_value(&update).unwrap();
    assert_eq!(v["status"], "failed");
    assert_eq!(v["rawOutput"], json!({ "content": "boom" }));

    // No result at all → completed.
    let update = build_tool_call_complete("tid", "shell", "done", None);
    let v = serde_json::to_value(&update).unwrap();
    assert_eq!(v["status"], "completed");
}

// --- buildToolCallUpdate ---

#[test]
fn update_carries_permission_request_fields() {
    let fields = build_tool_call_update(
        &call("rid", "edit_file", r#"{"file":"x.txt"}"#),
        &shell_tool(),
        &ToolCallStatus::pending(),
        "/work",
    );
    assert_eq!(fields.tool_call_id, "rid");
    assert_eq!(fields.title.as_deref(), Some("edit_file: x.txt"));
    assert_eq!(fields.kind, Some(ToolKind::edit()));
    assert_eq!(fields.status, Some(ToolCallStatus::pending()));
    assert_eq!(fields.raw_input, Some(json!({ "file": "x.txt" })));
    assert_eq!(fields.locations.len(), 1);
    assert_eq!(
        fields.meta.as_ref().unwrap()[TOOL_NAME_KEY],
        json!("edit_file")
    );
    // JSON null arguments leave raw_input unset (Go's nil map).
    let fields = build_tool_call_update(
        &call("rid", "shell", "null"),
        &shell_tool(),
        &ToolCallStatus::in_progress(),
        "/work",
    );
    assert_eq!(fields.raw_input, None);
}

// --- todo trio ---

#[test]
fn todo_tool_names_and_status_mapping() {
    for name in ["create_todo", "create_todos", "update_todos", "list_todos"] {
        assert!(is_todo_tool(name), "{name}");
    }
    assert!(!is_todo_tool("todo"));
    assert!(!is_todo_tool(""));

    assert_eq!(
        map_todo_status_to_acp("pending"),
        PlanEntryStatus::pending()
    );
    assert_eq!(
        map_todo_status_to_acp("in-progress"),
        PlanEntryStatus::in_progress()
    );
    assert_eq!(
        map_todo_status_to_acp("completed"),
        PlanEntryStatus::completed()
    );
    // Unknown statuses default to pending.
    assert_eq!(map_todo_status_to_acp("weird"), PlanEntryStatus::pending());
}

#[test]
fn plan_update_from_todo_metadata() {
    let meta = json!([
        { "id": "1", "description": "first", "status": "completed" },
        { "id": "2", "description": "second", "status": "in-progress" },
        { "id": "3", "description": "third", "status": "pending" },
        { "id": "4", "description": "fourth", "status": "unknown" }
    ]);
    let update = build_plan_update_from_todos(&meta).expect("decodes");
    let v = wire(&update);
    assert_eq!(v["sessionUpdate"], "plan");
    assert_eq!(
        v["entries"],
        json!([
            { "content": "first", "status": "completed", "priority": "medium" },
            { "content": "second", "status": "in_progress", "priority": "medium" },
            { "content": "third", "status": "pending", "priority": "medium" },
            { "content": "fourth", "status": "pending", "priority": "medium" }
        ])
    );

    // Go's DecodeResultMeta rejects nil and undecodable metadata.
    assert!(build_plan_update_from_todos(&Value::Null).is_none());
    assert!(build_plan_update_from_todos(&json!("not an array")).is_none());
    assert!(build_plan_update_from_todos(&json!([5])).is_none());
    // An empty list decodes to an empty plan.
    let update = build_plan_update_from_todos(&json!([])).expect("empty list");
    assert_eq!(wire(&update)["entries"], json!([]));
    // Missing fields decode as Go zero values.
    let update = build_plan_update_from_todos(&json!([{}])).expect("sparse");
    assert_eq!(wire(&update)["entries"][0]["content"], "");
}
