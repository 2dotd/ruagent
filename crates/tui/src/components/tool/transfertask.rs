//! Port of `pkg/tui/components/tool/transfertask`: renders the parent →
//! child delegation card — an agent-badge header, a status-aware icon
//! (spinner while running, ✓/✗ at rest) and the wrapped task text.

use std::sync::{Arc, Mutex};

use serde::Deserialize;

use crate::animation::Runtime;
use crate::components::spinner::Spinner;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::styles;
use crate::types::{Message, ToolStatus};

/// Go's `transfertask/types.Args` — a wire-compatible mirror: the
/// `ruagent-tools` transfertask module carries only the tool-name
/// constant (Deviation 41 precedent).
#[derive(Deserialize, Default)]
struct TransferTaskArgs {
    #[serde(default)]
    agent: String,
    #[serde(default)]
    task: String,
    /// Wire-compatible mirror field the renderer never consumes (Go's
    /// `render` ignores it too).
    #[allow(dead_code)]
    #[serde(default)]
    expected_output: String,
}

/// Go's `transfertask.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = Arc::new(|msg, s, session_state, width, _height| {
        render(msg, s, session_state, width)
    });
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `transfertask.render`.
///
/// Deviation: Go's `sessionState != nil` guards are dropped — the Rust
/// `Arc` receiver is never nil (Deviation 24 precedent).
fn render(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
) -> String {
    let parsed = toolcommon::parse_args::<TransferTaskArgs>(&msg.tool_call.function.arguments);
    let (args_ok, params) = match parsed {
        Ok(params) => (true, params),
        Err(_) => (false, TransferTaskArgs::default()),
    };
    if msg.compact_work_tool {
        let result = if msg.tool_status == ToolStatus::Error {
            toolcommon::format_tool_result(&msg.content, width)
        } else {
            String::new()
        };
        return toolcommon::render_tool(
            msg,
            s,
            &params.task,
            &result,
            width,
            session_state.hide_tool_results(),
        );
    }
    if !args_ok || (params.agent.is_empty() && params.task.is_empty()) {
        return toolcommon::render_tool(
            msg,
            s,
            "",
            "",
            width,
            session_state.hide_tool_results(),
        );
    }

    let header = format!(
        "{} calls {}",
        styles::agent_badge_style_for(&msg.sender)
            .margin_left(2)
            .render(&msg.sender),
        styles::agent_badge_style_for(&params.agent).render(&params.agent),
    );

    // Status-aware icon: spinner while the delegation runs, ✓ on
    // success, ✗ on error. Single glyph (no elapsed suffix) keeps the
    // wrap math below stable.
    let icon = status_icon(msg, s);
    let icon_with_space = format!("{icon} ");
    let icon_width = crate::lipgloss::width(&icon_with_space) as isize;

    // Calculate available width for task text (accounting for icon
    // width); Go's `max(width-iconWidth, 10)`.
    let available_width = std::cmp::max(width - icon_width, 10);

    let lines = toolcommon::wrap_lines(&params.task, available_width);

    // Build the task content with proper indentation for wrapped
    // lines: the first line carries the icon, continuation lines are
    // indented to align with the first line's text.
    let mut task_content = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i == 0 {
            task_content.push_str(&icon_with_space);
            task_content.push_str(&styles::current().tool_message_style.render(line));
        } else {
            task_content.push('\n');
            task_content.push_str(&" ".repeat(icon_width.max(0) as usize));
            task_content.push_str(&styles::current().tool_message_style.render(line));
        }
    }

    format!("{header}\n\n{task_content}")
}

/// Go's `transfertask.statusIcon`: picks the leading glyph for the
/// delegation card from the tool status. The transfertask Base spinner
/// is ModeSpinnerOnly, so `s.view()` is a single 1-cell glyph whose
/// width matches ✓/✗, keeping the task-text wrap math stable.
fn status_icon(msg: &Message, s: &mut Spinner) -> String {
    match msg.tool_status {
        ToolStatus::Running | ToolStatus::Pending | ToolStatus::Confirmation => {
            if msg.hide_tool_progress {
                styles::current()
                    .tool_message_style
                    .clone()
                    .margin_left(2)
                    .render("●")
            } else {
                styles::current()
                    .no_style
                    .clone()
                    .margin_left(2)
                    .render(&s.view())
            }
        }
        ToolStatus::Completed => styles::current().tool_completed_icon.render("✓"),
        ToolStatus::Error => styles::current().tool_error_icon.render("✗"),
    }
}
