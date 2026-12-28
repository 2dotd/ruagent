//! Port of `docker-agent/pkg/tui/messages/mcp.go`.

use std::any::Any;
use std::collections::HashMap;

use ruagent_runtime::runtime::resume::ElicitationAction;
use serde_json::{Map, Value};

/// Executes an MCP prompt with arguments (`MCPPromptMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MCPPromptMsg {
    pub prompt_name: String,
    pub arguments: HashMap<String, String>,
}

/// Shows input dialog for MCP prompt (`ShowMCPPromptInputMsg`).
pub struct ShowMCPPromptInputMsg {
    pub prompt_name: String,
    pub prompt_info: Option<Box<dyn Any + Send>>,
}

/// Contains response to an elicitation request (`ElicitationResponseMsg`).
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationResponseMsg {
    pub action: ElicitationAction,
    pub content: Map<String, Value>,
    pub elicitation_id: String,
}
