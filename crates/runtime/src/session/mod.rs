//! Port of docker-agent `pkg/session/session.go` (core model + prompt assembly).
//!
//! Deviations:
//! - Go `Session` embeds `sync.RWMutex` and is shared as `*Session`. Here
//!   `Session` is a plain serde value and the runtime shares it as
//!   [`SharedSession`] (`Arc<RwLock<Session>>`); never hold the lock across
//!   an `.await`.
//! - Stream-retry bookkeeping (`RetryOf`, `StreamRetryHistory`) needs chat
//!   fields absent from `ruagent-core`; [`conversation_items`] is therefore
//!   the identity for now.
//! - Go's defensive deep copies (`snapshotItems`, `cloneMessage`,
//!   `cloneChatMessage`, `cloneToolResultMeta`, `cloneToolDefinitions`,
//!   `cloneToolAnnotations`, `cloneSchemaValue`, `cloneInstructionContext`)
//!   are `#[derive(Clone)]` on owned values; the `MarshalJSON` snapshot and
//!   `UnmarshalJSON` legacy-key handling are serde impls.
//! - Toolset instructions (`tools.GetInstructions`) are a `ruagent-tools`
//!   capability and are not yet added to the invariant system messages.

pub mod branch;
pub mod generated_media_manifest;
pub mod instruction_context;
pub mod migrations;
pub mod routing_decision;
pub mod run;
pub mod safety;
pub mod store;
pub mod think_scratchpad;
pub mod title;
pub mod todo_lists;
pub mod working_dir;

pub use branch::{
    branch_session, fork_session, generate_branch_title, generate_fork_title, next_fork_title,
};
pub use generated_media_manifest::{
    ARTIFACT_ROOT_WORKSPACE, GeneratedFile, GeneratedMediaBlobStore, GeneratedMediaManifest,
};
pub use safety::{PermissionsConfig, SafetyPolicy};
pub use title::{
    AUTO_TITLE_REFINEMENT_TURN, MAX_AUTO_TITLE_ATTEMPTS, TitleOrder, TitleSource, TitleState,
};
pub use working_dir::{
    ERR_WORKING_DIR_UNAVAILABLE, Lookup, capture_local_working_dir, is_working_dir_unavailable,
    resolve_working_dir,
};

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};

use chrono::{DateTime, SecondsFormat, Utc};
use ruagent_core::chat::{Message as ChatMessage, MessagePartType, MessageRole, Usage};
use ruagent_core::tools::{Tool, ToolCall, ToolSet};
use serde::{Deserialize, Serialize};

use crate::agent::Agent;

pub type SharedSession = Arc<RwLock<Session>>;

pub const TOOL_CONTENT_PLACEHOLDER: &str = "[content truncated]";
pub const TOOL_RESULT_TRUNCATION_MARKER: &str = "\n[...tool result truncated: middle omitted...]\n";
/// Go `chat.SummaryMessagePrefix`.
pub const SUMMARY_MESSAGE_PREFIX: &str = "Session Summary: ";

pub fn summary_message_content(summary: &str) -> String {
    format!("{SUMMARY_MESSAGE_PREFIX}{summary}")
}

pub(crate) fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Go `session.Message`.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Message {
    /// Database row id (Go `json:"-"`).
    #[serde(skip)]
    pub id: i64,
    pub agent_name: String,
    pub message: ChatMessage,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub implicit: bool,
}

/// Accepts the legacy `agentName` key like Go's custom `UnmarshalJSON`.
impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            agent_name: String,
            #[serde(default, rename = "agentName")]
            legacy: String,
            #[serde(default)]
            message: ChatMessage,
            #[serde(default)]
            implicit: bool,
        }
        let r = Raw::deserialize(d)?;
        Ok(Message {
            id: 0,
            agent_name: if r.agent_name.is_empty() {
                r.legacy
            } else {
                r.agent_name
            },
            message: r.message,
            implicit: r.implicit,
        })
    }
}

impl Message {
    pub fn user(content: impl Into<String>) -> Self {
        Self::new_user(content.into(), false)
    }
    pub fn implicit_user(content: impl Into<String>) -> Self {
        Self::new_user(content.into(), true)
    }
    /// Go `UserMessageAt`: explicit creation time and optional multi-content.
    pub fn user_message_at(
        created_at: DateTime<Utc>,
        content: impl Into<String>,
        multi_content: Vec<ruagent_core::chat::MessagePart>,
    ) -> Self {
        new_user_message_at(created_at, content.into(), false, multi_content)
    }
    /// Go `ImplicitUserMessageAt`.
    pub fn implicit_user_message_at(created_at: DateTime<Utc>, content: impl Into<String>) -> Self {
        new_user_message_at(created_at, content.into(), true, Vec::new())
    }
    /// Go `SystemMessageAt`.
    pub fn system_message_at(created_at: DateTime<Utc>, content: impl Into<String>) -> Self {
        Self {
            message: ChatMessage {
                created_at: created_at.to_rfc3339_opts(SecondsFormat::Secs, true),
                ..ChatMessage::system(content)
            },
            ..Default::default()
        }
    }
    /// Go `withPromptID`: a new explicit prompt gets a stable identity while
    /// rows loaded from older transcripts keep theirs.
    pub fn with_prompt_id(mut self) -> Self {
        if !self.implicit
            && self.message.role == MessageRole::User
            && self.message.message_id.is_empty()
            && self.id == 0
        {
            self.message.message_id = uuid::Uuid::new_v4().to_string();
        }
        self
    }
    fn new_user(content: String, implicit: bool) -> Self {
        let message_id = if implicit {
            String::new()
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        Self {
            implicit,
            message: ChatMessage {
                role: MessageRole::User,
                message_id,
                content,
                created_at: now_rfc3339(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            message: ChatMessage {
                created_at: now_rfc3339(),
                ..ChatMessage::system(content)
            },
            ..Default::default()
        }
    }
    /// Go `NewAgentMessage`.
    pub fn agent(agent_name: impl Into<String>, message: ChatMessage) -> Self {
        Self {
            agent_name: agent_name.into(),
            message,
            ..Default::default()
        }
    }
}

/// Go `newUserMessageAt`.
fn new_user_message_at(
    created_at: DateTime<Utc>,
    content: String,
    implicit: bool,
    multi_content: Vec<ruagent_core::chat::MessagePart>,
) -> Message {
    let message_id = if implicit {
        String::new()
    } else {
        uuid::Uuid::new_v4().to_string()
    };
    Message {
        implicit,
        message: ChatMessage {
            role: MessageRole::User,
            message_id,
            content,
            multi_content,
            created_at: created_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Go `session.Error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Error {
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created_at: String,
}

pub const TERMINATION_REASON_BUDGET_EXCEEDED: &str = "budget_exceeded";

/// Go `session.Termination`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Termination {
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub budget: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub limit: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub used: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub max: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub config_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

fn is_zero_i(n: &usize) -> bool {
    *n == 0
}
fn is_zero_f(n: &f64) -> bool {
    *n == 0.0
}

/// Go `session.Evaluation` (evaluation.go:10): records one evaluator
/// request without adding to the chat context.
///
/// Deviation: Go's transient `EvaluationUsageHistory` side-channel
/// (`AddEvaluationUsageRecord` and friends) is not ported — it only feeds
/// server-side surfaces; the persisted item below carries the same record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Evaluation {
    pub id: String,
    pub evaluator: String,
    pub agent_name: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    pub created_at: String,
}

/// Go `session.AuxiliaryUsage` (auxiliary.go): the cost of a paid side
/// request (e.g. `/btw`) without its prompt or answer, mirroring the
/// transient-record pattern of [`Evaluation`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AuxiliaryUsage {
    pub id: String,
    pub purpose: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
}

/// Go `session.Item` (routing variant deferred).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Item {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_session: Option<Box<Session>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<Termination>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<Evaluation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auxiliary_usage: Option<AuxiliaryUsage>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "is_zero_i")]
    pub first_kept_entry: usize,
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub cost: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Not persisted: set by [`Session::add_live_sub_session`].
    #[serde(skip)]
    pub live_attached: bool,
}

impl Item {
    /// Go `NewMessageItem`.
    pub fn message(m: Message) -> Self {
        Self {
            message: Some(m),
            ..Default::default()
        }
    }
    /// Go `NewSubSessionItem`.
    pub fn sub_session(s: Session) -> Self {
        Self {
            sub_session: Some(Box::new(s)),
            ..Default::default()
        }
    }
    /// Go `NewErrorItem`.
    pub fn error(e: Error) -> Self {
        Self {
            error: Some(e),
            ..Default::default()
        }
    }
    /// Go `NewTerminationItem`.
    pub fn termination(t: Termination) -> Self {
        Self {
            termination: Some(t),
            ..Default::default()
        }
    }
    pub fn evaluation(e: Evaluation) -> Self {
        Self {
            evaluation: Some(e),
            ..Default::default()
        }
    }
    pub fn auxiliary_usage(record: AuxiliaryUsage) -> Self {
        Self {
            auxiliary_usage: Some(record),
            ..Default::default()
        }
    }
    pub fn summary(summary: impl Into<String>, first_kept_entry: usize) -> Self {
        Self {
            summary: summary.into(),
            first_kept_entry,
            ..Default::default()
        }
    }
    pub fn is_message(&self) -> bool {
        self.message.is_some()
    }
    /// Go `IsError`.
    pub fn is_error(&self) -> bool {
        self.error.is_some()
    }
    /// Go `IsTermination`.
    pub fn is_termination(&self) -> bool {
        self.termination.is_some()
    }
    /// Go `IsSubSession`.
    pub fn is_sub_session(&self) -> bool {
        self.sub_session.is_some()
    }
}

/// Go `isNonSystemMessage`.
pub(crate) fn is_non_system_message(item: &Item) -> bool {
    item.message
        .as_ref()
        .is_some_and(|m| m.message.role != MessageRole::System)
}

/// Go `OriginAGUI`: sessions created by the AG-UI server.
pub const ORIGIN_AGUI: &str = "ag-ui";

/// Go `acceptedPromptAttributePrefix`.
pub const ACCEPTED_PROMPT_ATTRIBUTE_PREFIX: &str = "runtime.model_admitted_prompt.";

/// Go `promptIdentity`: message IDs win, legacy row IDs are the fallback.
pub fn prompt_identity(m: &Message) -> String {
    if !m.message.message_id.is_empty() {
        return format!("message:{}", m.message.message_id);
    }
    if m.id != 0 {
        return format!("row:{}", m.id);
    }
    String::new()
}

/// Go `ConversationItems` (identity until retry history is ported).
pub fn conversation_items(items: &[Item]) -> &[Item] {
    items
}

fn default_true() -> bool {
    true
}

/// Go `session.Session`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin: String,
    #[serde(default)]
    pub title: String,
    /// Go `titleSource` (unexported there; serialized here with a default so
    /// pre-existing payloads stay compatible).
    #[serde(default, skip_serializing_if = "TitleSource::is_unset")]
    pub title_source: TitleSource,
    /// Go `titleVersion` (unexported in Go, never serialized to Session JSON).
    #[serde(skip)]
    pub title_version: i64,
    /// Go `titleAutoAttempts` (unexported in Go, never serialized to Session JSON).
    #[serde(skip)]
    pub title_auto_attempts: i32,
    /// Go `titleRefined`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub title_refined: bool,
    #[serde(default)]
    pub messages: Vec<Item>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub tools_approved: bool,
    #[serde(default, skip_serializing_if = "SafetyPolicy::is_legacy")]
    pub safety_policy: SafetyPolicy,
    #[serde(default, skip_serializing_if = "SafetyPolicy::is_legacy")]
    pub prior_safety_policy: SafetyPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionsConfig>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_interactive: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tool_approval: bool,
    #[serde(default)]
    pub hide_tool_results: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    /// Go field has no JSON tag, so the key is the Go field name.
    #[serde(rename = "SendUserMessage", default = "default_true")]
    pub send_user_message: bool,
    #[serde(default)]
    pub max_iterations: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub max_consecutive_tool_calls: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub max_old_tool_call_tokens: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub max_tool_result_tokens: i32,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cost: f64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
    /// Go `AgentModelOverrides` (`json:"agent_model_overrides,omitempty"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_model_overrides: BTreeMap<String, String>,
    /// Go `CustomModelsUsed` (`json:"custom_models_used,omitempty"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_models_used: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attached_files: Vec<String>,
    #[serde(skip)]
    pub excluded_tools: Vec<String>,
    /// Go `MessageUsageHistory` (`json:"-"`, session.go:520): per-message
    /// usage for remote mode, where messages are not stored locally.
    #[serde(skip)]
    pub message_usage_history: Vec<MessageUsageRecord>,
    /// Go `EvaluationUsageHistory` (`json:"-"`): evaluator records that
    /// include remote child usage before its session is available locally.
    #[serde(skip)]
    pub evaluation_usage_history: Vec<Evaluation>,
    #[serde(skip)]
    pub agent_name: String,
    /// Go `allowAgentHandoffs` (session.go:491, unexported): skill forks
    /// route handoffs locally without changing their immutable initial pin.
    #[serde(skip)]
    pub allow_agent_handoffs: bool,
    /// Go `handoffAgent` (session.go:492, unexported): the session-local
    /// agent selected by an intentional handoff.
    #[serde(skip)]
    pub handoff_agent: String,
    #[serde(skip)]
    pub parent_id: String,
    #[serde(skip)]
    pub delegation_lineage: Vec<String>,
    /// Go `DisableStructuredOutput` (`json:"-"`, session.go:475-482): when
    /// true, exempts the session from tool-mode structured-output
    /// enforcement — fork-mode skill sub-sessions answer with free-form
    /// text for the calling agent. Not persisted: a restored or branched
    /// session starts with enforcement re-enabled.
    #[serde(skip)]
    pub disable_structured_output: bool,
    /// Go `ExtraToolSets` (`json:"-"`, session.go:459-463): toolsets
    /// injected on top of the agent's own, for fork-mode skill sub-sessions
    /// that declare assistive toolsets. Not copied by a branch or fork.
    #[serde(skip)]
    pub extra_tool_sets: ExtraToolSets,
    /// Go `AllowedTools` (`json:"-"`, session.go:452-457): when non-empty,
    /// restricts the agent's tools to names matching an entry (glob or
    /// exact); extra toolsets are always kept.
    #[serde(skip)]
    pub allowed_tools: Vec<String>,
    /// Go `ContinuesTurn` (`json:"-"`, session.go:470-473): a run that
    /// continues the last turn without new user input (an AG-UI run that
    /// only answers client-executed tool calls).
    #[serde(skip)]
    pub continues_turn: bool,
    /// Go `routed` (unexported): the conversation is hook-routed; agents
    /// switch per session, never through the runtime's current agent.
    #[serde(skip)]
    pub routed: bool,
    /// Go `routeAgent` (unexported): the agent a route activated.
    #[serde(skip)]
    pub route_agent: String,
    /// Go routing-decision items (`Item.RoutingDecision`). Deviation: kept
    /// beside the items and not persisted (see docs/port/runtime.md).
    #[serde(skip)]
    pub routing_decisions: Vec<routing_decision::RoutingDecision>,
    /// Go `ClientTools` (`json:"-"`, session.go:465-468): tools the client
    /// application runs, offered to the agents of this session only
    /// (sub-sessions do not inherit them). An agent tool of the same name
    /// wins. Not persisted: set per run.
    #[serde(skip)]
    pub client_tools: Vec<Tool>,
    /// Go `InstructionContext` (`json:"instruction_context,omitempty"`):
    /// the cache-stable snapshot and chronological updates for dynamic
    /// system context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_context: Option<instruction_context::InstructionContextState>,
}

/// Go `[]tools.ToolSet` for [`Session::extra_tool_sets`]. Toolsets have no
/// value equality, so two lists are equal when they hold the same toolsets.
#[derive(Clone, Default)]
pub struct ExtraToolSets(pub Vec<Arc<dyn ToolSet>>);

impl std::fmt::Debug for ExtraToolSets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ExtraToolSets({} toolsets)", self.0.len())
    }
}

impl PartialEq for ExtraToolSets {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|(a, b)| std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b)))
    }
}

fn is_zero_i32(n: &i32) -> bool {
    *n == 0
}

/// Go `MessageUsageRecord` (session.go:571).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MessageUsageRecord {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    pub agent_name: String,
    pub model: String,
    pub cost: f64,
    pub usage: Usage,
}

impl Default for Session {
    fn default() -> Self {
        Session::new()
    }
}

impl Session {
    /// Go `session.New()` with no options: origin "run", SendUserMessage true.
    pub fn new() -> Self {
        Self {
            // Go `defaultNewID`.
            id: uuid::Uuid::new_v4().to_string(),
            origin: "run".into(),
            title: String::new(),
            title_source: TitleSource::Unset,
            title_version: 0,
            title_auto_attempts: 0,
            title_refined: false,
            messages: Vec::new(),
            created_at: Utc::now(),
            tools_approved: false,
            safety_policy: SafetyPolicy::Legacy,
            prior_safety_policy: SafetyPolicy::Legacy,
            permissions: None,
            non_interactive: false,
            tool_approval: false,
            hide_tool_results: false,
            working_dir: String::new(),
            send_user_message: true,
            max_iterations: 0,
            max_consecutive_tool_calls: 0,
            max_old_tool_call_tokens: 0,
            max_tool_result_tokens: 0,
            starred: false,
            input_tokens: 0,
            output_tokens: 0,
            cost: 0.0,
            attributes: BTreeMap::new(),
            agent_model_overrides: BTreeMap::new(),
            custom_models_used: Vec::new(),
            attached_files: Vec::new(),
            message_usage_history: Vec::new(),
            evaluation_usage_history: Vec::new(),
            excluded_tools: Vec::new(),
            agent_name: String::new(),
            allow_agent_handoffs: false,
            handoff_agent: String::new(),
            parent_id: String::new(),
            delegation_lineage: Vec::new(),
            disable_structured_output: false,
            extra_tool_sets: ExtraToolSets::default(),
            allowed_tools: Vec::new(),
            continues_turn: false,
            routed: false,
            route_agent: String::new(),
            routing_decisions: Vec::new(),
            client_tools: Vec::new(),
            instruction_context: None,
        }
    }

    // --- Go functional options as consuming builders ---------------------

    pub fn with_user_message(mut self, content: impl Into<String>) -> Self {
        self.add_message(Message::user(content));
        self
    }
    pub fn with_implicit_user_message(mut self, content: impl Into<String>) -> Self {
        self.add_message(Message::implicit_user(content));
        self
    }
    pub fn with_system_message(mut self, content: impl Into<String>) -> Self {
        self.add_message(Message::system(content));
        self
    }
    pub fn with_messages(mut self, items: Vec<Item>) -> Self {
        self.messages = items;
        self
    }
    pub fn with_max_iterations(mut self, n: i32) -> Self {
        self.max_iterations = n;
        self
    }
    pub fn with_max_consecutive_tool_calls(mut self, n: i32) -> Self {
        self.max_consecutive_tool_calls = n;
        self
    }
    pub fn with_max_old_tool_call_tokens(mut self, n: i32) -> Self {
        self.max_old_tool_call_tokens = n;
        self
    }
    pub fn with_max_tool_result_tokens(mut self, n: i32) -> Self {
        self.max_tool_result_tokens = n;
        self
    }
    /// Go `WithToolsApproved`: true backfills an unset policy to autonomous.
    pub fn with_tools_approved(mut self, v: bool) -> Self {
        self.set_tools_approved(v);
        self
    }
    /// Go `IsSubSession`.
    pub fn is_sub_session(&self) -> bool {
        !self.parent_id.is_empty()
    }
    pub fn with_non_interactive(mut self, v: bool) -> Self {
        self.non_interactive = v;
        self
    }
    pub fn with_tool_approval(mut self, v: bool) -> Self {
        self.tool_approval = v;
        self
    }
    pub fn with_working_dir(mut self, d: impl Into<String>) -> Self {
        self.working_dir = d.into();
        self
    }
    /// Go `AllowedDirectories` (session.go:1408): the directories that
    /// should be considered safe for tools. Deviation: Go returns `nil` for
    /// an empty `WorkingDir`; Rust has no nil `Vec`, so the empty case
    /// returns an empty one (same as `SessionModelsResponse.models`).
    pub fn allowed_directories(&self) -> Vec<String> {
        if self.working_dir.is_empty() {
            return Vec::new();
        }
        vec![self.working_dir.clone()]
    }
    /// Go `WithHideToolResults` (session.go:1818).
    pub fn with_hide_tool_results(mut self, v: bool) -> Self {
        self.hide_tool_results = v;
        self
    }
    /// Go `WithStructuredOutputDisabled` (session.go:2037-2041).
    pub fn with_structured_output_disabled(mut self, v: bool) -> Self {
        self.disable_structured_output = v;
        self
    }
    pub fn with_title(mut self, t: impl Into<String>) -> Self {
        self.title = t.into();
        self
    }
    pub fn with_send_user_message(mut self, v: bool) -> Self {
        self.send_user_message = v;
        self
    }
    /// Go `WithExtraToolSets`: injects additional toolsets on top of the
    /// agent's own. Set extras before execution.
    pub fn with_extra_tool_sets(mut self, tool_sets: Vec<Arc<dyn ToolSet>>) -> Self {
        self.extra_tool_sets = ExtraToolSets(tool_sets);
        self
    }
    /// Go `WithAllowedTools`.
    /// Go `WithDelegationLineage`: the agents that delegated to produce this
    /// sub-session, root caller first.
    pub fn with_delegation_lineage(mut self, names: Vec<String>) -> Self {
        self.delegation_lineage = names;
        self
    }
    /// Go `WithExcludedTools`: tool names filtered out of the agent's list
    /// (prevents recursive calls in skill sub-sessions).
    pub fn with_excluded_tools(mut self, names: Vec<String>) -> Self {
        self.excluded_tools = names;
        self
    }
    /// Go `AllItemCount`: items counted recursively, accounting records
    /// included.
    pub fn all_item_count(&self) -> usize {
        self.messages.len()
            + self
                .messages
                .iter()
                .filter_map(|i| i.sub_session.as_ref())
                .map(|s| s.all_item_count())
                .sum::<usize>()
    }
    /// Go `MessagesSnapshot`: an independent copy of the session's items.
    pub fn messages_snapshot(&self) -> Vec<Item> {
        self.messages.clone()
    }
    /// Go `ClonePermissions`.
    pub fn clone_permissions(&self) -> Option<PermissionsConfig> {
        self.permissions.clone()
    }
    /// Go `GetPriorSafetyPolicy`: the yolo-toggle memory.
    pub fn get_prior_safety_policy(&self) -> SafetyPolicy {
        self.prior_safety_policy
    }
    pub fn with_allowed_tools(mut self, allowed: Vec<String>) -> Self {
        self.allowed_tools = allowed;
        self
    }
    pub fn with_parent_id(mut self, id: impl Into<String>) -> Self {
        self.parent_id = id.into();
        self
    }
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
    pub fn with_origin(mut self, o: impl Into<String>) -> Self {
        self.origin = o.into();
        self
    }
    /// Go `WithAgentName` (session.go:1970-1978): pins this session to a
    /// specific agent. When set, RunStream resolves the agent from the
    /// session rather than the shared runtime state — required for
    /// concurrent background agent tasks.
    pub fn with_agent_name(mut self, name: impl Into<String>) -> Self {
        self.agent_name = name.into();
        self
    }
    /// Go `WithAgentHandoffs` (session.go:1836-1839): permits in-session
    /// routing for an otherwise pinned skill fork.
    pub fn with_agent_handoffs(mut self) -> Self {
        self.allow_agent_handoffs = true;
        self
    }

    /// Go `AllowsAgentHandoffs` (session.go:1841-1846): distinguishes
    /// routing-enabled forks from hard-pinned background tasks.
    pub fn allows_agent_handoffs(&self) -> bool {
        self.allow_agent_handoffs
    }

    /// Go `HandoffAgent` (session.go:1848-1853): the session-local agent
    /// selected by an intentional handoff.
    pub fn handoff_agent(&self) -> &str {
        &self.handoff_agent
    }

    /// Go `TryAgentHandoff` (session.go:1855-1864): changes only opted-in
    /// session routing, never the initial pin.
    pub fn try_agent_handoff(&mut self, name: &str) -> bool {
        if !self.allow_agent_handoffs || name.is_empty() {
            return false;
        }
        self.handoff_agent = name.into();
        true
    }

    pub fn shared(self) -> SharedSession {
        Arc::new(RwLock::new(self))
    }

    // --- mutation ---------------------------------------------------------

    /// Appends a message, capping oversized tool results and stripping
    /// request-assembly marks. Returns the item index.
    /// Go `AddMessage` / `addMessageLocked`.
    pub fn add_message(&mut self, msg: Message) -> usize {
        let mut msg = msg.with_prompt_id();
        cap_tool_result_content(&mut msg.message, self.max_tool_result_tokens);
        // Go addMessageLocked: transcripts never carry request-assembly
        // marks; one slipping in (e.g. echoed back by an API client) would
        // resurface on every future prompt assembly.
        msg.message.cache_control = false;
        msg.message.turn_scoped = false;
        msg.message.unstored = false;
        self.messages.push(Item::message(msg));
        self.messages.len() - 1
    }

    pub fn add_sub_session(&mut self, sub: Session) {
        self.messages.push(Item::sub_session(sub));
    }

    pub fn add_live_sub_session(&mut self, sub: Session) {
        let mut item = Item::sub_session(sub);
        item.live_attached = true;
        self.messages.push(item);
    }

    pub fn add_error(&mut self, e: Error) {
        self.messages.push(Item::error(e));
    }

    pub fn add_termination(&mut self, t: Termination) {
        self.messages.push(Item::termination(t));
    }

    /// Go `Session.AddEvaluation` (evaluation.go:46): appends an immutable
    /// record once, even when the runtime and an in-memory store share this
    /// session. The scalar cost follows the item tree, like Go's
    /// `s.Cost = s.totalCostLocked()`.
    /// (Go `cloneEvaluation` is the owned clone below.)
    pub fn add_evaluation(&mut self, e: &Evaluation) {
        if self
            .messages
            .iter()
            .any(|i| i.evaluation.as_ref().is_some_and(|ev| ev.id == e.id))
        {
            return;
        }
        self.messages.push(Item::evaluation(e.clone()));
        self.cost = self.total_cost();
    }

    /// Go `Session.AddAuxiliaryUsage` (auxiliary.go): appends the record once
    /// by ID, even when the runtime and an in-memory store share this
    /// session. (Go `cloneAuxiliaryUsage` is the owned clone below.)
    pub fn add_auxiliary_usage(&mut self, record: &AuxiliaryUsage) {
        if self.messages.iter().any(|i| {
            i.auxiliary_usage
                .as_ref()
                .is_some_and(|a| a.id == record.id)
        }) {
            return;
        }
        self.messages.push(Item::auxiliary_usage(record.clone()));
        self.cost = self.total_cost();
    }

    /// Go `persistenceCostLocked`: legacy scalar costs are kept unless
    /// evaluator items are present.
    pub fn persistence_cost(&self) -> f64 {
        if self.has_evaluations() {
            self.total_cost()
        } else {
            self.cost
        }
    }

    /// Go `hasEvaluationsLocked`: evaluator or auxiliary-usage items.
    pub fn has_evaluations(&self) -> bool {
        self.messages.iter().any(|i| {
            i.evaluation.is_some()
                || i.auxiliary_usage.is_some()
                || i.sub_session.as_ref().is_some_and(|s| s.has_evaluations())
        })
    }

    /// Go `syncEvaluationCosts`: normalises imported trees.
    pub fn sync_evaluation_costs(&mut self) {
        for item in &mut self.messages {
            if let Some(sub) = item.sub_session.as_mut() {
                sub.sync_evaluation_costs();
            }
        }
        self.cost = self.persistence_cost();
    }

    /// Go `AddEvaluationUsageRecord`: retained once per evaluation ID,
    /// independently of persisted items.
    pub fn add_evaluation_usage_record(&mut self, e: &Evaluation) {
        if self.evaluation_usage_history.iter().any(|r| r.id == e.id) {
            return;
        }
        self.evaluation_usage_history.push(e.clone());
    }

    /// Go `EvaluationUsageHistorySnapshot`: an owned copy (Go
    /// `cloneEvaluations`).
    pub fn evaluation_usage_history_snapshot(&self) -> Vec<Evaluation> {
        self.evaluation_usage_history.clone()
    }

    /// Go `EvaluationUsageHistoryCount`: transient records across the tree.
    pub fn evaluation_usage_history_count(&self) -> usize {
        self.evaluation_usage_history.len()
            + self
                .messages
                .iter()
                .filter_map(|i| i.sub_session.as_ref())
                .map(|s| s.evaluation_usage_history_count())
                .sum::<usize>()
    }

    pub fn termination(&self) -> Option<&Termination> {
        self.messages
            .iter()
            .rev()
            .find_map(|i| i.termination.as_ref())
    }

    pub fn set_usage(&mut self, input: i64, output: i64) {
        self.input_tokens = input;
        self.output_tokens = output;
    }

    pub fn usage(&self) -> (i64, i64) {
        (self.input_tokens, self.output_tokens)
    }

    /// Go `TokensAndCost` (session.go:1101).
    pub fn tokens_and_cost(&self) -> (i64, i64, f64) {
        (self.input_tokens, self.output_tokens, self.cost)
    }

    /// Go `SetTokensAndCost` (session.go:1113): the three fields move
    /// together; callers sharing a session hold its write lock.
    pub fn set_tokens_and_cost(&mut self, input: i64, output: i64, cost: f64) {
        self.input_tokens = input;
        self.output_tokens = output;
        self.cost = cost;
    }

    /// Go `AddMessageUsageRecord` (session.go:1564).
    pub fn add_message_usage_record(
        &mut self,
        agent_name: &str,
        model: &str,
        cost: f64,
        usage: Option<&Usage>,
    ) {
        let id = self.id.clone();
        self.add_message_usage_record_for_session(&id, agent_name, model, cost, usage);
    }

    /// Go `AddMessageUsageRecordForSession` (session.go:1569): keeps the
    /// child session's provenance when its events reach a parent UI; a nil
    /// usage records nothing.
    pub fn add_message_usage_record_for_session(
        &mut self,
        session_id: &str,
        agent_name: &str,
        model: &str,
        cost: f64,
        usage: Option<&Usage>,
    ) {
        let Some(usage) = usage else { return };
        self.message_usage_history.push(MessageUsageRecord {
            session_id: session_id.into(),
            agent_name: agent_name.into(),
            model: model.into(),
            cost,
            usage: usage.clone(),
        });
    }

    /// Go `MessageUsageHistorySnapshot` (session.go:1587).
    pub fn message_usage_history_snapshot(&self) -> Vec<MessageUsageRecord> {
        self.message_usage_history.clone()
    }

    /// Go `ApplyCompaction`: resets usage, derives the scalar cost from the
    /// item history including the new summary, and appends it.
    pub fn apply_compaction(&mut self, input: i64, output: i64, item: Item) {
        let cost = self.total_cost() + item.cost;
        self.apply_compaction_locked(input, output, cost, item);
    }

    /// Go `applyCompactionLocked`.
    pub(crate) fn apply_compaction_locked(
        &mut self,
        input: i64,
        output: i64,
        resulting_cost: f64,
        item: Item,
    ) {
        self.input_tokens = input;
        self.output_tokens = output;
        self.cost = resulting_cost;
        self.messages.push(item);
    }

    /// Go `SyncCost`: stores the total cost (sub-sessions included) in the
    /// session-level field so rows written from it carry the same cost.
    pub fn sync_cost(&mut self) -> f64 {
        self.cost = self.total_cost();
        self.cost
    }

    /// Go `MarkPromptAccepted`: records that the runtime admitted a user
    /// prompt to the model; false when unidentifiable or already marked.
    pub fn mark_prompt_accepted(&mut self, msg: &Message) -> bool {
        let id = prompt_identity(msg);
        if id.is_empty() {
            return false;
        }
        let key = format!("{ACCEPTED_PROMPT_ATTRIBUTE_PREFIX}{id}");
        if self.attributes.get(&key).is_some_and(|v| v == "true") {
            return false;
        }
        self.attributes.insert(key, "true".into());
        true
    }

    /// Go `PromptAccepted`.
    pub fn prompt_accepted(&self, msg: &Message) -> bool {
        let id = prompt_identity(msg);
        !id.is_empty()
            && self
                .attributes
                .get(&format!("{ACCEPTED_PROMPT_ATTRIBUTE_PREFIX}{id}"))
                .is_some_and(|v| v == "true")
    }

    /// Go `normalizePromptIDs`.
    pub fn normalize_prompt_ids(&mut self) {
        for item in &mut self.messages {
            if let Some(m) = item.message.take() {
                item.message = Some(m.with_prompt_id());
            }
        }
    }

    /// Go `PromptItem`: the newest explicit user prompt with its position,
    /// normalised to carry a prompt ID; anything newer means no prompt.
    pub fn prompt_item(&mut self) -> Option<(Message, usize)> {
        // Auxiliary-usage records can land behind a prompt before its run.
        let position = self
            .messages
            .iter()
            .rposition(|i| i.auxiliary_usage.is_none())?;
        let item = &mut self.messages[position];
        let m = item.message.as_ref()?;
        if m.implicit || m.message.role != MessageRole::User {
            return None;
        }
        let normalized = item.message.take()?.with_prompt_id();
        item.message = Some(normalized.clone());
        Some((normalized, position))
    }

    /// Go `Prompt`.
    pub fn prompt(&mut self) -> Option<(ChatMessage, usize)> {
        self.prompt_item().map(|(m, p)| (m.message, p))
    }

    /// Go `DelegationLineageSnapshot`.
    pub fn delegation_lineage_snapshot(&self) -> Vec<String> {
        self.delegation_lineage.clone()
    }

    /// Go `Routed`.
    pub fn is_routed(&self) -> bool {
        self.routed
    }

    /// Go `SetRouted`: opts the session into hook routing for its lifetime.
    pub fn set_routed(&mut self) {
        self.routed = true;
    }

    /// Go `RouteAgent`.
    pub fn current_route_agent(&self) -> &str {
        &self.route_agent
    }

    /// Go `SetRouteAgent`: "" returns to the entry agent.
    pub fn set_route_agent(&mut self, name: impl Into<String>) {
        self.route_agent = name.into();
    }

    /// Go `SetAttribute` (session.go:1648-1660): empty keys are ignored —
    /// they cannot form a meaningful namespaced metadata key; empty values
    /// are kept.
    pub fn set_attribute(&mut self, k: impl Into<String>, v: impl Into<String>) {
        let k = k.into();
        if k.is_empty() {
            return;
        }
        self.attributes.insert(k, v.into());
    }

    /// Go `AttributesSnapshot` (session.go:1641-1646): an independent copy —
    /// callers may mutate the result freely.
    pub fn attributes_snapshot(&self) -> BTreeMap<String, String> {
        self.attributes.clone()
    }

    /// Go `DeleteAttribute` (session.go:1662-1671): an empty key is a no-op,
    /// matching `set_attribute` and `with_attributes`.
    pub fn delete_attribute(&mut self, key: &str) {
        if key.is_empty() {
            return;
        }
        self.attributes.remove(key);
    }

    /// Go `WithAttributes` (session.go:1684-1694): empty keys are discarded,
    /// empty values are preserved. Deviation: Go clones the caller's map at
    /// Opt construction and again at apply, so the session never aliases it;
    /// the Rust builder takes the map by value — the move severs any caller
    /// handle, the same independence Go buys with clones.
    pub fn with_attributes(mut self, attributes: BTreeMap<String, String>) -> Self {
        self.attributes = attributes;
        self.attributes.remove("");
        self
    }

    /// Absolute, non-empty, de-duplicated paths only.
    pub fn add_attached_file(&mut self, abs: &str) {
        if abs.is_empty()
            || !std::path::Path::new(abs).is_absolute()
            || self.attached_files.iter().any(|p| p == abs)
        {
            return;
        }
        self.attached_files.push(abs.into());
    }

    /// Go `RemoveAttachedFile` (`session.go:1620-1631`): removes `abs_path`
    /// from the session's attached files preserving order, and reports whether
    /// it was present. Removal only stops the path propagating to future
    /// sub-agent delegations and skill prompts; file content already inlined
    /// in past messages is untouched. Empty or absent paths report `false`
    /// (Go `slices.Index < 0` — `AddAttachedFile` never stores them).
    pub fn remove_attached_file(&mut self, abs_path: &str) -> bool {
        match self.attached_files.iter().position(|p| p == abs_path) {
            Some(i) => {
                self.attached_files.remove(i);
                true
            }
            None => false,
        }
    }

    /// Go `AttachedFilesSnapshot` (`session.go:1633-1639`): a copy of the
    /// session's attached file paths — callers may freely mutate the returned
    /// vector without affecting the session.
    pub fn attached_files_snapshot(&self) -> Vec<String> {
        self.attached_files.clone()
    }

    /// Go `WithAttachedFiles` Opt (`session.go:2043-2051`): seeds the session
    /// with absolute paths of files the user attached — used when creating
    /// sub-sessions so delegated agents inherit the parent's file context.
    /// Empty, relative and duplicate paths are dropped by
    /// [`Self::add_attached_file`]; order is preserved.
    pub fn with_attached_files(mut self, paths: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        for path in paths {
            self.add_attached_file(path.as_ref());
        }
        self
    }

    // --- model state ------------------------------------------------------

    /// Go `ModelStateSnapshot`: independent copies of the session's model
    /// state.
    pub fn model_state_snapshot(&self) -> (BTreeMap<String, String>, Vec<String>) {
        (
            self.agent_model_overrides.clone(),
            self.custom_models_used.clone(),
        )
    }

    /// Go `AgentModelOverride`: the override for `agent_name`, if present.
    pub fn agent_model_override(&self, agent_name: &str) -> Option<&str> {
        self.agent_model_overrides
            .get(agent_name)
            .map(String::as_str)
    }

    /// Go `SetAgentModelOverride`: updates an override and custom-model
    /// history atomically. An empty `model_ref` deletes the override.
    pub fn set_agent_model_override(&mut self, agent_name: &str, model_ref: &str) {
        if model_ref.is_empty() {
            self.agent_model_overrides.remove(agent_name);
            return;
        }
        self.agent_model_overrides
            .insert(agent_name.into(), model_ref.into());
        if model_ref.contains('/') && !self.custom_models_used.iter().any(|m| m == model_ref) {
            self.custom_models_used.push(model_ref.into());
        }
    }

    /// Go `ReplaceModelState`: atomically restores model state from
    /// independent copies.
    pub fn replace_model_state(
        &mut self,
        overrides: BTreeMap<String, String>,
        custom_models: Vec<String>,
    ) {
        self.agent_model_overrides = overrides;
        self.custom_models_used = custom_models;
    }

    // --- read accessors ---------------------------------------------------

    pub fn last_summary(&self) -> &str {
        self.messages
            .iter()
            .rev()
            .find(|i| !i.summary.is_empty())
            .map(|i| i.summary.as_str())
            .unwrap_or("")
    }

    /// Non-system messages including sub-sessions, in order. Go
    /// `getAllMessages` (session.go:1426-1441): the message branch wins only
    /// for non-system messages, so a malformed item carrying a System message
    /// plus a sub-session still contributes the sub-session's messages.
    pub fn get_all_messages(&self) -> Vec<Message> {
        let mut out = Vec::new();
        for item in &self.messages {
            match &item.message {
                Some(m) if m.message.role != MessageRole::System => out.push(m.clone()),
                _ => {
                    if let Some(s) = &item.sub_session {
                        out.extend(s.get_all_messages());
                    }
                }
            }
        }
        out
    }

    /// Go `GetAllConversationMessages`: like [`Self::get_all_messages`] with
    /// superseded attempts filtered (identity until retry history lands).
    pub fn get_all_conversation_messages(&self) -> Vec<Message> {
        let mut out = Vec::new();
        for item in conversation_items(&self.messages) {
            if is_non_system_message(item) {
                out.extend(item.message.clone());
            } else if let Some(s) = &item.sub_session {
                out.extend(s.get_all_conversation_messages());
            }
        }
        out
    }

    pub fn get_all_errors(&self) -> Vec<Error> {
        let mut out = Vec::new();
        for item in &self.messages {
            if let Some(e) = &item.error {
                out.push(e.clone());
            } else if let Some(s) = &item.sub_session {
                out.extend(s.get_all_errors());
            }
        }
        out
    }

    pub fn own_messages(&self) -> Vec<Message> {
        self.messages
            .iter()
            .filter_map(|i| i.message.as_ref())
            .filter(|m| m.message.role != MessageRole::System)
            .cloned()
            .collect()
    }

    pub fn own_message_count(&self) -> usize {
        self.messages
            .iter()
            .filter(|i| {
                i.message
                    .as_ref()
                    .is_some_and(|m| m.message.role != MessageRole::System)
            })
            .count()
    }

    /// Go `MessageCount` (session.go:2075-2086): every item carrying a
    /// message, System roles included — `own_message_count` is deliberately
    /// not a substitute (it excludes System).
    pub fn message_count(&self) -> usize {
        self.messages.iter().filter(|i| i.is_message()).count()
    }

    /// Go `AllMessageCount` (session.go:2088-2102): non-system messages plus
    /// each sub-session's count, without cloning. First matching case wins,
    /// so a malformed System-message-plus-sub-session item recurses into the
    /// sub-session while a non-system message wins over its sub-session —
    /// mirroring `len(GetAllMessages())`.
    pub fn all_message_count(&self) -> usize {
        let mut n = 0;
        for item in &self.messages {
            match &item.message {
                Some(m) if m.message.role != MessageRole::System => n += 1,
                _ => {
                    if let Some(sub) = &item.sub_session {
                        n += sub.all_message_count();
                    }
                }
            }
        }
        n
    }

    /// Go `GetLastAssistantMessageContent` (via `getLastMessageContentByRole`).
    pub fn get_last_assistant_message_content(&self) -> String {
        self.last_content_by_role(MessageRole::Assistant)
            .unwrap_or_default()
    }

    pub fn get_last_user_message_content(&self) -> String {
        self.last_content_by_role(MessageRole::User)
            .unwrap_or_default()
    }

    /// Up to `n` most recent non-blank user messages, oldest first.
    pub fn get_last_user_messages(&self, n: usize) -> Vec<String> {
        if n == 0 {
            return Vec::new();
        }
        let users: Vec<String> = self
            .get_all_messages()
            .into_iter()
            .filter(|m| m.message.role == MessageRole::User)
            .map(|m| m.message.content.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        let skip = users.len().saturating_sub(n);
        users.into_iter().skip(skip).collect()
    }

    /// Go `lastMessageContentByRole` (session.go:1533-1552): newest-first
    /// walk including sub-sessions; `Some("")` is a blank match that stops
    /// the search. The message branch wins only for non-system messages, so a
    /// malformed item carrying a System message plus a sub-session still
    /// recurses into the sub-session (mirrors [`Self::get_all_messages`]).
    fn last_content_by_role(&self, role: MessageRole) -> Option<String> {
        for item in self.messages.iter().rev() {
            match &item.message {
                Some(m) if m.message.role != MessageRole::System => {
                    let msg = &m.message;
                    if is_usage_only_message(msg) {
                        continue;
                    }
                    if msg.role == role {
                        return Some(msg.content.trim().to_string());
                    }
                }
                _ => {
                    if let Some(s) = &item.sub_session {
                        if let Some(c) = s.last_content_by_role(role) {
                            return Some(c);
                        }
                    }
                }
            }
        }
        None
    }

    /// Cost of message and evaluation items in this session only. Go
    /// `OwnCost` (session.go:2175) clamps at `math.MaxFloat64`.
    pub fn own_cost(&self) -> f64 {
        clamp_cost(
            self.messages
                .iter()
                .map(|i| {
                    i.cost
                        + i.message.as_ref().map_or(0.0, |m| m.message.cost)
                        + i.evaluation.as_ref().and_then(|e| e.cost).unwrap_or(0.0)
                        + i.auxiliary_usage
                            .as_ref()
                            .and_then(|a| a.cost)
                            .unwrap_or(0.0)
                })
                .sum::<f64>(),
        )
    }

    /// Recursive cost of sub-sessions that were embedded (not live-attached).
    /// Go `EmbeddedSubSessionCost` (session.go:2198) clamps the sum.
    pub fn embedded_sub_session_cost(&self) -> f64 {
        clamp_cost(
            self.messages
                .iter()
                .filter(|i| !i.live_attached)
                .filter_map(|i| i.sub_session.as_ref())
                .map(|s| s.total_cost())
                .sum::<f64>(),
        )
    }

    /// Go `TotalCost` (session.go:2145), including evaluation items and
    /// clamped at `f64::MAX` like Go's `totalCostLocked`.
    pub fn total_cost(&self) -> f64 {
        clamp_cost(
            self.own_cost()
                + self
                    .messages
                    .iter()
                    .filter_map(|i| i.sub_session.as_ref())
                    .map(|s| s.total_cost())
                    .sum::<f64>(),
        )
    }

    // --- prompt assembly --------------------------------------------------

    fn summary_message(&self, item: &Item) -> ChatMessage {
        ChatMessage {
            role: MessageRole::User,
            content: summary_message_content(&item.summary),
            created_at: now_rfc3339(),
            ..Default::default()
        }
    }

    /// Go `buildSessionSummaryMessages` index half: the last summary and
    /// where conversation messages start (its FirstKeptEntry when earlier).
    fn summary_start(items: &[Item]) -> (Option<usize>, usize) {
        let last = items.iter().rposition(|i| !i.summary.is_empty());
        let mut start = last.map_or(0, |i| i + 1);
        if let Some(li) = last {
            let kept = items[li].first_kept_entry;
            if kept > 0 && kept < li {
                start = kept;
            }
        }
        (last, start)
    }

    /// Messages for the compactor plus their item indices and the item count.
    pub fn compaction_input(&self) -> (Vec<ChatMessage>, Vec<usize>, usize) {
        let items = conversation_items(&self.messages);
        let (last, start) = Self::summary_start(items);
        let mut messages = Vec::new();
        let mut idx = Vec::new();
        if let Some(li) = last {
            messages.push(self.summary_message(&items[li]));
            idx.push(li);
        }
        for (i, item) in items.iter().enumerate().skip(start) {
            let Some(m) = &item.message else { continue };
            if m.message.role == MessageRole::System {
                continue;
            }
            let mut msg = m.message.clone();
            msg.cost = 0.0;
            msg.cache_control = false;
            messages.push(msg);
            idx.push(i);
        }
        (messages, idx, items.len())
    }

    pub fn get_messages(&self, a: &Agent) -> Vec<ChatMessage> {
        self.get_messages_and_last_summary(a, &[]).0
    }

    pub fn get_messages_with_extras(&self, a: &Agent, extra: &[ChatMessage]) -> Vec<ChatMessage> {
        self.get_messages_and_last_summary(a, extra).0
    }

    /// Go `GetMessagesWithoutInstructionContext`: the legacy prompt where
    /// dynamic context arrives as extra system messages.
    pub fn get_messages_without_instruction_context(
        &self,
        a: &Agent,
        extra: &[ChatMessage],
    ) -> Vec<ChatMessage> {
        self.assemble_messages(a, None, extra).0
    }

    /// Go `GetMessagesAndItemCount`.
    pub fn get_messages_and_item_count(&self, a: &Agent) -> (Vec<ChatMessage>, usize) {
        let state = self.instruction_context_snapshot();
        self.get_messages_with_instruction_context(a, state.as_ref())
    }

    /// Go `GetMessagesWithInstructionContext`: assembles from an explicitly
    /// checked instruction snapshot; returns the conversation item count the
    /// history snapshot held.
    pub fn get_messages_with_instruction_context(
        &self,
        a: &Agent,
        state: Option<&instruction_context::InstructionContextState>,
    ) -> (Vec<ChatMessage>, usize) {
        let (messages, _, count) = self.assemble_messages(a, state, &[]);
        (messages, count)
    }

    /// Go `ItemCount`: the number of conversation items.
    pub fn item_count(&self) -> usize {
        conversation_items(&self.messages).len()
    }

    /// Go `GetMessagesAndLastSummary`.
    pub fn get_messages_and_last_summary(
        &self,
        a: &Agent,
        extra: &[ChatMessage],
    ) -> (Vec<ChatMessage>, String) {
        let (messages, summary, _) =
            self.assemble_messages(a, self.instruction_context.as_ref(), extra);
        (messages, summary)
    }

    /// Go `getMessages`: invariant system prompts and the frozen instruction
    /// snapshot (cache checkpoint), turn extras (second checkpoint), summary,
    /// conversation with instruction updates interleaved at their observed
    /// positions, then trimming, truncation, normalization, sanitization and
    /// the tool-result cap.
    fn assemble_messages(
        &self,
        a: &Agent,
        state: Option<&instruction_context::InstructionContextState>,
        extra: &[ChatMessage],
    ) -> (Vec<ChatMessage>, String, usize) {
        let mut messages = build_invariant_system_messages(a);
        mark_last_cache_control(&mut messages);

        let items = conversation_items(&self.messages);
        let (instruction_initial, instruction_updates) =
            instruction_context::instruction_messages(state);
        let (last, start) = Self::summary_start(items);
        let summary = last.map(|i| items[i].summary.clone()).unwrap_or_default();

        messages.extend(instruction_initial);
        mark_last_cache_control(&mut messages);

        if !extra.is_empty() {
            let from = messages.len();
            // Go getMessages: copies of caller-supplied transient extras are
            // marked TurnScoped so a provider can keep them out of the cached
            // prefix; the caller's messages are left untouched.
            for e in extra {
                let mut c = e.clone();
                c.turn_scoped = true;
                messages.push(c);
            }
            mark_last_cache_control(&mut messages[from..]);
        }
        if let Some(li) = last {
            messages.push(self.summary_message(&items[li]));
        }
        let mut updates = instruction_updates
            .into_iter()
            .skip_while(|u| u.position < start)
            .peekable();
        for i in start..=items.len() {
            while let Some(update) = updates.next_if(|u| u.position == i) {
                messages.push(ChatMessage {
                    role: MessageRole::User,
                    content: update.content,
                    ..Default::default()
                });
            }
            if let Some(m) = items.get(i).and_then(|item| item.message.as_ref()) {
                if !is_usage_only_message(&m.message) {
                    messages.push(m.message.clone());
                }
            }
        }

        if a.num_history_items() > 0 {
            messages = trim_messages(messages, a.num_history_items() as usize);
        }
        if self.max_old_tool_call_tokens > 0 {
            messages = truncate_old_tool_content(messages, self.max_old_tool_call_tokens as usize);
        }
        messages = normalize_message_content(messages);
        messages = sanitize_tool_calls(messages);
        if self.max_tool_result_tokens > 0 {
            for m in &mut messages {
                cap_tool_result_content(m, self.max_tool_result_tokens);
            }
        }
        (messages, summary, items.len())
    }
}

/// Go `markLastMessageAsCacheControl`.
fn mark_last_cache_control(messages: &mut [ChatMessage]) {
    if let Some(last) = messages.last_mut() {
        last.cache_control = true;
    }
}

fn agent_roster(agents: &[Arc<Agent>]) -> (String, String) {
    let mut text = String::new();
    let mut ids = Vec::new();
    for a in agents {
        text.push_str(&format!(
            "Name: {} | Description: {}\n",
            a.name(),
            a.description()
        ));
        ids.push(a.name().to_string());
    }
    (text, ids.join(", "))
}

/// Go `buildInvariantSystemMessages`.
pub fn build_invariant_system_messages(a: &Agent) -> Vec<ChatMessage> {
    let mut out = Vec::new();
    if a.has_sub_agents() {
        let (text, ids) = agent_roster(&a.sub_agents());
        out.push(ChatMessage::system(format!(
            "You are a multi-agent system, make sure to answer the user query in the most helpful way possible. You have access to these sub-agents:\n{text}\nIMPORTANT: You can ONLY transfer tasks to the agents listed above using their ID. The valid agent names are: {ids}. You MUST NOT attempt to transfer to any other agent IDs - doing so will cause system errors.\n\nIf you are the best to answer the question according to your description, you can answer it.\n\nIf another agent is better for answering the question according to its description, call `transfer_task` function to transfer the question to that agent using the agent's ID. When transferring, do not generate any text other than the function call.\n\nWhen the task involves files, always include their absolute paths in the `task` description (never just bare filenames). Sub-agents start in a fresh session and do not see the conversation history or files attached by the user, so a non-absolute path may resolve to the wrong file or force the sub-agent to scan the filesystem.\n\n"
        )));
    }
    if !a.handoffs().is_empty() {
        let (text, ids) = agent_roster(&a.handoffs());
        out.push(ChatMessage::system(format!(
            "You are part of a multi-agent team. Your goal is to answer the user query in the most helpful way possible.\n\nAvailable agents in your team:\n{text}\nYou can hand off the conversation to any of these agents at any time by using the `handoff` function with their ID. The valid agent IDs are: {ids}.\n\nWhen to hand off:\n- If another agent's description indicates they are better suited for the current task or question\n- If the user explicitly asks for a specific agent\n- If you need specialized capabilities that another agent provides\n\nIf you are the best agent to handle the current request based on your capabilities, respond directly. When handing off to another agent, only handoff without talking about the handoff."
        )));
    }
    if !a.instruction().is_empty() {
        out.push(ChatMessage::system(a.instruction()));
    }
    for toolset in a.tool_sets() {
        let instructions = ruagent_tools::capabilities::get_instructions(&toolset);
        if !instructions.is_empty() {
            out.push(ChatMessage::system(instructions));
        }
    }
    out
}

/// Empty assistant turns kept only for accounting.
pub fn is_usage_only_message(m: &ChatMessage) -> bool {
    m.role == MessageRole::Assistant
        && m.usage.is_some()
        && m.content.trim().is_empty()
        && m.multi_content.is_empty()
        && m.tool_calls.is_empty()
        && m.function_call.is_none()
}

/// Go `trimMessages`: keeps system and user messages, drops the oldest
/// others, and drops tool results orphaned by a removed assistant turn.
pub fn trim_messages(messages: Vec<ChatMessage>, max_items: usize) -> Vec<ChatMessage> {
    let (system, conv): (Vec<_>, Vec<_>) = messages
        .iter()
        .cloned()
        .partition(|m| m.role == MessageRole::System);
    if conv.len() <= max_items {
        return messages;
    }
    let to_remove = conv.len() - max_items;
    let mut removed = HashSet::new();
    let mut orphan_ids = HashSet::new();
    for (i, m) in conv.iter().enumerate() {
        if removed.len() >= to_remove {
            break;
        }
        if m.role == MessageRole::User {
            continue;
        }
        removed.insert(i);
        if m.role == MessageRole::Assistant {
            orphan_ids.extend(m.tool_calls.iter().map(|t| t.id.clone()));
        }
    }
    let mut out = system;
    for (i, m) in conv.into_iter().enumerate() {
        if removed.contains(&i)
            || (m.role == MessageRole::Tool && orphan_ids.contains(&m.tool_call_id))
        {
            continue;
        }
        out.push(m);
    }
    out
}

fn is_text_part(kind: Option<MessagePartType>) -> bool {
    kind.is_none() || kind == Some(MessagePartType::Text)
}

/// Go `normalizeMessageContent`: drops whitespace-only non-tool messages and
/// whitespace-only text parts.
pub fn normalize_message_content(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut out = Vec::with_capacity(messages.len());
    for mut m in messages {
        if m.role == MessageRole::Tool {
            out.push(m);
            continue;
        }
        if !m.multi_content.is_empty() {
            m.multi_content
                .retain(|p| !(is_text_part(p.kind) && p.text.trim().is_empty()));
            if m.multi_content.is_empty() {
                continue;
            }
            out.push(m);
            continue;
        }
        if m.content.trim().is_empty() && m.tool_calls.is_empty() && m.function_call.is_none() {
            continue;
        }
        out.push(m);
    }
    out
}

/// Go `sanitizeToolCalls`: synthesizes missing tool results and drops
/// orphaned or duplicate ones.
pub fn sanitize_tool_calls(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut out = Vec::with_capacity(messages.len());
    let mut pending: Vec<ToolCall> = Vec::new();
    let mut pending_ids: HashSet<String> = HashSet::new();
    let mut result_ids: HashSet<String> = HashSet::new();

    fn flush(
        out: &mut Vec<ChatMessage>,
        pending: &mut Vec<ToolCall>,
        pids: &mut HashSet<String>,
        rids: &mut HashSet<String>,
    ) {
        for tc in pending.drain(..) {
            if !tc.id.is_empty() && !rids.contains(&tc.id) {
                out.push(ChatMessage::tool_result(tc.id, "No result provided", true));
            }
        }
        pids.clear();
        rids.clear();
    }

    for m in messages {
        match m.role {
            MessageRole::Tool => {
                if m.tool_call_id.is_empty()
                    || !pending_ids.contains(&m.tool_call_id)
                    || result_ids.contains(&m.tool_call_id)
                {
                    continue;
                }
                result_ids.insert(m.tool_call_id.clone());
            }
            MessageRole::Assistant if !m.tool_calls.is_empty() => {
                flush(&mut out, &mut pending, &mut pending_ids, &mut result_ids);
                pending = m.tool_calls.clone();
                pending_ids.extend(
                    pending
                        .iter()
                        .filter(|t| !t.id.is_empty())
                        .map(|t| t.id.clone()),
                );
                out.push(m);
                continue;
            }
            MessageRole::User | MessageRole::Assistant => {
                flush(&mut out, &mut pending, &mut pending_ids, &mut result_ids)
            }
            MessageRole::System => {}
        }
        out.push(m);
    }
    flush(&mut out, &mut pending, &mut pending_ids, &mut result_ids);
    out
}

/// ~4 chars per token (Go `approximateTokens`).
pub fn approximate_tokens(s: &str) -> usize {
    s.len() / 4
}

/// Replaces older tool results with a placeholder once the budget is spent.
pub fn truncate_old_tool_content(
    mut messages: Vec<ChatMessage>,
    max_tokens: usize,
) -> Vec<ChatMessage> {
    if messages.is_empty() || max_tokens == 0 {
        return messages;
    }
    let mut budget = max_tokens;
    for m in messages.iter_mut().rev() {
        if m.role == MessageRole::Tool {
            let t = approximate_tokens(&m.content);
            if budget >= t {
                budget -= t;
            } else {
                m.content = TOOL_CONTENT_PLACEHOLDER.into();
                budget = 0;
            }
        }
    }
    messages
}

fn tool_result_textual_bytes(m: &ChatMessage) -> usize {
    let mut total = m.content.len();
    let mut dup_seen = false;
    for p in &m.multi_content {
        if is_text_part(p.kind) {
            if !dup_seen && p.text == m.content {
                dup_seen = true;
            } else {
                total += p.text.len();
            }
        } else if p.kind == Some(MessagePartType::Document) {
            // Go toolResultTextualBytes: inline document text shares the cap.
            if let Some(d) = &p.document {
                total += d.source.inline_text.len();
            }
        }
    }
    total
}

/// Go `capToolResultContent` including the inline-document branch: document
/// text is charged against the same byte budget and capped copy-on-write so a
/// document shared with the caller is never mutated behind its back.
pub fn cap_tool_result_content(m: &mut ChatMessage, max_tokens: i32) {
    if max_tokens <= 0 || m.role != MessageRole::Tool {
        return;
    }
    let max_tokens = max_tokens as usize;
    if tool_result_textual_bytes(m) / 4 <= max_tokens {
        return;
    }
    let original = m.content.clone();
    m.content = truncate_middle_out(&original, max_tokens);
    let mut remaining = (max_tokens * 4).saturating_sub(m.content.len());
    let mut synced = false;
    for p in &mut m.multi_content {
        if p.kind == Some(MessagePartType::Document) {
            let Some(doc) = p.document.clone() else {
                continue;
            };
            if doc.source.inline_text.is_empty() {
                continue;
            }
            let kept = truncate_middle_out_bytes(&doc.source.inline_text, remaining);
            remaining = remaining.saturating_sub(kept.len());
            if kept != doc.source.inline_text {
                let mut doc = doc;
                doc.source.inline_text = kept;
                doc.size = doc.source.inline_text.len() as i64;
                p.document = Some(doc);
            }
            continue;
        }
        if !is_text_part(p.kind) {
            continue;
        }
        if !synced && p.text == original {
            p.text = m.content.clone();
            synced = true;
        } else {
            let kept = truncate_middle_out_bytes(&p.text, remaining);
            remaining = remaining.saturating_sub(kept.len());
            p.text = kept;
        }
    }
}

pub fn truncate_middle_out(content: &str, max_tokens: usize) -> String {
    if max_tokens == 0 || approximate_tokens(content) <= max_tokens {
        return content.to_string();
    }
    truncate_middle_out_bytes(content, max_tokens * 4)
}

/// Keeps head and tail within `budget` bytes on char boundaries.
pub fn truncate_middle_out_bytes(content: &str, budget: usize) -> String {
    if content.len() <= budget {
        return content.to_string();
    }
    if let Some(keep) = budget
        .checked_sub(TOOL_RESULT_TRUNCATION_MARKER.len())
        .filter(|k| *k >= 2)
    {
        let (head, tail) = middle_out_cut(content, keep);
        if head > 0 && tail < content.len() {
            return format!(
                "{}{TOOL_RESULT_TRUNCATION_MARKER}{}",
                &content[..head],
                &content[tail..]
            );
        }
    }
    let Some(keep) = budget.checked_sub(3) else {
        return String::new();
    };
    let (head, tail) = middle_out_cut(content, keep);
    format!("{}...{}", &content[..head], &content[tail..])
}

fn middle_out_cut(content: &str, keep: usize) -> (usize, usize) {
    let mut head = keep.div_ceil(2);
    while head > 0 && !content.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = content.len() - keep / 2;
    while tail < content.len() && !content.is_char_boundary(tail) {
        tail += 1;
    }
    (head, tail)
}

#[cfg(test)]
mod generated_media_manifest_test;
#[cfg(test)]
mod session_race_test;
#[cfg(test)]
mod tests;

/// Go `min(math.MaxFloat64, cost)`: caps +Inf but, unlike `f64::min`, keeps
/// NaN so callers can still reject an invalid history.
fn clamp_cost(cost: f64) -> f64 {
    if cost.is_nan() {
        cost
    } else {
        cost.min(f64::MAX)
    }
}
