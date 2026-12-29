//! Port of `pkg/tui/components/tool/editfile` (`editfile.go`): the
//! edit_file tool view — header plus a unified or split diff, and a
//! `+N / -M` summary when collapsed.

pub mod render;
pub mod wordiff;

use std::sync::{Arc, Mutex};

use ruagent_support::path::shorten_home;

use crate::animation::Runtime;
use crate::components::spinner::Spinner;
use crate::components::toolcommon::{self, CollapsedRenderer, Renderer};
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::styles;
use crate::types::{Message, ToolStatus};

use self::render::{count_diff_lines, parse_edit_file_args, render_edit_file};

pub use crate::messages::ToggleDiffViewMsg;

/// Go `editfile.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: Renderer = Arc::new(render_view);
    let collapsed: CollapsedRenderer = Arc::new(render_collapsed);
    Box::new(toolcommon::new_base_with_collapsed(
        ar,
        msg,
        session_state,
        render,
        collapsed,
    ))
}

fn error_line(msg: &Message, s: &mut Spinner, width: isize) -> String {
    let st = styles::current();
    let line = format!(
        "{}{} {}",
        toolcommon::icon(msg, s),
        st.tool_name_error
            .render(&msg.tool_definition.display_name()),
        st.tool_error_message_style.render(&msg.content),
    );
    st.base_style
        .clone()
        .max_width(width.max(0) as usize)
        .render(&line)
}

fn diff_width(width: isize) -> usize {
    let frame = styles::current()
        .tool_call_result
        .get_horizontal_frame_size() as isize;
    (width - frame).max(0) as usize
}

/// Go `render`: friendly header or name + path, then the diff unless tool
/// results are hidden; errors render on one line (plus the diff).
fn render_view(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
    _height: isize,
) -> String {
    let st = styles::current();
    if msg.tool_status == ToolStatus::Error {
        if msg.content.is_empty() {
            return String::new();
        }
        let mut line = error_line(msg, s, width);
        if !session_state.hide_tool_results() {
            let diff = render_edit_file(msg, diff_width(width), session_state.split_diff_view());
            if !diff.is_empty() {
                line.push('\n');
                line.push_str(&st.tool_call_result.render(&diff));
            }
        }
        return line;
    }

    let Some(args) = parse_edit_file_args(&msg.tool_call.function.arguments) else {
        return toolcommon::render_tool(msg, s, "", "", width, session_state.hide_tool_results());
    };
    let mut content = toolcommon::render_friendly_header(msg, s).unwrap_or_else(|| {
        format!(
            "{}{} {}",
            toolcommon::icon(msg, s),
            st.tool_name.render(&msg.tool_definition.display_name()),
            st.tool_message_style.render(&shorten_home(&args.path)),
        )
    });
    if session_state.hide_tool_results() {
        return content;
    }
    if !msg.tool_call.function.arguments.is_empty() {
        let diff = render_edit_file(msg, diff_width(width), session_state.split_diff_view());
        if !diff.is_empty() {
            content.push('\n');
            content.push_str(&st.tool_call_result.render(&diff));
        }
    }
    content
}

/// Go `renderCollapsed`: path plus `+added / -removed`.
fn render_collapsed(
    msg: &Message,
    s: &mut Spinner,
    _session_state: &dyn SessionStateReader,
    width: isize,
    _height: isize,
) -> String {
    let st = styles::current();
    if msg.tool_status == ToolStatus::Error {
        if msg.content.is_empty() {
            return String::new();
        }
        return error_line(msg, s, width);
    }
    let Some(args) = parse_edit_file_args(&msg.tool_call.function.arguments) else {
        return toolcommon::render_tool(msg, s, "", "", width, false);
    };
    let (added, removed) = count_diff_lines(msg);
    let summary = if added > 0 || removed > 0 {
        format!(
            " {} / {}",
            st.diff_add_style.render(&format!("+{added}")),
            st.diff_remove_style.render(&format!("-{removed}")),
        )
    } else {
        String::new()
    };
    let line = format!(
        "{}{} {}{summary}",
        toolcommon::icon(msg, s),
        st.tool_name.render(&msg.tool_definition.display_name()),
        st.tool_message_style.render(&shorten_home(&args.path)),
    );
    st.base_style
        .clone()
        .max_width(width.max(0) as usize)
        .render(&line)
}
