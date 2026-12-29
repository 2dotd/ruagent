//! Port of docker-agent `pkg/runtime/inspection/capabilities.go`.

use serde::{Deserialize, Serialize};

use crate::agent::Agent;

pub const EXECUTION_MODE_NATIVE: &str = "native";
pub const EXECUTION_MODE_HARNESS: &str = "harness";

pub const TOOL_EXECUTION_DOCKER_AGENT: &str = "docker-agent";
pub const TOOL_EXECUTION_HARNESS_REPORTED: &str = "harness-reported";

pub const TOOL_APPROVAL_DOCKER_AGENT_POLICY: &str = "docker-agent-policy";
pub const TOOL_APPROVAL_EXTERNAL: &str = "external";

/// Go `ExecutionCapabilities`: an agent's execution integration, not its
/// enabled settings. Native support does not imply an adapter configured
/// budgets or a policy requires approval.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionCapabilities {
    pub mode: String,
    pub tool_execution: String,
    pub tool_approval: String,
    pub budget_supported: bool,
    pub compaction_supported: bool,
    pub mid_turn_steering_supported: bool,
    pub prompt_hook_context_supported: bool,
}

/// Go `Capabilities`: integration support, not configured policy.
pub fn capabilities(a: Option<&Agent>) -> Option<ExecutionCapabilities> {
    let a = a?;
    if a.has_harness() {
        return Some(ExecutionCapabilities {
            mode: EXECUTION_MODE_HARNESS.into(),
            tool_execution: TOOL_EXECUTION_HARNESS_REPORTED.into(),
            tool_approval: TOOL_APPROVAL_EXTERNAL.into(),
            ..Default::default()
        });
    }
    Some(ExecutionCapabilities {
        mode: EXECUTION_MODE_NATIVE.into(),
        tool_execution: TOOL_EXECUTION_DOCKER_AGENT.into(),
        tool_approval: TOOL_APPROVAL_DOCKER_AGENT_POLICY.into(),
        budget_supported: true,
        compaction_supported: true,
        mid_turn_steering_supported: true,
        prompt_hook_context_supported: true,
    })
}
