//! Port of `pkg/tui/components/tool/defaulttool` (`defaulttool.go` +
//! `render.go`): the generic fallback view — tool name, formatted
//! arguments and the formatted result.

use std::sync::{Arc, Mutex};

use serde::de::{MapAccess, Visitor};
use serde_json::Value;

use ruagent_core::tools::ToolCall;

use crate::animation::Runtime;
use crate::components::spinner::Spinner;
use crate::components::toolcommon::{self, Renderer};
use crate::core::layout::Model;
use crate::lipgloss;
use crate::service::SessionStateReader;
use crate::styles;
use crate::types::{Message, ToolStatus};

/// Go's `defaulttool.New`: creates a new default tool component. It
/// provides a standard visualization with tool name, arguments, and
/// results.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    // Go captures `lastArgs` by pointer in the render closure; the Rust
    // closure is shared, so the cache lives behind a Mutex.
    let last_args = Mutex::new(String::new());
    let render: Renderer = Arc::new(move |msg, s, session_state, width, _height| {
        default_render(msg, s, session_state, width, &last_args)
    });
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `defaulttool.render`.
fn default_render(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
    last_args: &Mutex<String>,
) -> String {
    let mut args_content = String::new();
    if !msg.tool_call.function.arguments.is_empty() {
        args_content = render_tool_args(
            &msg.tool_call,
            width - 4 - msg.tool_definition.display_name().len() as isize,
            width - 3,
        );
        if !args_content.is_empty() {
            *last_args.lock().expect("last args lock") = args_content.clone();
        } else if msg.tool_status == ToolStatus::Pending {
            args_content = last_args.lock().expect("last args lock").clone();
        }
    }

    if args_content.is_empty() {
        return toolcommon::render_tool(
            msg,
            s,
            "",
            "",
            width,
            session_state.hide_tool_results(),
        );
    }

    let mut result_content = String::new();
    if (msg.tool_status == ToolStatus::Completed || msg.tool_status == ToolStatus::Error)
        && !msg.content.is_empty()
    {
        result_content = toolcommon::format_tool_result(&msg.content, width);
    }

    toolcommon::render_tool(
        msg,
        s,
        &args_content,
        &result_content,
        width,
        session_state.hide_tool_results(),
    )
}

/// Go's `defaulttool.kv`: one ordered argument key/value pair.
#[derive(Debug, PartialEq)]
pub(super) struct Kv {
    pub(super) key: String,
    pub(super) value: Value,
}

/// Go's `renderToolArgs`. Deviation: Go's lipgloss stores `Width` as an
/// `int` and ignores non-positive widths at render; the Rust builder
/// takes `usize`, so the width is clamped at zero after Go's `<= 0`
/// guards would have made it a no-op.
pub(super) fn render_tool_args(tool_call: &ToolCall, short_width: isize, width: isize) -> String {
    let args = match decode_arguments(&tool_call.function.arguments) {
        Ok(args) => args,
        Err(_) => return String::new(),
    };

    // Filter out the friendly description parameter
    let filtered_args: Vec<Kv> = args
        .into_iter()
        .filter(|arg| arg.key != ruagent_tools::description::DESCRIPTION_PARAM)
        .collect();

    if filtered_args.is_empty() {
        return String::new();
    }

    let mut short = String::new();
    let mut md = String::new();
    for (i, arg) in filtered_args.iter().enumerate() {
        if i > 0 {
            short.push(' ');
            md.push('\n');
        }

        let content = format_value(&arg.value);

        short.push_str(&format!("{}={}", arg.key, content));
        md.push_str(&format!("{}:\n{}", arg.key, content));
        if !content.ends_with('\n') {
            md.push('\n');
        }
    }

    if lipgloss::width(&short) as isize <= short_width && !short.contains('\n') {
        return short;
    }

    format!(
        "\n{}",
        styles::current()
            .tool_call_args
            .clone()
            .width(width.max(0) as usize)
            .render(md.strip_suffix('\n').unwrap_or(&md))
    )
}

/// Go's `formatValue`: formats a value for display. Single-element
/// arrays are kept on one line, while larger arrays are indented.
/// Deviation: Go's `json.Marshal` escapes HTML characters; serde_json
/// does not, so the same escape pass `format_tool_result` uses is
/// applied. Go's float rendering of whole `42.0` values is `42`;
/// serde_json renders `42.0` (uncovered by tests).
pub(super) fn format_value(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }

    // Go's json.Marshal sorts map keys (encoding/json); serde_json with
    // preserve_order keeps insertion order, so sort first (recursive,
    // same helper as format_tool_result).
    let mut sorted = value.clone();
    toolcommon::sort_json_keys(&mut sorted);

    // Special handling for arrays: single-element arrays stay on one line
    if let Some(arr) = sorted.as_array() {
        if arr.len() == 1 {
            return escape_json(&serde_json::to_string(arr).unwrap_or_default());
        }
    }

    let pretty = serde_json::to_string_pretty(&sorted).unwrap_or_default();
    escape_json(&pretty)
}

/// Go's `json.Marshal` HTML escaping (`<`, `>`, `&`). The characters
/// cannot appear in JSON structural positions, so a global replace is
/// equivalent to the encoder's per-string escaping.
fn escape_json(serialized: &str) -> String {
    serialized
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// Go's `decodeArguments`: decodes the JSON-encoded arguments string
/// into an ordered slice of key-value pairs, repairing partial JSON
/// first when the strict decode fails.
pub(super) fn decode_arguments(arguments: &str) -> Result<Vec<Kv>, serde_json::Error> {
    match decode_arguments_strict(arguments) {
        Ok(args) => Ok(args),
        Err(err) => {
            if let (fixed, true) = toolcommon::complete_partial_json(arguments) {
                if let Ok(args) = decode_arguments_strict(&fixed) {
                    return Ok(args);
                }
            }
            Err(err)
        }
    }
}

/// Go's `decodeArgumentsStrict`: a streaming decode that requires a
/// top-level `{` and reads the pairs in document order (duplicate keys
/// are kept, like Go's slice accumulation). Deviation: Go's decoder
/// also stops at the closing `}` and ignores trailing content; the
/// serde deserializer here likewise does not check for trailing bytes.
pub(super) fn decode_arguments_strict(arguments: &str) -> Result<Vec<Kv>, serde_json::Error> {
    let mut de = serde_json::Deserializer::from_str(arguments);
    let KvList(args) = serde::Deserialize::deserialize(&mut de)?;
    Ok(args)
}

/// Marker type whose [`serde::Deserialize`] impl collects the ordered
/// key/value pairs of a top-level JSON object; see
/// [`decode_arguments_strict`].
struct KvList(Vec<Kv>);

impl<'de> serde::Deserialize<'de> for KvList {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_map(KvListVisitor).map(KvList)
    }
}

/// Visitor behind [`decode_arguments_strict`]: collects the object's
/// key/value pairs without deduplicating keys.
struct KvListVisitor;

impl<'de> Visitor<'de> for KvListVisitor {
    type Value = Vec<Kv>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut args = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Value>()? {
            args.push(Kv { key, value });
        }
        Ok(args)
    }
}
