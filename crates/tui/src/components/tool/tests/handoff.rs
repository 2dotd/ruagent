//! Port of `handoff/handoff_test.go`.

use std::sync::{Arc, Mutex};

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_tools::builtin::handoff::TOOL_NAME_HANDOFF;

use crate::ansi;
use crate::animation::Runtime;
use crate::components::tool::handoff;
use crate::service::{SessionStateReader, StaticSessionState};
use crate::types::{tool_call_message, Message, ToolStatus};

/// `TestHandoffFallsBackToToolHeaderWhenArgumentsCannotParse`.
#[test]
fn test_handoff_falls_back_to_tool_header_when_arguments_cannot_parse() {
    let msg: Arc<Mutex<Message>> = Arc::new(Mutex::new(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".into(),
            function: FunctionCall {
                name: TOOL_NAME_HANDOFF.into(),
                arguments: r#"{"agent":"#.into(),
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_HANDOFF.into(),
            ..Default::default()
        },
        ToolStatus::Pending,
    )));

    let mut view = handoff::new(
        Runtime::new(),
        msg,
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    view.set_size(80, 0);

    assert!(
        ansi::strip(&view.view()).contains(TOOL_NAME_HANDOFF),
        "the unparseable-arguments view falls back to the tool header"
    );
}
