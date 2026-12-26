//! Port of `pkg/tui/components/tool/handoff`: renders the sender and
//! target agent badges connected by an arrow; falls back to the plain
//! tool header when the arguments cannot be parsed, the tool errored,
//! the target is empty or compact-work mode is on.

use std::sync::{Arc, Mutex};

use serde::Deserialize;

use crate::animation::Runtime;
use crate::components::spinner::Spinner;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::styles;
use crate::types::{Message, ToolStatus};

/// Go's `handoff/types.Args` — a wire-compatible mirror: the
/// `ruagent-tools` handoff module carries only the tool-name constant.
#[derive(Deserialize)]
struct HandoffArgs {
    agent: String,
}

/// Go's `handoff.New`.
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

/// Go's `handoff.render`.
///
/// Deviation: Go's `sessionState != nil` guard is dropped — the Rust
/// `Arc` receiver is never nil (Deviation 24 precedent).
fn render(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
) -> String {
    let parsed = toolcommon::parse_args::<HandoffArgs>(&msg.tool_call.function.arguments);
    let target_ok = match &parsed {
        Ok(params) => !params.agent.is_empty(),
        Err(_) => false,
    };
    if msg.tool_status == ToolStatus::Error || !target_ok || msg.compact_work_tool {
        let result = if msg.tool_status == ToolStatus::Error {
            toolcommon::format_tool_result(&msg.content, width)
        } else {
            String::new()
        };
        return toolcommon::render_tool(
            msg,
            s,
            "",
            &result,
            width,
            session_state.hide_tool_results(),
        );
    }

    let params = parsed.expect("checked above");
    format!(
        "{} \u{2500}\u{25ba} {}",
        styles::agent_badge_style_for(&msg.sender)
            .margin_left(2)
            .render(&msg.sender),
        styles::agent_badge_style_for(&params.agent).render(&params.agent)
    )
}
