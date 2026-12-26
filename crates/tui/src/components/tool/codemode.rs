//! Port of `pkg/tui/components/tool/codemode`: renders the JavaScript
//! script without its orchestration output.

use std::sync::{Arc, Mutex};

use serde::Deserialize;

use crate::animation::Runtime;
use crate::components::markdown::FastRenderer;
use crate::components::spinner::Spinner;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

/// Go's `scriptArgs`.
#[derive(Deserialize)]
struct ScriptArgs {
    script: String,
}

/// Go's `codemode.New`.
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

/// Go's `codemode.render`. Go unmarshals the raw arguments (no partial
/// repair) — a malformed script stays hidden behind the header.
fn render(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
) -> String {
    let header =
        toolcommon::render_tool(msg, s, "", "", width, session_state.hide_tool_results());
    let args: ScriptArgs = match serde_json::from_str(&msg.tool_call.function.arguments) {
        Ok(args) => args,
        Err(_) => return header,
    };
    if args.script.is_empty() {
        return header;
    }
    let script =
        FastRenderer::new(width.max(1) as usize).render_code_block(&args.script, "javascript");
    format!("{header}\n{}", script.trim_end_matches('\n'))
}
