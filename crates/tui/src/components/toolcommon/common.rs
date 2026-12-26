//! Port of `pkg/tui/components/toolcommon/common.go`.

use std::time::{Duration, SystemTime};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::components::spinner::Spinner;
use crate::core::layout::Model;
use crate::lipgloss;
use crate::styles;
use crate::types::{Message, ToolStatus};

use super::truncate::{truncate_text, wrap_lines, wrap_text_with_indent};

/// Go's `ParseArgs`: unmarshals JSON arguments into a typed struct.
/// Returns an error if parsing fails.
///
/// Deviation: Go returns the zero value of `T` alongside the error;
/// Rust's `Result` only carries `T` on success. Callers check the error
/// first, so behaviour matches.
pub fn parse_args<T: DeserializeOwned>(args: &str) -> Result<T, serde_json::Error> {
    match serde_json::from_str::<T>(args) {
        Ok(value) => Ok(value),
        Err(err) => {
            let (fixed, ok) = try_fix_partial_json(args);
            if ok {
                if let Ok(value) = serde_json::from_str::<T>(&fixed) {
                    return Ok(value);
                }
            }
            Err(err)
        }
    }
}

/// Go's `tryFixPartialJSON`: attempts to complete a partial JSON object
/// by closing any unclosed strings, arrays, and objects. Returns the
/// fixed JSON and `true` if a fix was attempted, or the original string
/// and `false` if input is empty or not a valid JSON object start.
pub(crate) fn try_fix_partial_json(s: &str) -> (String, bool) {
    if s.is_empty() || !s.starts_with('{') {
        return (s.to_string(), false);
    }

    let mut result = String::with_capacity(s.len() + 8);
    result.push_str(s);

    let mut in_string = false;
    let mut escaped = false;
    let mut stack: Vec<char> = Vec::new();

    for r in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if r == '\\' && in_string {
            escaped = true;
            continue;
        }
        if r == '"' {
            in_string = !in_string;
            continue;
        }
        if in_string {
            continue;
        }
        match r {
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                stack.pop();
            }
            _ => {}
        }
    }

    if in_string {
        result.push('"');
    }

    for close_char in stack.iter().rev() {
        result.push(*close_char);
    }

    (result, true)
}

/// Go's `CompletePartialJSON`: attempts to complete a partial JSON
/// object by closing any unclosed strings, arrays, and objects.
pub fn complete_partial_json(s: &str) -> (String, bool) {
    try_fix_partial_json(s)
}

/// Go's `ExtractField`: creates an argument extractor function that
/// parses JSON and extracts a field. The field function receives the
/// parsed args and returns the display string. It supports partial JSON
/// parsing for streaming tool calls and keeps the last parsed value
/// while a later argument fragment is temporarily unparseable.
///
/// Deviation: the returned closure owns its "last value" cache behind a
/// mutex (Go's closure mutates a captured variable), so it is `Fn`
/// rather than `FnMut`.
pub fn extract_field<T, F>(field: F) -> impl Fn(&str) -> String + Send + Sync
where
    T: DeserializeOwned,
    F: Fn(T) -> String + Send + Sync + 'static,
{
    let last = std::sync::Mutex::new(String::new());

    move |args: &str| -> String {
        let parsed: T = match parse_args(args) {
            Ok(value) => value,
            Err(_) => return last.lock().unwrap().clone(),
        };

        let value = field(parsed);
        if !value.is_empty() {
            *last.lock().unwrap() = value.clone();
        }
        value
    }
}

/// Go's `StableExtractor`: wraps an argument extractor so transient empty
/// returns keep showing the last non-empty value. This is useful for
/// streaming tool-call arguments where an intermediate JSON fragment may
/// be impossible to parse.
pub fn stable_extractor<F>(extract: F) -> impl Fn(&str) -> String + Send + Sync
where
    F: Fn(&str) -> String + Send + Sync + 'static,
{
    let last = std::sync::Mutex::new(String::new());

    move |args: &str| -> String {
        let value = extract(args);
        if !value.is_empty() {
            *last.lock().unwrap() = value;
        }
        last.lock().unwrap().clone()
    }
}

/// Go's `LongRunningThreshold`: the duration after which a running tool
/// call displays a warning hint that it may be blocked on external
/// input.
pub const LONG_RUNNING_THRESHOLD: Duration = Duration::from_secs(60);

/// Go's `Icon`.
pub fn icon(msg: &Message, in_progress: &mut Spinner) -> String {
    let st = styles::current();
    match msg.tool_status {
        ToolStatus::Running | ToolStatus::Pending => {
            if msg.hide_tool_progress {
                st.tool_message_style.clone().margin_left(2).render("●")
            } else {
                // Animated spinner for both executing and streaming tool
                // calls. With centralized animation ticks, all spinners
                // share a single tick so there's no performance penalty
                // for multiple animated spinners.
                st.no_style.clone().margin_left(2).render(&in_progress.view())
            }
        }
        ToolStatus::Completed => st.tool_completed_icon.clone().render("✓"),
        ToolStatus::Error => st.tool_error_icon.clone().render("✗"),
        ToolStatus::Confirmation => st.tool_pending_icon.clone().render("?"),
    }
}

/// Go's `WithRunningTime`: appends elapsed execution time beneath the
/// tool content.
pub fn with_running_time(content: &str, msg: &Message, width: isize) -> String {
    if content.is_empty() {
        return content.to_string();
    }
    let started = match msg.started_at {
        Some(t) => t,
        None => return content.to_string(),
    };

    let elapsed;
    let label;
    match msg.tool_status {
        ToolStatus::Running => {
            // A future start (clock skew) yields Go's negative duration,
            // clamped to zero below.
            elapsed = SystemTime::now().duration_since(started).unwrap_or_default();
            label = "Running for ";
        }
        ToolStatus::Completed | ToolStatus::Error => {
            let finished = match msg.finished_at {
                Some(t) => t,
                None => return content.to_string(),
            };
            elapsed = finished.duration_since(started).unwrap_or_default();
            label = if msg.tool_status == ToolStatus::Error {
                "Failed after "
            } else {
                "Completed in "
            };
        }
        ToolStatus::Pending | ToolStatus::Confirmation => return content.to_string(),
    }

    let indent = (2isize).min((width - 1).max(0)) as usize;
    let text = format!("{label}{}", format_duration(elapsed.max(Duration::ZERO)));
    let footer = styles::current()
        .tool_message_style
        .clone()
        .margin_left(indent)
        .render(&wrap_lines(&text, (width - indent as isize).max(1)).join("\n"));
    format!("{}\n{}", content.trim_end_matches('\n'), footer)
}

/// Go's `LongRunningWarning`: returns a warning string if the tool call
/// has been running longer than [`LONG_RUNNING_THRESHOLD`], or empty
/// string otherwise.
pub fn long_running_warning(msg: &Message) -> String {
    let started = match msg.started_at {
        Some(t) => t,
        None => return String::new(),
    };
    if msg.tool_status != ToolStatus::Running {
        return String::new();
    }
    if SystemTime::now().duration_since(started).unwrap_or_default() < LONG_RUNNING_THRESHOLD {
        return String::new();
    }
    "⚠ Tool call running for over 60s. The tool may be waiting for external input. Press Esc to cancel."
        .to_string()
}

/// Go's `formatDuration`: formats a duration as a human-readable string
/// like "5s", "1m30s", "2m15s".
pub(crate) fn format_duration(d: Duration) -> String {
    // Go's Truncate(time.Second) floors toward zero; as_secs does the
    // same for the non-negative durations callers pass.
    let secs = d.as_secs();
    if secs < 60 {
        return format!("{secs}s");
    }
    let m = secs / 60;
    let s = secs % 60;
    if s == 0 {
        return format!("{m}m");
    }
    format!("{m}m{s:02}s")
}

/// Go's `FormatToolResult`.
pub fn format_tool_result(content: &str, width: isize) -> String {
    // Go unmarshals into map[string]any and re-marshals with 2-space
    // indent; anything that is not a JSON object (arrays, scalars,
    // invalid) falls back to the raw content. Deviation: Go's float64
    // round-trip can re-render exotic numbers differently than
    // serde_json's number preservation.
    let formatted_content = match serde_json::from_str::<Value>(content) {
        Ok(mut value) if value.is_object() => {
            // Go's encoding/json sorts map keys; serde_json with
            // preserve_order keeps insertion order, so sort recursively.
            sort_json_keys(&mut value);
            // Go's encoder escapes HTML characters by default;
            // serde_json does not, so escape them to match.
            match serde_json::to_string_pretty(&value) {
                Ok(serialized) => serialized
                    .replace('<', "\\u003c")
                    .replace('>', "\\u003e")
                    .replace('&', "\\u0026"),
                Err(_) => content.to_string(),
            }
        }
        _ => content.to_string(),
    };

    let available_width = (width
        - styles::current().tool_call_result.get_horizontal_frame_size() as isize)
        .max(10); // Minimum readable width

    let mut lines = wrap_lines(&formatted_content, available_width);

    if lines.len() > 10 {
        lines.truncate(10);
        lines.extend(wrap_lines("…", available_width));
    }

    lines.join("\n")
}

/// Recursively sorts object keys so `serde_json` output matches Go's
/// sorted-map marshalling.
pub(crate) fn sort_json_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            *map = entries.into_iter().collect();
            for (_, v) in map.iter_mut() {
                sort_json_keys(v);
            }
        }
        Value::Array(items) => {
            for v in items.iter_mut() {
                sort_json_keys(v);
            }
        }
        _ => {}
    }
}

/// Go's `RenderTool`.
pub fn render_tool(
    msg: &Message,
    in_progress: &mut Spinner,
    args: &str,
    result: &str,
    width: isize,
    hide_tool_results: bool,
) -> String {
    let st = styles::current();
    let is_error = msg.tool_status == ToolStatus::Error;
    let name_style = if is_error {
        st.tool_name_error.clone()
    } else {
        st.tool_name.clone()
    };
    let result_style = if is_error {
        st.tool_error_message_style.clone()
    } else {
        st.tool_message_style.clone()
    };

    let icon_str = icon(msg, in_progress);
    let name = name_style.render(&msg.tool_definition.display_name());

    let warning = long_running_warning(msg);

    // Go duplicates the args/result/warning tail in both branches; the
    // friendly header only replaces the initial content, so the shared
    // tail is factored out here.
    let mut content = match render_friendly_header(msg, in_progress) {
        Some(header) => header,
        None => format!("{icon_str}{name}"),
    };

    if !args.is_empty() {
        let first_line_width = width - lipgloss::width(&content) as isize - 1; // -1 for space before args
        let subsequent_line_width = width - st.tool_completed_icon.get_margin_left() as isize;
        let wrapped_args = wrap_text_with_indent(args, first_line_width, subsequent_line_width);
        content.push(' ');
        content.push_str(&wrapped_args);
    }
    if !result.is_empty() && !hide_tool_results {
        if content.contains('\n') || result.contains('\n') {
            content.push('\n');
            content.push_str(
                &result_style
                    .clone()
                    .margin_left(st.tool_completed_icon.get_margin_left())
                    .render(result),
            );
        } else {
            let remaining_width = (width - lipgloss::width(&content) as isize - 1).max(1);
            let mut rendered_result = result_style.clone().render(result);
            if lipgloss::width(&rendered_result) > remaining_width as usize {
                // Truncate result to fit, leaving space for ellipsis
                rendered_result = result_style.clone().render(&truncate_text(result, remaining_width));
            }
            content.push(' ');
            content.push_str(&rendered_result);
        }
    }
    if !warning.is_empty() {
        content.push('\n');
        content.push_str(
            &st
                .warning_style
                .clone()
                .margin_left(st.tool_completed_icon.get_margin_left())
                .render(&warning),
        );
    }

    // Go stores the width as-is and lipgloss ignores non-positive widths
    // at render time; Rust's builder takes usize, so skip non-positive.
    let frame_style = st.tool_message_style.clone();
    let frame_style = if width > 0 {
        frame_style.width(width as usize)
    } else {
        frame_style
    };
    crate::styles::render_composite(&frame_style, &content)
}

/// Go's `RenderFriendlyHeader`: renders a friendly description header if
/// present in the tool call arguments. Returns the rendered header string
/// when a friendly description was found, `None` otherwise. Custom
/// renderers can use this to show the friendly description before their
/// custom content.
///
/// Deviation: Go's `(string, bool)` return becomes `Option<String>`.
pub fn render_friendly_header(msg: &Message, s: &mut Spinner) -> Option<String> {
    let friendly_desc =
        ruagent_tools::description::extract_description(&msg.tool_call.function.arguments);
    if friendly_desc.is_empty() {
        return None;
    }

    let st = styles::current();
    let icon_str = icon(msg, s);
    let mut content = format!(
        "{icon_str} {}",
        st.tool_description.clone().render(&friendly_desc)
    );
    content.push(' ');
    content.push_str(&st.tool_name_dim.clone().render(&format!(
        "({})",
        msg.tool_definition.display_name()
    )));
    Some(content)
}