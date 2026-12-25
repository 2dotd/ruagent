//! Go `pkg/tui/service/staticsessionstate.go`.

use ruagent_runtime::runtime::event::AgentDetails;

use crate::types::Message;

use super::sessionstate::{PauseState, SessionStateReader};

/// Go `service.StaticSessionState`: a [`SessionStateReader`] with fixed,
/// conservative values for embedders that render message and tool views
/// outside the full TUI application: unified (non-split) diff view,
/// collapsed thinking, tool results shown, no yolo mode. Embed or use it
/// directly instead of hand-rolling a stub, so views keep working with
/// sensible defaults when the reader interface grows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticSessionState {
    /// `AgentName` is returned by [`StaticSessionState::current_agent_name`].
    pub agent_name: String,
    /// `Title` is returned by [`StaticSessionState::session_title`].
    pub title: String,
}

impl SessionStateReader for StaticSessionState {
    fn split_diff_view(&self) -> bool {
        false
    }
    fn expand_thinking(&self) -> bool {
        false
    }
    fn yolo_mode(&self) -> bool {
        false
    }
    fn hide_tool_results(&self) -> bool {
        false
    }
    fn current_agent_name(&self) -> String {
        self.agent_name.clone()
    }
    fn previous_message(&self) -> Option<Message> {
        None
    }
    fn session_title(&self) -> String {
        self.title.clone()
    }
    fn available_agents(&self) -> Vec<AgentDetails> {
        Vec::new()
    }
    fn current_agent(&self) -> AgentDetails {
        AgentDetails::default()
    }
    fn pause_state(&self) -> PauseState {
        PauseState::None
    }
}
