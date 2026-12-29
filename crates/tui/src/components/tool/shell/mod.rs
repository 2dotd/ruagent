//! Port of `pkg/tui/components/tool/shell` (`shell.go`): the shell tool
//! view. A recognized script command (heredoc or `-c`/`-e`/`--eval`
//! inline) renders as a syntax-highlighted preview box with the result
//! underneath; everything else falls back to the generic tool header.
//! `preview.rs` ports `preview.go`.

use std::sync::{Arc, Mutex};

use ruagent_tools::builtin::shell::RunShellArgs;

use crate::animation::Runtime;
use crate::components::spinner::Spinner;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::styles;
use crate::types::{Message, ToolStatus};

pub(crate) mod preview;

pub(crate) use preview::command_preview;
// Test-only re-exports (Go's tests live in the same package).
#[cfg(test)]
pub(crate) use preview::{highlight_source, script_range};

/// Go's `maxVisibleShellOutputLines`.
const MAX_VISIBLE_SHELL_OUTPUT_LINES: usize = 20;

/// Go's `shell.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let extract_cmd = toolcommon::extract_field::<RunShellArgs, _>(|a: RunShellArgs| a.cmd);
    let render: toolcommon::Renderer = Arc::new(move |msg, s, session_state, width, height| {
        render_shell(msg, s, session_state, width, height, &extract_cmd)
    });
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `shell.renderShell`.
pub(crate) fn render_shell(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
    _height: isize,
    extract_cmd: &dyn Fn(&str) -> String,
) -> String {
    let arg = if msg.tool_call.function.arguments.is_empty() {
        String::new()
    } else {
        extract_cmd(&msg.tool_call.function.arguments)
    };

    let result = if !msg.content.is_empty() {
        format_shell_output(&msg.content, width)
    } else {
        String::new()
    };

    let (preview, ok) = command_preview(&arg, width);
    if ok {
        let header = toolcommon::render_tool(msg, s, "", "", width, session_state.hide_tool_results());
        if session_state.hide_tool_results() {
            return header;
        }
        let mut content = format!("{header}\n{preview}");
        if !result.is_empty() {
            let st = styles::current();
            let result_style = if msg.tool_status == ToolStatus::Error {
                st.tool_error_message_style.clone()
            } else {
                st.tool_message_style.clone()
            };
            content.push('\n');
            content.push_str(
                &result_style
                    .margin_left(st.tool_completed_icon.get_margin_left())
                    .render(&result),
            );
        }
        return content;
    }

    toolcommon::render_tool(
        msg,
        s,
        &arg,
        &result,
        width,
        session_state.hide_tool_results(),
    )
}

/// Go's `shell.formatShellOutput`: normalizes line endings, wraps to the
/// result box width and keeps only the last 20 lines (prefixed with an
/// ellipsis) for longer output.
pub(crate) fn format_shell_output(output: &str, width: isize) -> String {
    let output = output.replace("\r\n", "\n").replace('\r', "\n");
    let output = output.trim_end_matches('\n');
    if output.is_empty() {
        return String::new();
    }

    let available_width = std::cmp::max(
        width - styles::current().tool_call_result.get_horizontal_frame_size() as isize,
        10,
    );
    let mut lines = toolcommon::wrap_lines(output, available_width);
    if lines.len() > MAX_VISIBLE_SHELL_OUTPUT_LINES {
        let mut kept = vec!["…".to_string()];
        kept.extend(
            lines[lines.len() - MAX_VISIBLE_SHELL_OUTPUT_LINES..]
                .iter()
                .cloned(),
        );
        lines = kept;
    }
    lines.join("\n")
}
