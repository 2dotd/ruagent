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
pub const EVENT_BEFORE_AGENT_RUN: &str = "before_agent_run";
pub const EVENT_AFTER_AGENT_COMPLETE: &str = "after_agent_complete";
pub const EVENT_PROMPT_FILE_GUARD: &str = "prompt_file_guard";
pub const EVENT_SKILL_CONTENT_GUARD: &str = "skill_content_guard";
pub const EVENT_SUBAGENT_STOP: &str = "subagent_stop";
pub const EVENT_ON_SESSION_RESUME: &str = "on_session_resume";
pub const EVENT_ON_TOOL_APPROVAL_DECISION: &str = "on_tool_approval_decision";
pub const EVENT_BEFORE_COMPACTION: &str = "before_compaction";
pub const EVENT_NOTIFICATION: &str = "notification";
pub const EVENT_AFTER_COMPACTION: &str = "after_compaction";
pub const EVENT_TOOL_INPUT_TRANSFORM: &str = "tool_input_transform";
pub const EVENT_TOOL_RESPONSE_TRANSFORM: &str = "tool_response_transform";
/// Go `hooks.EventPreToolUsePreYolo`: runtime-internal lane of pre_tool_use;
/// hooks on it see `pre_tool_use` as their event name. Not configurable.
pub const EVENT_PRE_TOOL_USE_PRE_YOLO: &str = "pre_tool_use_pre_yolo";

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
    /// Go `hooks.Input.SafetyLabel` (on_tool_approval_decision contract).
    pub safety_label: String,
    /// Go `hooks.Input.ToolCategory` (tool_transform / guard lanes).
    pub tool_category: String,
    /// Go `hooks.Input.ToolResultMeta` (post_tool_use / tool_response_transform).
    pub tool_result_meta: Option<Value>,
    /// Go `hooks.Input.ToolDocuments` (post_tool_use / tool_response_transform).
    pub tool_documents: Vec<ruagent_core::tools::DocumentContent>,
    /// Go `hooks.Input.ToolInputHidden`: events carry no hook text when the
    /// call's input is hidden (nested todo transforms).
    pub tool_input_hidden: bool,
    /// Go `hooks.Input.NotificationLevel` / `NotificationMessage`
    /// (`notification` events; `on_error` fills these from `error_message`).
    pub notification_level: String,
    pub notification_message: String,
    /// Go `hooks.Input` routing fields (before_agent_run /
    /// after_agent_complete).
    pub invocation_id: String,
    pub step_id: String,
    pub task_input: String,
    pub previous_output: String,
    pub output: String,
    pub conversation: Vec<ruagent_hooks::ConversationMessage>,
    /// Go `Messages`: the outgoing conversation (before_llm_call only).
    pub messages: Vec<ruagent_core::chat::Message>,
    /// Go `Skill` (skill_content_guard).
    pub skill: Option<ruagent_core::tools::SkillContent>,
    /// Go `ParentSessionID` (subagent_stop).
    pub parent_session_id: String,
    /// Go `PromptFile` (prompt_file_guard).
    pub prompt_file: Option<ruagent_hooks::PromptFile>,
    /// Go `FromAgent` / `ToAgent` / `AgentSwitchKind` (on_agent_switch).
    pub from_agent: String,
    pub to_agent: String,
    pub agent_switch_kind: String,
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
    /// Go `Result.UpdatedToolResponse`: `Some("")` clears the output.
    pub updated_tool_response: Option<String>,
    /// Go `Result.UpdatedToolResultMeta`: `Some(Value::Null)` clears metadata.
    pub updated_tool_result_meta: Option<Value>,
    /// Go `Result.UpdatedToolDocuments`: inline document attachments.
    pub updated_tool_documents: Option<Vec<ruagent_core::tools::DocumentContent>>,
    /// Go `Result.Metadata`: key/value annotations merged onto the tool's own
    /// metadata for the confirmation event.
    pub metadata: Option<std::collections::BTreeMap<String, String>>,
    /// Go `Result.ExitCode`: worst exit code (0 success, 2 blocking, -1 exec
    /// failure). Only meaningful with `allowed == false`.
    pub exit_code: i32,
    /// Go `Result.Transition`: a control hook's route request.
    pub transition: Option<ruagent_hooks::Transition>,
    /// Go `Result.InstructionContext`: the instruction sources hooks
    /// reported (prompt files, dynamic context).
    pub instruction_context: Vec<ruagent_hooks::InstructionContext>,
    /// Go `Result.UpdatedMessages`: a before_llm_call rewrite of the
    /// outgoing messages (e.g. the redact_secrets builtin).
    pub updated_messages: Option<Vec<ruagent_core::chat::Message>>,
    /// Commands of the builtin hooks that failed (Go `Result.FailedHooks`,
    /// builtin entries only).
    pub failed_builtins: Vec<String>,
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
            updated_tool_response: None,
            updated_tool_result_meta: None,
            updated_tool_documents: None,
            metadata: None,
            exit_code: 0,
            transition: None,
            instruction_context: Vec::new(),
            updated_messages: None,
            failed_builtins: Vec::new(),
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

    /// Go `hooks.Executor.Has` for `agent`'s executor: whether any hook is
    /// configured for `event`. Dispatchers that cannot tell report `false`.
    fn has(&self, _agent: &Agent, _event: &str) -> bool {
        false
    }
}
