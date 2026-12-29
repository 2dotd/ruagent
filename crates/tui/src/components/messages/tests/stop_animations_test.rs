//! Port of `stop_animations_test.go`.

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::animation::Runtime;
use crate::core::layout::Model as LayoutModel;
use crate::types::ToolStatus;

use super::super::{Model, ToolCallResponseEvent};
use super::new_state;

#[test]
fn stop_animations_releases_every_subscription() {
    let ar = Runtime::new();
    let mut m = Model::new_scrollable_view(ar.clone(), 80, 24, new_state(), Vec::new());

    let call = ToolCall {
        id: "call-1".to_string(),
        function: FunctionCall {
            name: "list".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    let _ = m.add_or_update_tool_call(
        "agent",
        call,
        Tool {
            name: "list".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    );
    let _ = m.view();
    assert!(ar.has_active());

    let _ = m.add_tool_result(
        &ToolCallResponseEvent {
            tool_call_id: "call-1".to_string(),
            response: "done".to_string(),
            result: None,
        },
        ToolStatus::Completed,
    );

    let _ = m.add_assistant_message("agent", "");
    let _ = m.view();

    m.stop_animations();
    assert!(
        !ar.has_active(),
        "discarding the list must release every animation subscription"
    );
}
