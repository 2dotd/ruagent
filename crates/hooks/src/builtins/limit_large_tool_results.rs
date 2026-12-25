//! Port of `builtins/limit_large_tool_results.go` and `_other.go`: oversized
//! tool output is spilled to a per-session temp file and replaced with a
//! bounded excerpt plus a notice.

use std::io::Write as _;
use std::path::PathBuf;

use ruagent_core::context::Context;
use serde_json::{Map, Value};

use super::BuiltinResult;
use crate::types::{EventType, HookSpecificOutput, Input, Output};

pub const LIMIT_LARGE_TOOL_RESULTS: &str = "limit_large_tool_results";

pub(crate) const MAX_TOOL_CALL_RESULT_BYTES: usize = 50 * 1024;
pub(crate) const LARGE_TOOL_CALL_RESULT_TAIL_LINES: usize = 2000;
const LARGE_TOOL_CALL_RESULT_TAIL_BYTES: usize = 50 * 1024;

const FILESYSTEM_TOOL_CATEGORY: &str = "filesystem";
const READ_FILE_TOOL_NAME: &str = "read_file";

/// Categories whose results can be large; others are left untouched.
pub(crate) fn large_result_category(category: &str) -> bool {
    matches!(category, FILESYSTEM_TOOL_CATEGORY | "shell" | "background_jobs" | "mcp" | "a2a")
}

fn limit_exceeded(payload: &str) -> bool {
    payload.len() > MAX_TOOL_CALL_RESULT_BYTES || line_count(payload) > LARGE_TOOL_CALL_RESULT_TAIL_LINES
}

pub(crate) fn line_count(payload: &str) -> usize {
    if payload.is_empty() {
        return 0;
    }
    payload.matches('\n').count() + usize::from(!payload.ends_with('\n'))
}

fn is_rune_start(b: u8) -> bool {
    (b & 0xC0) != 0x80
}

fn trim_to_rune_start(data: &[u8]) -> &[u8] {
    let skip = data.iter().take_while(|b| !is_rune_start(**b)).count();
    &data[skip..]
}

/// Go `trimToRuneEnd`: drops a trailing incomplete UTF-8 sequence.
fn trim_to_rune_end(data: &[u8]) -> &[u8] {
    let end = data.len();
    for i in (0..end).rev().take_while(|i| i + 4 > end) {
        if !is_rune_start(data[i]) {
            continue;
        }
        let need = match data[i] {
            b if b < 0x80 => 1,
            b if b >= 0xF0 => 4,
            b if b >= 0xE0 => 3,
            b if b >= 0xC0 => 2,
            _ => 1,
        };
        if end - i < need {
            return &data[..i];
        }
        break;
    }
    data
}

fn last_lines(data: &[u8], limit: usize) -> &[u8] {
    if limit == 0 || data.is_empty() {
        return data;
    }
    let mut lines = 0;
    for i in (0..data.len()).rev() {
        if data[i] != b'\n' {
            continue;
        }
        lines += 1;
        if lines > limit {
            return &data[i + 1..];
        }
    }
    data
}

fn first_lines(data: &[u8], limit: usize) -> &[u8] {
    if limit == 0 || data.is_empty() {
        return data;
    }
    let mut lines = 0;
    for (i, b) in data.iter().enumerate() {
        if *b != b'\n' {
            continue;
        }
        lines += 1;
        if lines >= limit {
            return &data[..=i];
        }
    }
    data
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn tail_large_tool_result(payload: &str) -> String {
    let mut tail = last_lines(payload.as_bytes(), LARGE_TOOL_CALL_RESULT_TAIL_LINES);
    if tail.len() > LARGE_TOOL_CALL_RESULT_TAIL_BYTES {
        tail = trim_to_rune_start(&tail[tail.len() - LARGE_TOOL_CALL_RESULT_TAIL_BYTES..]);
    }
    lossy(tail)
}

fn head_large_tool_result(payload: &str) -> String {
    let mut head = first_lines(payload.as_bytes(), LARGE_TOOL_CALL_RESULT_TAIL_LINES);
    if head.len() > LARGE_TOOL_CALL_RESULT_TAIL_BYTES {
        head = trim_to_rune_end(&head[..LARGE_TOOL_CALL_RESULT_TAIL_BYTES]);
    }
    lossy(head)
}

/// Go `chat.TruncateUTF8Bytes`.
pub(crate) fn truncate_utf8_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn bounded_excerpt(prefix: &str, payload: &str, head: bool) -> String {
    let prefix = truncate_utf8_bytes(prefix, MAX_TOOL_CALL_RESULT_BYTES / 2);
    let budget = MAX_TOOL_CALL_RESULT_BYTES - prefix.len();
    if head {
        return format!("{prefix}{}", truncate_utf8_bytes(payload, budget));
    }
    let payload = if payload.len() > budget {
        lossy(trim_to_rune_start(&payload.as_bytes()[payload.len() - budget..]))
    } else {
        payload.to_string()
    };
    format!("{prefix}{payload}")
}

/// Go `BoundToolResult`: the filesystem-free backstop for eligible results.
pub fn bound_tool_result(category: &str, name: &str, payload: &str, notice: &str) -> String {
    if !large_result_category(category) || payload.len() <= MAX_TOOL_CALL_RESULT_BYTES {
        return payload.to_string();
    }
    let mut prefix = format!(
        "Tool call result was too large ({} bytes; limit {MAX_TOOL_CALL_RESULT_BYTES} bytes). {notice}\n\n",
        payload.len()
    );
    if category == FILESYSTEM_TOOL_CATEGORY && name == READ_FILE_TOOL_NAME {
        prefix.push_str("Showing the beginning of the result:\n\n");
        return bounded_excerpt(&prefix, payload, true);
    }
    tail_tool_result_notice(category, payload, prefix)
}

fn tail_tool_result_notice(category: &str, payload: &str, mut prefix: String) -> String {
    if category == "background_jobs" {
        // Keep status/exit code ahead of the log tail.
        if let Some((header, _)) = payload.split_once("--- Output ---\n") {
            for line in header.split('\n') {
                prefix.push_str(truncate_utf8_bytes(line, 512));
                prefix.push('\n');
                if prefix.len() > MAX_TOOL_CALL_RESULT_BYTES / 4 {
                    break;
                }
            }
        }
    }
    prefix.push_str(&format!(
        "Showing the last {LARGE_TOOL_CALL_RESULT_TAIL_LINES} lines (up to {MAX_TOOL_CALL_RESULT_BYTES} bytes, including this notice):\n\n"
    ));
    bounded_excerpt(&prefix, &tail_large_tool_result(payload), false)
}

fn large_tool_result_notice(payload: &str) -> String {
    if payload.len() > MAX_TOOL_CALL_RESULT_BYTES {
        return format!(
            "Tool call result was too large ({} bytes; limit {MAX_TOOL_CALL_RESULT_BYTES} bytes).",
            payload.len()
        );
    }
    format!(
        "Tool call result was too large ({} lines; limit {LARGE_TOOL_CALL_RESULT_TAIL_LINES} lines).",
        line_count(payload)
    )
}

pub(crate) fn limit_large_tool_results(_: &Context, input: &Input, _: &[String]) -> BuiltinResult {
    if input.hook_event_name == EventType::TOOL_RESPONSE_TRANSFORM {
        return Ok(limit_large_tool_response(input));
    }
    if input.hook_event_name == EventType::SESSION_END {
        let dir = large_tool_result_dir(&input.session_id);
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %e, "Failed to clean up large tool result temp directory");
            }
        }
    }
    Ok(None)
}

fn limit_large_tool_response(input: &Input) -> Option<Output> {
    if !large_result_category(&input.tool_category) {
        return None;
    }
    let Some(Value::String(payload)) = &input.tool_response else {
        return None;
    };
    if !limit_exceeded(payload) {
        return None;
    }
    let path = write_large_tool_result(&input.session_id, payload)
        .map_err(|e| tracing::warn!(error = %e, "Failed to write large tool call result to temp file"))
        .ok();
    let updated = match path {
        None => {
            let b = bound_tool_result(
                &input.tool_category,
                &input.tool_name,
                payload,
                "The full result could not be saved; narrow the tool query to retrieve the part you need.",
            );
            if b == *payload {
                // A line-count-only overflow still needs an excerpt.
                tail_tool_result_notice(&input.tool_category, payload, "The full result could not be saved.\n\n".into())
            } else {
                b
            }
        }
        Some(path) if input.tool_category == FILESYSTEM_TOOL_CATEGORY && input.tool_name == READ_FILE_TOOL_NAME => {
            read_file_head_notice(&input.tool_input, payload, &path)
        }
        Some(path) => tail_tool_result_notice(
            &input.tool_category,
            payload,
            format!(
                "{} The full result is available in a file: {path}\n\n",
                large_tool_result_notice(payload)
            ),
        ),
    };
    Some(Output {
        hook_specific_output: Some(HookSpecificOutput {
            hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
            updated_tool_response: Some(updated),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// Go `readFileHeadNotice`: head excerpt plus read_file continuation advice.
pub(crate) fn read_file_head_notice(tool_input: &Map<String, Value>, payload: &str, path: &str) -> String {
    let mut head = head_large_tool_result(payload);
    loop {
        let notice = read_file_head_notice_for_excerpt(tool_input, payload, path, &head);
        if notice.len() <= MAX_TOOL_CALL_RESULT_BYTES {
            return notice;
        }
        if head.is_empty() {
            return bounded_excerpt(&notice, "", true);
        }
        let cut = head.len().saturating_sub(notice.len() - MAX_TOOL_CALL_RESULT_BYTES);
        head = lossy(trim_to_rune_end(&head.as_bytes()[..cut]));
    }
}

fn read_file_head_notice_for_excerpt(tool_input: &Map<String, Value>, payload: &str, path: &str, head: &str) -> String {
    let notice = large_tool_result_notice(payload);
    if !head.contains('\n') {
        return format!(
            "{notice} The full result is available in a file: {path}\n\nShowing the first {} bytes. The first line of this result alone exceeds the excerpt limit, so read_file's line-based \"line\"/\"limit\" arguments cannot advance within it, and reading the file above with read_file would be truncated the same way. To read beyond this excerpt, use a tool or command that can read byte ranges (for example a shell command) on that file:\n\n{head}",
            head.len()
        );
    }
    format!(
        "{notice} The full result is available in a file: {path}\n\nShowing the first {} lines (up to {} bytes). To continue reading, call read_file again with the same path plus \"line\": {} (1-based start line) and a \"limit\" (maximum number of lines):\n\n{head}",
        line_count(head),
        head.len(),
        next_read_file_line(tool_input, head),
    )
}

/// Go `nextReadFileLine`: the call's start line plus complete lines shown.
pub(crate) fn next_read_file_line(tool_input: &Map<String, Value>, head: &str) -> i64 {
    let start = tool_input
        .get("line")
        .and_then(Value::as_f64)
        .filter(|v| *v >= 1.0)
        .map(|v| v as i64)
        .unwrap_or(1);
    start + head.matches('\n').count() as i64
}

/// Go `url.PathEscape`.
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~!$&'()*+,;=:@".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn large_tool_result_dir(session_id: &str) -> PathBuf {
    let id = if session_id.is_empty() { "unknown" } else { session_id };
    std::env::temp_dir()
        .join("docker-agent-tool-results")
        .join(path_escape(id))
}

fn write_large_tool_result(session_id: &str, payload: &str) -> std::io::Result<String> {
    let dir = large_tool_result_dir(session_id);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let mut file = tempfile::Builder::new()
        .prefix("tool-result-")
        .suffix(".txt")
        .tempfile_in(&dir)?;
    file.write_all(payload.as_bytes())?;
    let (_, path) = file.keep().map_err(|e| e.error)?;
    Ok(path.to_string_lossy().into_owned())
}
