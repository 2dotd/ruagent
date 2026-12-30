//! Port of docker-agent `pkg/acp/toolcall.go` — the wire content builders
//! for tool-call lifecycle updates (start / complete / update), the title
//! and detail derivation, the tool-kind mapping, the location extraction,
//! the argument parsing, and the todo-tool plan-update trio.
//!
//! These are pure builders over [`crate::sdk::helpers`]; the wire send
//! half (Go's `toolCallTracker.report`/`complete`/`interrupt` in
//! `tool_lifecycle.go`) lives in the pending agent/session layer — the
//! test-only wire harness in `tool_lifecycle_wire_tests.rs` mirrors it.
//!
//! Deviations:
//! - `buildToolCallComplete`'s `*fileChange` diff branch (toolcall.go:56-61):
//!   Go type-asserts `event.Result.Meta` to the presentation-only
//!   `*fileChange`; the Rust meta is a serialized `serde_json::Value`, so
//!   the change travels beside the result, keyed by tool call ID
//!   (`filesystem_toolset::take_file_change`).
//! - Go decodes every JSON number as `float64` inside `map[string]any`;
//!   `serde_json` keeps integer precision. The wire shape is identical
//!   except for integers beyond 2^53, which Go would already have
//!   rounded.
//! - `parseToolCallArguments` returns `Option<Map>`: `None` mirrors Go's
//!   nil map from a JSON `null` document (the `rawInput` field stays
//!   unset, omitted on the wire); `Some` mirrors the decoded object or
//!   the `{"raw": ...}` fallback.
//! - `toolLocationPath`'s `url.Parse` error path is approximated by a
//!   local scheme scan mirroring Go's scheme grammar (alpha-first, `:`
//!   before any `/`, `?`, `#`); a document Go rejects as unparsable is
//!   treated as scheme-less here instead of erroring.
//! - The todo tool names are hardcoded constants (the `ruagent-tools`
//!   crate is not a dependency) and the todo metadata decodes through a
//!   local [`TodoWire`] struct instead of `todo.Todo`; Go's
//!   `DecodeResultMeta` typed-assert fast path is unrepresentable (meta
//!   is always a `Value`), so only its JSON-decode path is ported.

use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::sdk::helpers::{
    start_tool_call, text_block, tool_content, update_plan, update_tool_call, with_start_kind,
    with_start_raw_input, with_start_status, with_update_content, with_update_raw_output,
    with_update_status, ToolCallStartOpt,
};
use crate::sdk::types_gen::{
    PlanEntry, PlanEntryPriority, PlanEntryStatus, SessionToolCallUpdate, SessionUpdate,
    SessionUpdateToolCall, ToolCallContent, ToolCallContentDiff, ToolCallLocation, ToolCallStatus,
    ToolCallUpdate, ToolKind,
};
use crate::tool_name::tool_name_meta;

/// Go `buildToolCallStart` (toolcall.go:23-46).
pub fn build_tool_call_start(
    tool_call: &ToolCall,
    tool: &Tool,
    working_dir: &str,
) -> SessionUpdate {
    let name = tool_call.function.name.clone();
    let kind = determine_tool_kind(&name, tool);
    let args = parse_tool_call_arguments(&tool_call.function.arguments);
    let title = tool_call_title(&name, &tool.annotations.title, args.as_ref());
    let locations = extract_locations(args.as_ref(), working_dir);

    let mut opts: Vec<ToolCallStartOpt> = vec![
        Box::new(move |tc: &mut SessionUpdateToolCall| tc.meta = tool_name_meta(&name)),
        with_start_kind(kind),
        with_start_status(ToolCallStatus::in_progress()),
    ];
    // Go applies WithStartRawInput unconditionally; a nil map leaves the
    // field nil (omitted), which here means skipping the opt entirely.
    if let Some(args) = args {
        opts.push(with_start_raw_input(Value::Object(args)));
    }
    if !locations.is_empty() {
        // WithStartLocations also injects rawInput.path, changing
        // non-path arguments (Go: toolcall.go:37-38), so the locations
        // are set directly instead.
        opts.push(Box::new(move |tc: &mut SessionUpdateToolCall| {
            tc.locations = locations;
        }));
    }

    start_tool_call(tool_call.id.clone(), title, opts)
}

/// Go `buildToolCallComplete` (toolcall.go:49-69) over the mapped event
/// fields: the tracker-issued `tool_call_id`, the mapped `tool_name`, and
/// the event's `response`/`result`. The `*fileChange` diff comes from the
/// edit's side-table entry (module docs).
pub fn build_tool_call_complete(
    tool_call_id: &str,
    tool_name: &str,
    response: &str,
    result: Option<&ToolCallResult>,
) -> SessionUpdate {
    let status = if result.is_some_and(|result| result.is_error) {
        ToolCallStatus::failed()
    } else {
        ToolCallStatus::completed()
    };
    let mut content = vec![tool_content(text_block(response))];
    // Taken whatever the outcome, so a failed edit leaves no entry behind.
    let change = crate::filesystem_toolset::take_file_change(tool_call_id);
    if status == ToolCallStatus::completed() && result.is_some() {
        if let Some(change) = change.filter(|c| crate::filesystem::is_abs(&c.path)) {
            content.push(ToolCallContent::Diff(ToolCallContentDiff {
                meta: None,
                new_text: change.new_text,
                old_text: change.old_text,
                path: change.path,
                r#type: "diff".into(),
            }));
        }
    }
    let tool_name = tool_name.to_string();
    update_tool_call(
        tool_call_id,
        [
            Box::new(move |tu: &mut SessionToolCallUpdate| {
                tu.meta = tool_name_meta(&tool_name);
            }),
            with_update_status(status),
            with_update_content(content),
            with_update_raw_output(serde_json::json!({ "content": response })),
        ],
    )
}

/// Go `buildToolCallUpdate` (toolcall.go:72-85) — the raw
/// [`ToolCallUpdate`] struct used by the permission-request flow and by
/// the report Update path.
pub fn build_tool_call_update(
    tool_call: &ToolCall,
    tool: &Tool,
    status: &ToolCallStatus,
    working_dir: &str,
) -> ToolCallUpdate {
    let kind = determine_tool_kind(&tool_call.function.name, tool);
    let args = parse_tool_call_arguments(&tool_call.function.arguments);
    let title = tool_call_title(
        &tool_call.function.name,
        &tool.annotations.title,
        args.as_ref(),
    );
    ToolCallUpdate {
        meta: tool_name_meta(&tool_call.function.name),
        content: vec![],
        kind: Some(kind),
        locations: extract_locations(args.as_ref(), working_dir),
        raw_input: args.map(Value::Object),
        raw_output: None,
        status: Some(status.clone()),
        title: Some(title),
        tool_call_id: tool_call.id.clone(),
    }
}

/// Go `toolCallTitle` (toolcall.go:88-95): appends the command or path so
/// an approval prompt is not just "Shell".
pub fn tool_call_title(
    tool_name: &str,
    annotation: &str,
    args: Option<&Map<String, Value>>,
) -> String {
    let base = if annotation.is_empty() {
        tool_name
    } else {
        annotation
    };
    let detail = tool_call_detail(tool_name, args);
    if detail.is_empty() {
        base.to_string()
    } else {
        format!("{base}: {detail}")
    }
}

/// Go `toolCallDetail` (toolcall.go:97-128).
fn tool_call_detail(tool_name: &str, args: Option<&Map<String, Value>>) -> String {
    let keys: &[&str] = if tool_name == "shell"
        || tool_name.starts_with("run_")
        || tool_name.starts_with("exec_")
        || tool_name.starts_with("stop_")
    {
        &["cmd", "command", "script"]
    } else if tool_name.starts_with("read_")
        || tool_name.starts_with("write_")
        || tool_name.starts_with("edit_")
        || tool_name.starts_with("delete_")
        || tool_name.starts_with("create_")
        || tool_name == "directory_tree"
    {
        &["path", "file", "filepath", "file_path", "filename"]
    } else if tool_name == "fetch" || tool_name.starts_with("http_") {
        &["url"]
    } else {
        return String::new();
    };
    for key in keys {
        let Some(Value::String(value)) = args.and_then(|args| args.get(*key)) else {
            continue;
        };
        // Go `strings.Join(strings.Fields(value), " ")`.
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if value.is_empty() {
            continue;
        }
        const MAX_RUNES: usize = 80;
        if value.chars().count() > MAX_RUNES {
            let truncated: String = value.chars().take(MAX_RUNES - 1).collect();
            return format!("{truncated}\u{2026}");
        }
        return value;
    }
    String::new()
}

/// Go `determineToolKind` (toolcall.go:131-177).
pub fn determine_tool_kind(tool_name: &str, tool: &Tool) -> ToolKind {
    if tool_name.starts_with("read_")
        || tool_name.starts_with("get_")
        || tool_name.starts_with("list_")
        || tool_name == "directory_tree"
    {
        ToolKind::read()
    } else if tool_name.starts_with("edit_")
        || tool_name.starts_with("write_")
        || tool_name.starts_with("update_")
        || tool_name.starts_with("create_")
        || tool_name.starts_with("add_")
    {
        ToolKind::edit()
    } else if tool_name.starts_with("delete_") || tool_name.starts_with("remove_") {
        ToolKind::delete()
    } else if tool_name.starts_with("search_") || tool_name.starts_with("find_") {
        ToolKind::search()
    } else if tool_name == "think" {
        ToolKind::think()
    } else if tool_name == "fetch" || tool_name.starts_with("http_") {
        ToolKind::fetch()
    } else if tool_name == "shell"
        || tool_name.starts_with("stop_")
        || tool_name.starts_with("run_")
        || tool_name.starts_with("exec_")
    {
        ToolKind::execute()
    } else if tool_name == "transfer_task" || tool_name == "handoff" {
        ToolKind::switch_mode()
    } else if tool.annotations.read_only_hint == Some(true) {
        ToolKind::read()
    } else {
        ToolKind::other()
    }
}

/// Go `extractLocations` (toolcall.go:180-215).
pub fn extract_locations(
    args: Option<&Map<String, Value>>,
    working_dir: &str,
) -> Vec<ToolCallLocation> {
    let mut locations = Vec::new();

    let path_keys = ["path", "file", "filepath", "filename", "file_path"];
    for key in path_keys {
        let Some(Value::String(path_val)) = args.and_then(|args| args.get(key)) else {
            continue;
        };
        if path_val.is_empty() {
            continue;
        }
        // Go breaks out of the key loop when the path is rejected.
        let Some(path) = tool_location_path(path_val, working_dir) else {
            break;
        };
        let mut loc = ToolCallLocation {
            meta: None,
            line: None,
            path,
        };
        // Go: `args["line"].(float64)` — every JSON number decodes as a
        // float64 in Go; `as_f64` covers integers and floats alike and
        // rejects non-numbers, matching the failed type assertion.
        if let Some(line) = args
            .and_then(|args| args.get("line"))
            .and_then(Value::as_f64)
        {
            // Go: `line >= 1 && line < float64(int(^uint(0)>>1)) &&
            // line == math.Trunc(line)` — MaxInt as a float64.
            if line >= 1.0 && line < (i64::MAX as f64) && line == line.trunc() {
                loc.line = Some(line as i64);
            }
        }
        locations.push(loc);
        break;
    }

    if let Some(Value::Array(paths)) = args.and_then(|args| args.get("paths")) {
        for p in paths {
            if let Value::String(path_str) = p {
                if let Some(path) = tool_location_path(path_str, working_dir) {
                    locations.push(ToolCallLocation {
                        meta: None,
                        line: None,
                        path,
                    });
                }
            }
        }
    }

    locations
}

/// Go `toolLocationPath` (toolcall.go:218-239): normalizes display
/// metadata without accessing the filesystem. `None` mirrors Go's `""`
/// rejection.
fn tool_location_path(path: &str, working_dir: &str) -> Option<String> {
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    let path = expand_home_dir(path)?;
    if crate::filesystem::is_abs(&path) {
        return Some(crate::filesystem::clean(&path));
    }
    if !crate::filesystem::volume_name(&path).is_empty() {
        return None;
    }
    #[cfg(windows)]
    {
        // Go: `filepath.Separator == '\\' && strings.ContainsAny(path[:1], "/\\")`.
        let bytes = path.as_bytes();
        if !bytes.is_empty() && (bytes[0] == b'/' || bytes[0] == b'\\') {
            return None;
        }
    }
    if has_url_scheme(&path) {
        return None;
    }
    if !crate::filesystem::is_abs(working_dir) {
        return None;
    }
    Some(crate::filesystem::join_paths(&[working_dir, &path]))
}

/// Go `pathx.ExpandHomeDir` (pkg/path/home.go:13-25) + `userHomeDir`
/// (home.go:31-36). `None` mirrors Go's error (home directory unknown).
/// Deviation: Go's `os.UserHomeDir` Windows fallback also consults
/// `%HOMEDRIVE%``%HOMEPATH%`; only `%USERPROFILE%` is mirrored here.
fn expand_home_dir(path: &str) -> Option<String> {
    let is_home_ref =
        path == "~" || path.starts_with("~/") || (cfg!(windows) && path.starts_with("~\\"));
    if !is_home_ref {
        return Some(path.to_string());
    }
    let home = user_home_dir()?;
    if path == "~" {
        Some(crate::filesystem::clean(&home))
    } else {
        Some(crate::filesystem::join_paths(&[&home, &path[2..]]))
    }
}

/// Go `userHomeDir` (pkg/path/home.go:31-36): `$HOME` first, then the
/// platform user-home lookup.
fn user_home_dir() -> Option<String> {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return Some(home);
        }
    }
    #[cfg(windows)]
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.is_empty() {
            return Some(home);
        }
    }
    None
}

/// Local mirror of the Go `url.Parse` scheme rule used by
/// `toolLocationPath`: a scheme is `ALPHA *( ALPHA / DIGIT / "+" / "-" )`
/// terminated by `:` before any `/`, `?`, or `#`. Go additionally rejects
/// unparsable URLs via the parse error; see module docs.
fn has_url_scheme(path: &str) -> bool {
    let mut chars = path.chars().peekable();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    for c in chars.by_ref() {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || c == '+' || c == '-') {
            return false;
        }
    }
    false
}

/// Go `parseToolCallArguments` (toolcall.go:241-248). `None` mirrors the
/// nil map Go's `json.Unmarshal` leaves for a JSON `null` document; the
/// `{"raw": ...}` fallback covers both parse errors and documents that
/// are valid JSON but not objects (Go's unmarshal-into-map type error).
pub fn parse_tool_call_arguments(args_json: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(args_json) {
        Ok(Value::Object(map)) => Some(map),
        Ok(Value::Null) => None,
        Ok(_) => {
            tracing::warn!(
                error = "document is not a JSON object",
                "Failed to parse tool call arguments"
            );
            raw_args_fallback(args_json)
        }
        Err(err) => {
            tracing::warn!(error = %err, "Failed to parse tool call arguments");
            raw_args_fallback(args_json)
        }
    }
}

fn raw_args_fallback(args_json: &str) -> Option<Map<String, Value>> {
    let mut map = Map::new();
    map.insert("raw".into(), Value::String(args_json.to_string()));
    Some(map)
}

/// Go todo tool names (pkg/tools/builtin/todo/types/types.go:7-10),
/// hardcoded because `ruagent-tools` is not a dependency of this crate.
const TODO_TOOL_NAMES: [&str; 4] = ["create_todo", "create_todos", "update_todos", "list_todos"];

/// Go `isTodoTool` (toolcall.go:250-257).
pub fn is_todo_tool(tool_name: &str) -> bool {
    TODO_TOOL_NAMES.contains(&tool_name)
}

/// Local decode target for the todo metadata; Go decodes `[]todo.Todo`
/// (pkg/tools/builtin/todo/types/types.go:13-17). Every field defaults so
/// a missing key decodes as Go's zero value instead of failing.
#[derive(Debug, Deserialize, Default)]
struct TodoWire {
    #[serde(default)]
    #[allow(dead_code)] // decoded for fidelity; only description/status are used
    id: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    status: String,
}

/// Go `buildPlanUpdateFromTodos` (toolcall.go:260-277). The typed-assert
/// fast path of `tools.DecodeResultMeta` is unrepresentable here (meta is
/// always a `serde_json::Value`); only its JSON-decode path is ported, so
/// `null` and undecodable metadata yield `None` (module docs).
pub fn build_plan_update_from_todos(meta: &Value) -> Option<SessionUpdate> {
    let todos: Vec<TodoWire> = match serde_json::from_value(meta.clone()) {
        Ok(todos) => todos,
        Err(_) => {
            tracing::debug!("Cannot decode todo metadata");
            return None;
        }
    };

    let entries: Vec<PlanEntry> = todos
        .iter()
        .map(|td| PlanEntry {
            meta: None,
            content: td.description.clone(),
            status: map_todo_status_to_acp(&td.status),
            priority: PlanEntryPriority::medium(),
        })
        .collect();

    Some(update_plan(entries))
}

/// Go `mapTodoStatusToACP` (toolcall.go:279-290).
pub fn map_todo_status_to_acp(status: &str) -> PlanEntryStatus {
    match status {
        "pending" => PlanEntryStatus::pending(),
        "in-progress" => PlanEntryStatus::in_progress(),
        "completed" => PlanEntryStatus::completed(),
        _ => PlanEntryStatus::pending(),
    }
}

#[cfg(test)]
#[path = "toolcall_tests.rs"]
mod toolcall_tests;
