//! Port of `embedded_state_test.go`.

use std::sync::Arc;

use crate::animation::Runtime;
use crate::core::layout::Model as LayoutModel;
use crate::messages::ToggleHideToolResultsMsg;
use crate::service::{EmbeddedSessionState, SessionStateReader};
use crate::tea;
use crate::types::MessageType;

use super::super::Model;

#[test]
fn embedded_session_state() {
    let mut state = EmbeddedSessionState::default();
    state.static_state.agent_name = "Gordon".to_string();
    let state = Arc::new(state);
    let mut m = Model::new_scrollable_view(Runtime::new(), 80, 24, state.clone(), Vec::new());

    // previous message tracked for grouping
    let cmd = m.add_user_message("hello");
    assert!(!cmd.is_none());
    let prev = state.previous_message().expect("previous_message set");
    assert_eq!(prev.kind, MessageType::User);

    // tool results toggle round-trips
    assert!(!state.hide_tool_results());
    m.update(tea::msg(ToggleHideToolResultsMsg));
    assert!(state.hide_tool_results());
    m.update(tea::msg(ToggleHideToolResultsMsg));
    assert!(!state.hide_tool_results());

    // renders
    assert!(m.view().contains("hello"));
}
