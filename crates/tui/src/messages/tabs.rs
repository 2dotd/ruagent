//! Port of `docker-agent/pkg/tui/messages/tabs.go`.

use std::sync::Arc;

use crate::tea::Msg;

/// Identifies a page lifetime without depending on the page package (`RouteScope`).
#[derive(Debug, Default)]
pub struct RouteScope(#[allow(dead_code)] u8);

/// Wraps a message with a session ID for routing (`RoutedMsg`).
pub struct RoutedMsg {
    pub session_id: String,
    pub inner: Msg,
    pub valid: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub scope: Option<Arc<RouteScope>>,
}

/// Sent when a new session should be created (`SpawnSessionMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSessionMsg {
    pub working_dir: String,
}

/// Requests switching to a different session tab (`SwitchTabMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchTabMsg {
    pub session_id: String,
}

/// Requests closing a session tab (`CloseTabMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseTabMsg {
    pub session_id: String,
}

/// Requests moving a tab from one position to another (`ReorderTabMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReorderTabMsg {
    pub from_idx: usize,
    pub to_idx: usize,
}

/// Display information for a session tab (`TabInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TabInfo {
    pub session_id: String,
    pub title: String,
    pub is_active: bool,
    pub is_running: bool,
    pub needs_attention: bool,
}

/// Sent when the tab list has changed (`TabsUpdatedMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TabsUpdatedMsg {
    pub tabs: Vec<TabInfo>,
    pub active_idx: usize,
}

/// Emitted by the content view when working state changes (`WorkingStateChangedMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkingStateChangedMsg {
    pub working: bool,
    pub queue_length: usize,
}

/// Sent when the terminal bell should be rung (`BellMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BellMsg;
