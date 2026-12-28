//! Seam onto `pkg/hooks` for the runtime (Go `toolexec.HookDispatcher` and
//! the `execute*Hooks` helpers in `pkg/runtime/hooks.go`).
//!
//! `crates/hooks` is being written in parallel; until it is wired, the
//! runtime depends only on this small trait. The adapter over
//! `ruagent_hooks::Executor` implements [`HookDispatcher`]. Event names and
//! field names match Go `hooks.EventType` / `hooks.Input`.

use async_trait::async_trait;
use ruagent_core::Context;
use serde_json::{Map, Value};

use crate::agent::Agent;

pub const EVENT_PRE_TOOL_USE: &str = "pre_tool_use";
pub const EVENT_POST_TOOL_USE: &str = "post_tool_use";
pub const EVENT_TOOL_GUARD: &str = "tool_guard";
pub const EVENT_PERMISSION_REQUEST: &str = "permission_request";
pub const EVENT_SESSION_START: &str = "session_start";
pub const EVENT_USER_PROMPT_SUBMIT: &str = "user_prompt_submit";
pub const EVENT_USER_FOLLOWUP_SUBMIT: &str = "user_followup_submit";
pub const EVENT_TURN_START: &str = "turn_start";
pub const EVENT_TURN_END: &str = "turn_end";
pub const EVENT_BEFORE_LLM_CALL: &str = "before_llm_call";
pub const EVENT_AFTER_LLM_CALL: &str = "after_llm_call";
pub const EVENT_SESSION_END: &str = "session_end";
pub const EVENT_PRE_COMPACT: &str = "pre_compact";
pub const EVENT_ON_USER_INPUT: &str = "on_user_input";
pub const EVENT_STOP: &str = "stop";
pub const EVENT_ON_ERROR: &str = "on_error";
pub const EVENT_ON_MAX_ITERATIONS: &str = "on_max_iterations";
pub const EVENT_ON_AGENT_SWITCH: &str = "on_agent_switch";
pub const EVENT_ON_SESSION_RESUME: &str = "on_session_resume";
pub const EVENT_ON_TOOL_APPROVAL_DECISION: &str = "on_tool_approval_decision";
pub const EVENT_BEFORE_COMPACTION: &str = "before_compaction";
pub const EVENT_AFTER_COMPACTION: &str = "after_compaction";

/// Go `hooks.Decision` (empty = no opinion).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Decision {
    #[default]
    None,
    Allow,
    Ask,
    Deny,
}

/// The subset of Go `hooks.Input` the runtime fills.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Input {
    pub session_id: String,
    pub agent_name: String,
    pub tool_name: String,
    pub tool_use_id: String,
    pub tool_input: Option<Map<String, Value>>,
    pub tool_response: String,
    pub tool_error: bool,
    pub safety_policy: String,
    pub prompt: String,
    pub stop_response: String,
    pub reason: String,
    pub source: String,
    pub model_id: String,
    pub iteration: i32,
    pub error_message: String,
    pub decision: String,
    pub decision_source: String,
}

/// The subset of Go `hooks.Result` the runtime reads.
#[derive(Debug, Clone, PartialEq)]
pub struct HookResult {
    /// False means a blocking verdict (deny / continue=false / exit 2).
    pub allowed: bool,
    pub permission_allowed: bool,
    pub message: String,
    pub decision: Decision,
    pub decision_reason: String,
    pub modified_input: Option<Map<String, Value>>,
    pub additional_context: String,
    pub summary: String,
    /// Go `Result.ExitCode`: worst exit code (0 success, 2 blocking, -1 exec
    /// failure). Only meaningful with `allowed == false`.
    pub exit_code: i32,
}

impl Default for HookResult {
    fn default() -> Self {
        Self {
            allowed: true,
            permission_allowed: false,
            message: String::new(),
            decision: Decision::None,
            decision_reason: String::new(),
            modified_input: None,
            additional_context: String::new(),
            summary: String::new(),
            exit_code: 0,
        }
    }
}

/// Go `toolexec.HookDispatcher` widened to the lifecycle events. `None`
/// means no hook is configured for the event.
#[async_trait]
pub trait HookDispatcher: Send + Sync {
    async fn dispatch(
        &self,
        ctx: &Context,
        agent: &Agent,
        event: &str,
        input: Input,
    ) -> Option<HookResult>;
}
