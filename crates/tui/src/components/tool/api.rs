//! Port of `pkg/tui/components/tool/api` (`apitool.go`): the generic
//! API-renderer view — tool name plus an argument summary and an
//! inline result/progress note.

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use crate::animation::Runtime;
use crate::components::spinner::Spinner;
use crate::components::toolcommon::{self, Renderer};
use crate::core::layout::Model;
use crate::human_size::human_size;
use crate::service::SessionStateReader;
use crate::styles;
use crate::types::{Message, ToolStatus};

/// Go's `api.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    // Go captures `lastParams` by pointer in the render closure; the
    // Rust closure is shared, so the cache lives behind a Mutex (same
    // pattern as toolcommon's stable extractors).
    let last_params = Mutex::new(String::new());
    let render: Renderer = Arc::new(move |msg, s, session_state, width, _height| {
        api_render(msg, s, session_state, width, &last_params)
    });
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `api.render`.
fn api_render(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
    last_params: &Mutex<String>,
) -> String {
    let args: Map<String, Value> =
        match toolcommon::parse_args(&msg.tool_call.function.arguments) {
            Ok(args) => args,
            Err(_) => {
                return toolcommon::render_tool(
                    msg,
                    s,
                    &last_params.lock().expect("last params lock"),
                    "",
                    width,
                    session_state.hide_tool_results(),
                )
            }
        };

    // Extract argument summary for the tool call display
    let mut params = String::new();
    let args_text = format_args(&args);
    if !args_text.is_empty() {
        params = format!("({args_text})");
        *last_params.lock().expect("last params lock") = params.clone();
    }

    // Add inline result/progress after the tool name
    match msg.tool_status {
        ToolStatus::Running => {
            // While running, show what we're calling
            let endpoint = extract_endpoint(&args);
            if !endpoint.is_empty() {
                params += &styles::current()
                    .muted_style
                    .render(&format!(": Calling {endpoint}"));
            }
        }
        ToolStatus::Completed => {
            // When completed, show a brief summary inline
            params += &styles::current()
                .muted_style
                .render(&format!(": Received {}", human_size(msg.content.len() as f64)));
        }
        _ => {}
    }

    toolcommon::render_tool(msg, s, &params, "", width, session_state.hide_tool_results())
}

/// Go's `extractEndpoint`: tries to find the endpoint/URL being called.
fn extract_endpoint(args: &Map<String, Value>) -> String {
    if let Some(endpoint) = args.get("endpoint").and_then(Value::as_str) {
        return endpoint.to_string();
    }
    if let Some(url) = args.get("url").and_then(Value::as_str) {
        return url.to_string();
    }
    String::new()
}

/// Go's `formatArgs`: creates a concise string representation of the
/// arguments.
fn format_args(args: &Map<String, Value>) -> String {
    if args.is_empty() {
        return String::new();
    }

    // Check for URL or URLs field (common in fetch tools)
    if let Some(url) = args.get("url").and_then(Value::as_str) {
        if !url.is_empty() {
            return url.to_string();
        }
    }
    if let Some(urls) = args.get("urls").and_then(Value::as_array) {
        if !urls.is_empty() {
            // Extract just the URLs from the array
            let urls: Vec<&str> = urls.iter().filter_map(Value::as_str).collect();
            match urls.len() {
                0 => {}
                1 => return urls[0].to_string(),
                _ => return format!("{} (+{} more)", urls[0], urls.len() - 1),
            }
        }
    }

    // Try to find common parameter names that might indicate what's
    // being queried
    for key in ["query", "q", "search", "message", "prompt", "text"] {
        if let Some(value) = args.get(key).and_then(Value::as_str) {
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }

    // Fallback: show JSON (Go's json.Marshal sorts map keys and escapes
    // HTML characters; sort_json_keys + the escape pass mirror that).
    let mut value = Value::Object(args.clone());
    toolcommon::sort_json_keys(&mut value);
    serde_json::to_string(&value)
        .unwrap_or_default()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}
