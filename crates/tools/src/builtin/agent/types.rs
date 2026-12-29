//! Port of the argument and wire types in `pkg/tools/builtin/agent`
//! (`agent.go`, `wait.go`).

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

/// Go `RunBackgroundAgentArgs`: specifies the parameters for dispatching a
/// sub-agent task asynchronously.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunBackgroundAgentArgs {
    /// Go `Worktree` (`json:"worktree,omitempty"`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree: bool,
    /// Go `Agent`.
    #[serde(default)]
    pub agent: String,
    /// Go `Task`.
    #[serde(default)]
    pub task: String,
    /// Go `ExpectedOutput` (`json:"expected_output,omitempty"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expected_output: String,
}

/// Go `MustSchemaFor[RunBackgroundAgentArgs]()`; key order matches the Go
/// ground-truth dump (property order = struct declaration order).
pub fn run_background_agent_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "worktree": {
                "description": "Run in a new isolated git worktree branched from the calling session current HEAD. Uncommitted changes are not copied. The worktree and branch are retained for the caller to inspect and merge.",
                "type": "boolean"
            },
            "agent": {
                "description": "The name of the sub-agent to run in the background.",
                "type": "string"
            },
            "task": {
                "description": "A clear and concise description of the task the agent should achieve.",
                "type": "string"
            },
            "expected_output": {
                "description": "The expected output from the agent (optional).",
                "type": "string"
            }
        },
        "required": ["agent", "task"],
        "type": "object"
    })
}

/// Go `ViewBackgroundAgentArgs`: specifies the task ID to inspect.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ViewBackgroundAgentArgs {
    /// Go `TaskID`.
    #[serde(default)]
    pub task_id: String,
}

/// Go `MustSchemaFor[ViewBackgroundAgentArgs]()`.
pub fn view_background_agent_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "task_id": {
                "description": "The ID of the background agent task to view.",
                "type": "string"
            }
        },
        "required": ["task_id"],
        "type": "object"
    })
}

/// Go `StopBackgroundAgentArgs`: specifies the task ID to cancel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StopBackgroundAgentArgs {
    /// Go `TaskID`.
    #[serde(default)]
    pub task_id: String,
}

/// Go `MustSchemaFor[StopBackgroundAgentArgs]()`.
pub fn stop_background_agent_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "task_id": {
                "description": "The ID of the background agent task to stop.",
                "type": "string"
            }
        },
        "required": ["task_id"],
        "type": "object"
    })
}

/// Go `WaitBackgroundAgentsArgs`: specifies the tasks to join and the
/// shared wait budget.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WaitBackgroundAgentsArgs {
    /// Go `TaskIDs` (`json:"task_ids"`, always present; Go's nil marshals as
    /// null, the empty vec as `[]` — both decode back to empty); JSON null
    /// decodes as an empty list (Go leaves nil).
    #[serde(default, deserialize_with = "null_or_vec")]
    pub task_ids: Vec<String>,
    /// Go `Timeout` (`json:"timeout,omitempty"`): seconds; 0 selects the
    /// default.
    #[serde(default, skip_serializing_if = "i64_is_zero")]
    pub timeout: i64,
}

fn i64_is_zero(v: &i64) -> bool {
    *v == 0
}

/// Go's `json.Unmarshal("null", &[]string)` is a no-op: the field stays
/// nil, which reads as an empty list.
fn null_or_vec<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(d)?.unwrap_or_default())
}

/// Go `MustSchemaFor[WaitBackgroundAgentsArgs]()`.
pub fn wait_background_agents_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "task_ids": {
                "description": "IDs returned by run_background_agent. Provide 1 to 100 distinct task IDs.",
                "items": {
                    "type": "string"
                },
                "type": ["null", "array"]
            },
            "timeout": {
                "description": "Maximum seconds to wait for the whole group (default 300; 0 uses the default; maximum 3600). Unfinished tasks keep running after a timeout.",
                "type": "integer"
            }
        },
        "required": ["task_ids"],
        "type": "object"
    })
}

/// Go `waitResult`. Field order and `omitempty` semantics matter: the
/// wait tests assert exact JSON shapes.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitResult {
    /// Go `AllDone`.
    #[serde(default)]
    pub all_done: bool,
    /// Go `TimedOut` (`omitempty`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
    /// Go `Error` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// Go `Tasks`.
    #[serde(default)]
    pub tasks: Vec<WaitTaskResult>,
}

/// Go `waitTaskResult`.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitTaskResult {
    /// Go `TaskID`.
    #[serde(default)]
    pub task_id: String,
    /// Go `Status`.
    #[serde(default)]
    pub status: String,
    /// Go `Done`.
    #[serde(default)]
    pub done: bool,
    /// Go `Output` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// Go `Error` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// Go `Truncated` (`omitempty`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Go `Worktree` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worktree: String,
    /// Go `Branch` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    /// Go `BaseCommit` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_commit: String,
    /// Go `Warnings` (`omitempty`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}
