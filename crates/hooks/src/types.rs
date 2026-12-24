//! Port of `pkg/hooks/types.go`: event names, the stdin [`Input`], the
//! decoded [`Output`] and the aggregated [`HookResult`].

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use ruagent_core::chat::{Message, Usage};
use ruagent_core::tools::{DocumentContent, SkillContent};
use ruagent_platform::modelinfo::ModelCapabilities;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::config::Hook;

macro_rules! string_type {
    ($(#[$m:meta])* $name:ident { $($(#[$cm:meta])* $c:ident = $v:literal,)* }) => {
        $(#[$m])*
        #[derive(Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Cow<'static, str>);

        impl $name {
            $($(#[$cm])* pub const $c: $name = $name(Cow::Borrowed($v));)*

            pub fn new(s: impl Into<String>) -> Self {
                $name(Cow::Owned(s.into()))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
            pub fn is_empty(&self) -> bool {
                self.0.is_empty()
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&*self.0, f)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                $name::new(s)
            }
        }
        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                &*self.0 == other
            }
        }
        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                &*self.0 == *other
            }
        }
    };
}

string_type!(
    /// Go `EventType`: a hook event name.
    EventType {
        SKILL_CONTENT_GUARD = "skill_content_guard",
        PROMPT_FILE_GUARD = "prompt_file_guard",
        PRE_TOOL_USE = "pre_tool_use",
        POST_TOOL_USE = "post_tool_use",
        PERMISSION_REQUEST = "permission_request",
        SESSION_START = "session_start",
        USER_PROMPT_SUBMIT = "user_prompt_submit",
        USER_STEERING_MESSAGES_SUBMIT = "user_steering_messages_submit",
        USER_FOLLOWUP_SUBMIT = "user_followup_submit",
        TURN_START = "turn_start",
        TURN_END = "turn_end",
        BEFORE_LLM_CALL = "before_llm_call",
        AFTER_LLM_CALL = "after_llm_call",
        SESSION_END = "session_end",
        PRE_COMPACT = "pre_compact",
        SUBAGENT_STOP = "subagent_stop",
        ON_USER_INPUT = "on_user_input",
        STOP = "stop",
        NOTIFICATION = "notification",
        ON_ERROR = "on_error",
        ON_MAX_ITERATIONS = "on_max_iterations",
        ON_AGENT_SWITCH = "on_agent_switch",
        ON_SESSION_RESUME = "on_session_resume",
        ON_TOOL_APPROVAL_DECISION = "on_tool_approval_decision",
        BEFORE_COMPACTION = "before_compaction",
        AFTER_COMPACTION = "after_compaction",
        TOOL_RESPONSE_TRANSFORM = "tool_response_transform",
        TOOL_INPUT_TRANSFORM = "tool_input_transform",
        TOOL_GUARD = "tool_guard",
        BEFORE_AGENT_RUN = "before_agent_run",
        AFTER_AGENT_COMPLETE = "after_agent_complete",
        WORKTREE_CREATE = "worktree_create",
        /// Runtime-internal preempt-yolo lane of pre_tool_use. Hooks on it see
        /// `pre_tool_use` as their event name. Not configurable in YAML.
        PRE_TOOL_USE_PRE_YOLO = "pre_tool_use_pre_yolo",
    }
);

string_type!(
    /// Go `Decision`: a permission verdict. Any string decodes; validation
    /// rejects values other than allow/ask/deny.
    Decision {
        ALLOW = "allow",
        DENY = "deny",
        ASK = "ask",
    }
);

/// Go `ErrorPolicy` values for [`Hook::on_error`].
pub const ERROR_POLICY_WARN: &str = "warn";
pub const ERROR_POLICY_IGNORE: &str = "ignore";
pub const ERROR_POLICY_BLOCK: &str = "block";

/// Canonical [`Output::decision`] value signalling a block.
pub const DECISION_BLOCK_VALUE: &str = "block";

/// Go `TransitionActionRoute`.
pub const TRANSITION_ACTION_ROUTE: &str = "route";

fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}
fn is_false(b: &bool) -> bool {
    !*b
}

/// Distinguishes an explicit JSON `null` (`Some(Value::Null)`) from an
/// absent field (`None`), like Go's `json.RawMessage`.
pub(crate) fn present_value<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// Go `PromptFile`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PromptFile {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default)]
    pub content: String,
}

/// Go `ConversationMessage`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConversationMessage {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub content: String,
}

/// Go `Transition`: a control hook's route request.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Transition {
    #[serde(default)]
    pub action: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
}

/// Go `ModelEndpoint`: one of an agent's models plus its HTTP endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelEndpoint {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unload_api: String,
}

/// Go `Input`: the JSON payload passed to hooks on stdin. Field docs live
/// on the Go struct; only Rust-specific notes are repeated here.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Input {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_file: Option<PromptFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<SkillContent>,

    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub hook_event_name: EventType,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model_id: String,
    /// In-process only (`json:"-"`).
    #[serde(skip)]
    pub model_capabilities: Option<ModelCapabilities>,
    /// In-process only (`json:"-"`).
    #[serde(skip)]
    pub compaction: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub iteration: i64,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub invocation_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub step_id: String,
    #[serde(rename = "input", default, skip_serializing_if = "String::is_empty")]
    pub task_input: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub previous_output: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conversation: Vec<ConversationMessage>,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_user_message: String,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_category: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_use_id: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub tool_input: Map<String, Value>,
    /// In-process only (`json:"-"`): errors that may quote the input are withheld.
    #[serde(skip)]
    pub tool_input_hidden: bool,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub safety_policy: String,

    /// Go `any`; `None` is Go nil (omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_response: Option<Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tool_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_result_meta: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_documents: Vec<DocumentContent>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<Message>,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stop_response: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steering_messages: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent_session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notification_level: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notification_message: String,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from_agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub to_agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_switch_kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub from_agent_models: Vec<ModelEndpoint>,

    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub previous_max_iterations: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub new_max_iterations: i64,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approval_decision: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approval_source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub safety_label: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// `Some(0.0)` is a priced free call and stays on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,

    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub input_tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub output_tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub context_limit: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compaction_reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worktree_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worktree_branch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worktree_source_dir: String,
}

impl Input {
    /// Go `Input.ToJSON`.
    pub fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(self)
    }
}

/// Go `InstructionContext`: independently changing trusted context.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InstructionContext {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default)]
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub changed_content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub removed_content: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub removed: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unavailable: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub complete_group: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub set_marker: bool,
}

/// Go `Output`: the decoded output of one hook.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Output {
    #[serde(rename = "continue", default, skip_serializing_if = "Option::is_none")]
    pub r#continue: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stop_reason: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub suppress_output: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub decision: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<HookSpecificOutput>,
}

impl Output {
    pub fn should_continue(&self) -> bool {
        self.r#continue.unwrap_or(true)
    }

    pub fn is_blocked(&self) -> bool {
        self.decision == DECISION_BLOCK_VALUE
    }

    /// Go `NewAdditionalContextOutput`; `None` for empty content.
    pub fn additional_context(event: EventType, content: impl Into<String>) -> Option<Output> {
        let content = content.into();
        if content.is_empty() {
            return None;
        }
        Some(Output {
            hook_specific_output: Some(HookSpecificOutput {
                hook_event_name: event,
                additional_context: content,
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    /// Go `NewInstructionContextOutput`.
    pub fn instruction_context(event: EventType, source: InstructionContext) -> Output {
        Output {
            hook_specific_output: Some(HookSpecificOutput {
                hook_event_name: event,
                instruction_context: vec![source],
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

/// Go `HookSpecificOutput`. Option fields keep Go's nil-vs-empty distinction.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HookSpecificOutput {
    #[serde(default, skip_serializing_if = "EventType::is_empty")]
    pub hook_event_name: EventType,

    #[serde(default, skip_serializing_if = "Decision::is_empty")]
    pub permission_decision: Decision,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub permission_decision_reason: String,

    /// Top-level patch; omitted keys are preserved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_input: Option<Map<String, Value>>,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub additional_context: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instruction_context: Vec<InstructionContext>,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_messages: Option<Vec<Message>>,

    /// `Some("")` clears the output; `None` leaves it alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_tool_response: Option<String>,

    /// `Some(Value::Null)` clears metadata; `None` leaves it alone.
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub updated_tool_result_meta: Option<Value>,

    /// `Some(vec![])` drops every attachment (Go `omitzero`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_tool_documents: Option<Vec<DocumentContent>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<HashMap<String, String>>,
}

/// Go `Result`: the aggregated outcome of dispatching one event. Renamed so
/// it does not shadow `std::result::Result`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HookResult {
    /// Hooks whose output was lost to execution or protocol failures.
    pub failed_hooks: Vec<Hook>,
    pub allowed: bool,
    pub permission_allowed: bool,
    pub message: String,
    /// Complete patched tool input; `None` means no hook supplied a patch.
    pub modified_input: Option<Map<String, Value>>,
    pub additional_context: String,
    pub instruction_context: Vec<InstructionContext>,
    pub system_message: String,
    /// Worst exit code (0 success, 2 blocking, -1 exec failure).
    pub exit_code: i32,
    pub stderr: String,
    pub summary: String,
    pub updated_messages: Option<Vec<Message>>,
    pub updated_tool_response: Option<String>,
    pub updated_tool_result_meta: Option<Value>,
    pub updated_tool_documents: Option<Vec<DocumentContent>>,
    pub metadata: Option<HashMap<String, String>>,
    pub transition: Option<Transition>,
    pub decision: Decision,
    pub decision_reason: String,
}

impl HookResult {
    pub fn allowed() -> Self {
        HookResult {
            allowed: true,
            ..Default::default()
        }
    }
}
