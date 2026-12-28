//! Shared fixtures for the tool confirmation dialog tests.

use std::sync::Mutex;

use ruagent_core::tools::{Tool, ToolCall};
use ruagent_runtime::runtime::event::AgentDetails;

use crate::service::{EmbeddedSessionState, PauseState, SessionStateReader};
use crate::types::Message;

use super::tool_confirmation::{ConfirmationSessionState, ToolCallConfirmationEvent};

pub(crate) fn new_confirmation_event(metadata: &[(&str, &str)]) -> ToolCallConfirmationEvent {
    ToolCallConfirmationEvent {
        tool_call: ToolCall::function("x", "shell", "{}"),
        tool_definition: Tool {
            name: "shell".to_string(),
            ..Default::default()
        },
        metadata: metadata
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
    }
}

/// `trackedSessionState` from the Go tests: records every yolo-mode flip.
pub(crate) struct TrackedSessionState {
    pub(crate) inner: EmbeddedSessionState,
    changes: Mutex<Vec<bool>>,
}

impl TrackedSessionState {
    pub(crate) fn new() -> Self {
        Self {
            inner: EmbeddedSessionState::default(),
            changes: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn changes(&self) -> Vec<bool> {
        self.changes.lock().unwrap().clone()
    }
}

impl SessionStateReader for TrackedSessionState {
    fn split_diff_view(&self) -> bool {
        self.inner.split_diff_view()
    }

    fn expand_thinking(&self) -> bool {
        self.inner.expand_thinking()
    }

    fn yolo_mode(&self) -> bool {
        self.inner.yolo_mode()
    }

    fn hide_tool_results(&self) -> bool {
        self.inner.hide_tool_results()
    }

    fn current_agent_name(&self) -> String {
        self.inner.current_agent_name()
    }

    fn previous_message(&self) -> Option<Message> {
        self.inner.previous_message()
    }

    fn session_title(&self) -> String {
        self.inner.session_title()
    }

    fn available_agents(&self) -> Vec<AgentDetails> {
        self.inner.available_agents()
    }

    fn current_agent(&self) -> AgentDetails {
        self.inner.current_agent()
    }

    fn pause_state(&self) -> PauseState {
        self.inner.pause_state()
    }
}

impl ConfirmationSessionState for TrackedSessionState {
    fn set_yolo_mode(&self, enabled: bool) {
        self.changes.lock().unwrap().push(enabled);
        self.inner.set_yolo_mode(enabled);
    }
}
