//! Port of `pkg/tools/status.go` and the `Statable` interface from `capabilities.go`.

use crate::lifecycle::{Error, State, StateInfo};

/// Go `Statable`: toolsets exposing a lifecycle state (MCP, LSP).
pub trait Statable: Send + Sync {
    fn state(&self) -> StateInfo;
}

/// Go `ToolsetStatus`: flat snapshot for status surfaces.
#[derive(Debug, Clone, Default)]
pub struct ToolsetStatus {
    pub name: String,
    /// Empty for built-in toolsets.
    pub kind: String,
    pub description: String,
    pub state: State,
    pub last_error: Option<Error>,
    pub restart_count: i32,
    pub restartable: bool,
}
