//! Port of `docker-agent/pkg/tui/messages/agent.go`.

use std::any::Any;

use ruagent_runtime::runtime::modelcatalog::ModelChoice;

/// Switches to a different agent (`SwitchAgentMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchAgentMsg {
    pub agent_name: String,
}

/// Opens the read-only agent-details dialog (`ShowAgentDetailsMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowAgentDetailsMsg {
    pub agent_name: String,
}

/// Sends a command to the agent (`AgentCommandMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommandMsg {
    pub command: String,
}

/// Opens the model picker dialog (`OpenModelPickerMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpenModelPickerMsg;

/// Requests a refresh of model discovery from the model picker (`RefreshModelPickerMsg`).
pub struct RefreshModelPickerMsg {
    pub query: String,
    pub origin: Option<Box<dyn Any + Send>>,
}

/// Carries the asynchronously refreshed choices (`ModelPickerRefreshedMsg`).
#[derive(Debug, Clone)]
pub struct ModelPickerRefreshedMsg {
    pub models: Vec<ModelChoice>,
    pub query: String,
    pub err: Option<String>,
    pub catalog_refreshed: bool,
}

/// Changes the model for the current agent (`ChangeModelMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeModelMsg {
    pub model_ref: String,
}

/// Sets the reasoning-effort level of the current agent's model (`SetThinkingLevelMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetThinkingLevelMsg {
    pub level: String,
}
