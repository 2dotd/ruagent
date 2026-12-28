//! Port of `docker-agent/pkg/tui/messages/edit.go`.

use super::Attachment;

/// Requests entering edit mode for a user message (`EditUserMessageMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditUserMessageMsg {
    pub msg_index: usize,
    pub session_position: usize,
    pub original_content: String,
}

/// Requests branching from a session position with new content (`BranchFromEditMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchFromEditMsg {
    pub parent_session_id: String,
    pub branch_at_position: usize,
    pub content: String,
    pub attachments: Vec<Attachment>,
}

/// Signals that the statusbar cache should be invalidated (`InvalidateStatusBarMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InvalidateStatusBarMsg;

/// Requests re-running the agent turn after an error (`RetryMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RetryMsg;

/// Identifies a focusable panel in the TUI (`FocusPanel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusPanel {
    #[default]
    Editor,
    Messages,
    SidebarTitle,
}

/// Requests the parent to change panel focus (`RequestFocusMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RequestFocusMsg {
    pub target: FocusPanel,
    pub click_x: i32,
    pub click_y: i32,
}
