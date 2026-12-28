//! Port of `docker-agent/pkg/tui/messages/toggle.go`.

/// Toggles YOLO mode (`ToggleYoloMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToggleYoloMsg;

/// Toggles whether the runtime loop is paused at iteration boundaries (`TogglePauseMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TogglePauseMsg;

/// Toggles hiding of tool results (`ToggleHideToolResultsMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToggleHideToolResultsMsg;

/// Toggles sidebar visibility (`ToggleSidebarMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToggleSidebarMsg;

/// Sent after any session toggle changes (`SessionToggleChangedMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionToggleChangedMsg;

/// Shows the cost/usage dialog (`ShowCostDialogMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShowCostDialogMsg;

/// Shows the context-window breakdown dialog (`ShowContextDialogMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShowContextDialogMsg;

/// Shows the permissions dialog (`ShowPermissionsDialogMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShowPermissionsDialogMsg;

/// Shows the tools dialog (`ShowToolsDialogMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShowToolsDialogMsg;

/// Shows the skills dialog (`ShowSkillsDialogMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShowSkillsDialogMsg;

/// Asks the runtime to restart the named toolset (`RestartToolsetMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartToolsetMsg {
    pub name: String,
}
