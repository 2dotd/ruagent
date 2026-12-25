//! Go `pkg/tui/service/embeddedsessionstate.go`.

use std::sync::Mutex;

use ruagent_runtime::runtime::event::AgentDetails;

use crate::types::Message;

use super::sessionstate::{PauseState, SessionStateReader};
use super::staticsessionstate::StaticSessionState;

/// Go `service.EmbeddedSessionState`: extends [`StaticSessionState`] with
/// the mutable state the message-list component maintains: the previous
/// message (for grouping consecutive messages from the same sender), the
/// tool-results visibility toggle, and the session-wide tool approval the
/// confirmation dialog flips. Use it to host the message list outside the
/// full TUI application.
pub struct EmbeddedSessionState {
    /// The fixed conservative defaults this state extends (Go embeds
    /// `StaticSessionState`).
    pub static_state: StaticSessionState,
    mutable: Mutex<Mutable>,
}

struct Mutable {
    previous_message: Option<Message>,
    hide_tool_results: bool,
    yolo_mode: bool,
}

impl Default for EmbeddedSessionState {
    fn default() -> Self {
        Self {
            static_state: StaticSessionState::default(),
            mutable: Mutex::new(Mutable {
                previous_message: None,
                hide_tool_results: false,
                yolo_mode: false,
            }),
        }
    }
}

impl EmbeddedSessionState {
    fn lock(&self) -> std::sync::MutexGuard<'_, Mutable> {
        self.mutable
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_previous_message(&self, msg: Option<Message>) {
        self.lock().previous_message = msg;
    }

    pub fn toggle_hide_tool_results(&self) {
        let mut mutable = self.lock();
        mutable.hide_tool_results = !mutable.hide_tool_results;
    }

    pub fn set_yolo_mode(&self, yolo_mode: bool) {
        self.lock().yolo_mode = yolo_mode;
    }
}

impl SessionStateReader for EmbeddedSessionState {
    // Everything except the three overridden methods delegates to the
    // embedded static state (Go's promotion through embedding).
    fn split_diff_view(&self) -> bool {
        self.static_state.split_diff_view()
    }
    fn expand_thinking(&self) -> bool {
        self.static_state.expand_thinking()
    }
    fn hide_tool_results(&self) -> bool {
        self.lock().hide_tool_results
    }
    fn current_agent_name(&self) -> String {
        self.static_state.current_agent_name()
    }
    fn previous_message(&self) -> Option<Message> {
        self.lock().previous_message.clone()
    }
    fn session_title(&self) -> String {
        self.static_state.session_title()
    }
    fn available_agents(&self) -> Vec<AgentDetails> {
        self.static_state.available_agents()
    }
    fn current_agent(&self) -> AgentDetails {
        self.static_state.current_agent()
    }
    fn pause_state(&self) -> PauseState {
        self.static_state.pause_state()
    }
    fn yolo_mode(&self) -> bool {
        self.lock().yolo_mode
    }
}
