//! Port of docker-agent `pkg/runtime/event.go` (+ `event_sink.go`).
//!
//! Go uses one struct per event behind an `Event` interface, each with a
//! `Type` string. Rust uses one enum, internally tagged by `type`, with each
//! variant flattening an [`AgentContext`]; the JSON shape is identical.
//! `AgentContext` equality ignores the timestamp so tests can compare events
//! structurally (Go's `assertEventsEqual` zeroes timestamps the same way).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ruagent_core::chat::{
    FinishReason, Message as ChatMessage, MessagePart, MessageRole, Usage as ChatUsage,
};
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::budget::{BudgetBreach, NamedBudgetSnapshot};
use crate::session;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentContext {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    pub timestamp: DateTime<Utc>,
}

impl PartialEq for AgentContext {
    fn eq(&self, o: &Self) -> bool {
        self.agent_name == o.agent_name
    }
}

impl AgentContext {
    /// Go `newAgentContext`: stamps the current time.
    pub fn new(agent_name: impl Into<String>) -> Self {
        Self {
            agent_name: agent_name.into(),
            timestamp: Utc::now(),
        }
    }
}

pub const ERROR_CODE_MODEL_ERROR: &str = "model_error";
pub const ERROR_CODE_RATE_LIMITED: &str = "rate_limited";
pub const ERROR_CODE_CONTEXT_EXCEEDED: &str = "context_exceeded";
pub const ERROR_CODE_TOOL_FAILED: &str = "tool_failed";
pub const ERROR_CODE_HOOK_BLOCKED: &str = "hook_blocked";
pub const ERROR_CODE_LOOP_DETECTED: &str = "loop_detected";

/// Go `runtime.Usage` (token usage snapshot sent to UIs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Usage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub context_length: i64,
    pub context_limit: i64,
    pub cost: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<MessageUsage>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpriced: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub snapshot_only: bool,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub compaction_threshold: f64,
}

/// Go `runtime.MessageUsage` (embeds `chat.Usage`; Go field names are untagged).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MessageUsage {
    #[serde(flatten)]
    pub usage: ChatUsage,
    #[serde(rename = "Cost")]
    pub cost: f64,
    #[serde(rename = "Model")]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<FinishReason>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AgentDetails {
    pub name: String,
    pub description: String,
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking: String,
}

/// Go `BudgetStopMessage` (event.go:999): the wire form of the stop message
/// embedded in a `BudgetExceededEvent`. It mirrors the JSON shape of
/// `session.Message` restricted to the safe fields, so no caller can put
/// reasoning, tool calls, model, usage, or cost on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetStopMessage {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    pub message: BudgetStopChatMessage,
}

/// Go `BudgetStopChatMessage` (event.go:1006).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetStopChatMessage {
    pub role: MessageRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created_at: String,
}

/// Go `BudgetStatus` (event.go:896): one budget's reading — its ceilings,
/// what has been spent against them, and which agents did the spending.
/// `Deserialize` tolerates absent fields (the TUI feeds it partial JSON);
/// serialization follows the Go `omitempty` tags.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BudgetStatus {
    /// Go `Name`: "run" for the top-level `budget:`, else the `budgets:` key.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cost: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub max_cost: f64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub max_tokens: i64,
    /// Go `ElapsedSeconds` / `MaxTimeSeconds`: seconds rather than a
    /// duration string so consumers can compute a ratio without parsing.
    #[serde(default)]
    pub elapsed_seconds: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub max_time_seconds: f64,
    /// Go `Unpriced`: at least one response could not be priced, so Cost
    /// understates what was really spent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpriced: bool,
    /// Go `PerAgent`: biggest spender first. Empty until a turn completes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per_agent: Vec<AgentBudgetUsage>,
}

/// Go `AgentBudgetUsage` (event.go:917).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AgentBudgetUsage {
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub cost: f64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(default)]
    pub active_seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    UserMessage {
        #[serde(flatten)]
        ctx: AgentContext,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        message_id: String,
        message: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        multi_content: Vec<MessagePart>,
        session_id: String,
        session_position: i64,
    },
    PartialToolCall {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call: ToolCall,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_definition: Option<Tool>,
    },
    ToolCallsRetracted {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call_ids: Vec<String>,
    },
    ToolCall {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call: ToolCall,
        tool_definition: Tool,
    },
    ToolCallConfirmation {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call: ToolCall,
        tool_definition: Tool,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        metadata: BTreeMap<String, String>,
    },
    ToolCallOutput {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call_id: String,
        tool_definition: Tool,
        output: String,
    },
    ToolCallResponse {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call_id: String,
        tool_definition: Tool,
        response: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<ToolCallResult>,
    },
    StreamStarted {
        #[serde(flatten)]
        ctx: AgentContext,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },
    AgentChoice {
        #[serde(flatten)]
        ctx: AgentContext,
        content: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        message_id: String,
    },
    AgentChoiceReasoning {
        #[serde(flatten)]
        ctx: AgentContext,
        content: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        message_id: String,
    },
    Error {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
        error: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        code: String,
    },
    Warning {
        #[serde(flatten)]
        ctx: AgentContext,
        message: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },
    ModelFallback {
        #[serde(flatten)]
        ctx: AgentContext,
        failed_model: String,
        fallback_model: String,
        reason: String,
        attempt: i32,
        max_attempts: i32,
    },
    TokenUsage {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        usage: Usage,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        assistant_message_empty: bool,
    },
    SessionCompaction {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        status: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        outcome: String,
    },
    SessionSummary {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        summary: String,
        #[serde(default, skip_serializing_if = "is_zero")]
        first_kept_entry: usize,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        cost: f64,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<ChatUsage>,
    },
    StreamStopped {
        #[serde(flatten)]
        ctx: AgentContext,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        stream_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finish_reason: Option<FinishReason>,
    },
    MaxIterationsReached {
        max_iterations: i32,
    },
    AgentInfo {
        #[serde(flatten)]
        ctx: AgentContext,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
        model: String,
        description: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        welcome_message: String,
        #[serde(default, skip_serializing_if = "is_zero_i64")]
        context_limit: i64,
    },
    TeamInfo {
        #[serde(flatten)]
        ctx: AgentContext,
        available_agents: Vec<AgentDetails>,
        current_agent: String,
    },
    AgentSwitching {
        #[serde(flatten)]
        ctx: AgentContext,
        switching: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        from_agent: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        to_agent: String,
    },
    ToolsetInfo {
        #[serde(flatten)]
        ctx: AgentContext,
        available_tools: usize,
        loading: bool,
    },
    HookBlocked {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call: ToolCall,
        tool_definition: Tool,
        message: String,
    },
    MessageAdded {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        /// Go `json:"-"`. Boxed (and serde-skipped) so the enum stays small
        /// without touching the wire format.
        #[serde(skip)]
        message: Box<Option<session::Message>>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        assistant_message_empty: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        has_tool_calls: bool,
    },
    SubSessionCompleted {
        #[serde(flatten)]
        ctx: AgentContext,
        parent_session_id: String,
        sub_session: Box<session::Session>,
    },
    AgentChoiceReasoningReset {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        message_id: String,
    },
    AgentRoute {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        invocation_id: String,
        step_id: String,
        phase: String,
        from_agent: String,
        to_agent: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        evaluator: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        selected: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        probability: Option<f64>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        model: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        fallback_reason: String,
    },
    #[serde(rename = "authorization_event")]
    Authorization {
        #[serde(flatten)]
        ctx: AgentContext,
        /// Go `tools.ElicitationAction` ("accept" | "decline" | "cancel").
        confirmation: String,
    },
    BackgroundAgentStatus {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        running: bool,
    },
    BudgetExceeded {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        budget: String,
        limit: String,
        used: String,
        max: String,
        config_path: String,
        message: String,
        /// Go `*BudgetStopMessage`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_message: Option<BudgetStopMessage>,
    },
    BudgetUsage {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        /// Go `[]BudgetStatus`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        budgets: Vec<BudgetStatus>,
    },
    ElicitationClosed {
        #[serde(flatten)]
        ctx: AgentContext,
        elicitation_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },
    ElicitationRequest {
        #[serde(flatten)]
        ctx: AgentContext,
        message: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        mode: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schema: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        url: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        elicitation_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        server_elicitation_id: String,
    },
    EvaluationUsage {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        /// Go `EvaluationUsageEvent.Evaluation` (always set, no omitempty).
        evaluation: session::Evaluation,
    },
    HookStarted {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        hook_event: String,
    },
    HookFinished {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        hook_event: String,
        duration_ms: i64,
        allowed: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        error: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        message: String,
    },
    #[serde(rename = "mcp_app")]
    McpApp {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call_id: String,
        app_id: String,
        resource_uri: String,
        tool: serde_json::Value,
        arguments: serde_json::Map<String, serde_json::Value>,
        result: serde_json::Value,
    },
    #[serde(rename = "mcp_app_result")]
    McpAppResult {
        #[serde(flatten)]
        ctx: AgentContext,
        tool_call_id: String,
        result: serde_json::Value,
    },
    #[serde(rename = "mcp_init_started")]
    McpInitStarted {
        #[serde(flatten)]
        ctx: AgentContext,
    },
    #[serde(rename = "mcp_init_finished")]
    McpInitFinished {
        #[serde(flatten)]
        ctx: AgentContext,
    },
    PlanChanged {
        #[serde(flatten)]
        ctx: AgentContext,
        scope: String,
        name: String,
        action: String,
        #[serde(default, skip_serializing_if = "is_zero_i64")]
        version: i64,
    },
    #[serde(rename = "rag_indexing_started")]
    RagIndexingStarted {
        #[serde(flatten)]
        ctx: AgentContext,
        rag_name: String,
        strategy_name: String,
    },
    #[serde(rename = "rag_indexing_progress")]
    RagIndexingProgress {
        #[serde(flatten)]
        ctx: AgentContext,
        rag_name: String,
        strategy_name: String,
        current: i64,
        total: i64,
    },
    #[serde(rename = "rag_indexing_completed")]
    RagIndexingCompleted {
        #[serde(flatten)]
        ctx: AgentContext,
        rag_name: String,
        strategy_name: String,
    },
    RoutingDecision {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        /// Go `*session.RoutingDecision` (opaque until routing is ported).
        decision: Option<serde_json::Value>,
    },
    #[serde(rename = "runtime_paused")]
    Paused {
        #[serde(flatten)]
        ctx: AgentContext,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        session_id: String,
    },
    SessionRecovered {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
    },
    SessionTitle {
        #[serde(flatten)]
        ctx: AgentContext,
        session_id: String,
        title: String,
        #[serde(default, skip_serializing_if = "is_zero_i64")]
        version: i64,
        /// Go `session.TitleSource` ("" | "auto" | "manual").
        #[serde(default, skip_serializing_if = "String::is_empty")]
        source: String,
    },
    #[serde(rename = "shell")]
    ShellOutput {
        #[serde(flatten)]
        ctx: AgentContext,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        command_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        command: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        output: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        error: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        done: bool,
    },
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}
fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}
fn is_zero_f64(n: &f64) -> bool {
    *n == 0.0
}

impl Event {
    /// Go `Event.GetAgentName` (`AgentContext.GetAgentName`).
    pub fn agent_name(&self) -> &str {
        match self {
            Event::Error { .. } | Event::MaxIterationsReached { .. } => "",
            Event::UserMessage { ctx, .. }
            | Event::PartialToolCall { ctx, .. }
            | Event::ToolCallsRetracted { ctx, .. }
            | Event::ToolCall { ctx, .. }
            | Event::ToolCallConfirmation { ctx, .. }
            | Event::ToolCallOutput { ctx, .. }
            | Event::ToolCallResponse { ctx, .. }
            | Event::StreamStarted { ctx, .. }
            | Event::AgentChoice { ctx, .. }
            | Event::AgentChoiceReasoning { ctx, .. }
            | Event::Warning { ctx, .. }
            | Event::ModelFallback { ctx, .. }
            | Event::TokenUsage { ctx, .. }
            | Event::SessionCompaction { ctx, .. }
            | Event::SessionSummary { ctx, .. }
            | Event::StreamStopped { ctx, .. }
            | Event::AgentInfo { ctx, .. }
            | Event::TeamInfo { ctx, .. }
            | Event::AgentSwitching { ctx, .. }
            | Event::ToolsetInfo { ctx, .. }
            | Event::HookBlocked { ctx, .. }
            | Event::MessageAdded { ctx, .. }
            | Event::AgentChoiceReasoningReset { ctx, .. }
            | Event::AgentRoute { ctx, .. }
            | Event::Authorization { ctx, .. }
            | Event::BackgroundAgentStatus { ctx, .. }
            | Event::BudgetExceeded { ctx, .. }
            | Event::BudgetUsage { ctx, .. }
            | Event::ElicitationClosed { ctx, .. }
            | Event::ElicitationRequest { ctx, .. }
            | Event::EvaluationUsage { ctx, .. }
            | Event::HookStarted { ctx, .. }
            | Event::HookFinished { ctx, .. }
            | Event::McpApp { ctx, .. }
            | Event::McpAppResult { ctx, .. }
            | Event::McpInitStarted { ctx, .. }
            | Event::McpInitFinished { ctx, .. }
            | Event::PlanChanged { ctx, .. }
            | Event::RagIndexingStarted { ctx, .. }
            | Event::RagIndexingProgress { ctx, .. }
            | Event::RagIndexingCompleted { ctx, .. }
            | Event::RoutingDecision { ctx, .. }
            | Event::Paused { ctx, .. }
            | Event::SessionRecovered { ctx, .. }
            | Event::SessionTitle { ctx, .. }
            | Event::ShellOutput { ctx, .. }
            | Event::SubSessionCompleted { ctx, .. } => &ctx.agent_name,
        }
    }

    /// Go `SessionScoped.GetSessionID`: the session an event concerns; ""
    /// for untagged events, which consumers treat as root-scoped.
    pub fn get_session_id(&self) -> &str {
        match self {
            Event::UserMessage { session_id, .. }
            | Event::StreamStarted { session_id, .. }
            | Event::AgentChoice { session_id, .. }
            | Event::AgentChoiceReasoning { session_id, .. }
            | Event::Error { session_id, .. }
            | Event::Warning { session_id, .. }
            | Event::TokenUsage { session_id, .. }
            | Event::SessionCompaction { session_id, .. }
            | Event::SessionSummary { session_id, .. }
            | Event::StreamStopped { session_id, .. }
            | Event::AgentInfo { session_id, .. }
            | Event::MessageAdded { session_id, .. }
            | Event::AgentChoiceReasoningReset { session_id, .. }
            | Event::AgentRoute { session_id, .. }
            | Event::BackgroundAgentStatus { session_id, .. }
            | Event::BudgetExceeded { session_id, .. }
            | Event::BudgetUsage { session_id, .. }
            | Event::ElicitationClosed { session_id, .. }
            | Event::EvaluationUsage { session_id, .. }
            | Event::HookStarted { session_id, .. }
            | Event::HookFinished { session_id, .. }
            | Event::RoutingDecision { session_id, .. }
            | Event::Paused { session_id, .. }
            | Event::SessionRecovered { session_id, .. }
            | Event::SessionTitle { session_id, .. } => session_id,
            Event::SubSessionCompleted {
                parent_session_id, ..
            } => parent_session_id,
            _ => "",
        }
    }

    /// The wire `type` tag.
    pub fn kind(&self) -> &'static str {
        match self {
            Event::UserMessage { .. } => "user_message",
            Event::PartialToolCall { .. } => "partial_tool_call",
            Event::ToolCallsRetracted { .. } => "tool_calls_retracted",
            Event::ToolCall { .. } => "tool_call",
            Event::ToolCallConfirmation { .. } => "tool_call_confirmation",
            Event::ToolCallOutput { .. } => "tool_call_output",
            Event::ToolCallResponse { .. } => "tool_call_response",
            Event::StreamStarted { .. } => "stream_started",
            Event::AgentChoice { .. } => "agent_choice",
            Event::AgentChoiceReasoning { .. } => "agent_choice_reasoning",
            Event::Error { .. } => "error",
            Event::Warning { .. } => "warning",
            Event::ModelFallback { .. } => "model_fallback",
            Event::TokenUsage { .. } => "token_usage",
            Event::SessionCompaction { .. } => "session_compaction",
            Event::SessionSummary { .. } => "session_summary",
            Event::StreamStopped { .. } => "stream_stopped",
            Event::MaxIterationsReached { .. } => "max_iterations_reached",
            Event::AgentInfo { .. } => "agent_info",
            Event::TeamInfo { .. } => "team_info",
            Event::AgentSwitching { .. } => "agent_switching",
            Event::ToolsetInfo { .. } => "toolset_info",
            Event::HookBlocked { .. } => "hook_blocked",
            Event::MessageAdded { .. } => "message_added",
            Event::SubSessionCompleted { .. } => "sub_session_completed",
            Event::AgentChoiceReasoningReset { .. } => "agent_choice_reasoning_reset",
            Event::AgentRoute { .. } => "agent_route",
            Event::Authorization { .. } => "authorization_event",
            Event::BackgroundAgentStatus { .. } => "background_agent_status",
            Event::BudgetExceeded { .. } => "budget_exceeded",
            Event::BudgetUsage { .. } => "budget_usage",
            Event::ElicitationClosed { .. } => "elicitation_closed",
            Event::ElicitationRequest { .. } => "elicitation_request",
            Event::EvaluationUsage { .. } => "evaluation_usage",
            Event::HookStarted { .. } => "hook_started",
            Event::HookFinished { .. } => "hook_finished",
            Event::McpApp { .. } => "mcp_app",
            Event::McpAppResult { .. } => "mcp_app_result",
            Event::McpInitStarted { .. } => "mcp_init_started",
            Event::McpInitFinished { .. } => "mcp_init_finished",
            Event::PlanChanged { .. } => "plan_changed",
            Event::RagIndexingStarted { .. } => "rag_indexing_started",
            Event::RagIndexingProgress { .. } => "rag_indexing_progress",
            Event::RagIndexingCompleted { .. } => "rag_indexing_completed",
            Event::RoutingDecision { .. } => "routing_decision",
            Event::Paused { .. } => "runtime_paused",
            Event::SessionRecovered { .. } => "session_recovered",
            Event::SessionTitle { .. } => "session_title",
            Event::ShellOutput { .. } => "shell",
        }
    }

    // --- Go constructor functions ---------------------------------------

    pub fn user_message(
        message: &str,
        session_id: &str,
        multi_content: Vec<MessagePart>,
        pos: i64,
    ) -> Self {
        Event::UserMessage {
            ctx: AgentContext::new(""),
            message_id: String::new(),
            message: message.into(),
            multi_content,
            session_id: session_id.into(),
            session_position: pos,
        }
    }
    pub fn partial_tool_call(tool_call: ToolCall, def: Tool, agent: &str) -> Self {
        let tool_definition = (!def.name.is_empty()).then_some(def);
        Event::PartialToolCall {
            ctx: AgentContext::new(agent),
            tool_call,
            tool_definition,
        }
    }
    pub fn tool_calls_retracted(ids: Vec<String>, agent: &str) -> Self {
        Event::ToolCallsRetracted {
            ctx: AgentContext::new(agent),
            tool_call_ids: ids,
        }
    }
    pub fn tool_call(tool_call: ToolCall, tool_definition: Tool, agent: &str) -> Self {
        Event::ToolCall {
            ctx: AgentContext::new(agent),
            tool_call,
            tool_definition,
        }
    }
    pub fn tool_call_confirmation(tool_call: ToolCall, tool_definition: Tool, agent: &str) -> Self {
        Event::ToolCallConfirmation {
            ctx: AgentContext::new(agent),
            tool_call,
            tool_definition,
            metadata: BTreeMap::new(),
        }
    }
    pub fn tool_call_response(
        id: &str,
        def: Tool,
        result: Option<ToolCallResult>,
        response: &str,
        agent: &str,
    ) -> Self {
        Event::ToolCallResponse {
            ctx: AgentContext::new(agent),
            tool_call_id: id.into(),
            tool_definition: def,
            response: response.into(),
            result,
        }
    }
    pub fn stream_started(session_id: &str, agent: &str) -> Self {
        Event::StreamStarted {
            ctx: AgentContext::new(agent),
            session_id: session_id.into(),
        }
    }
    /// Go `BudgetUsage` (event.go:929): one reading per active budget,
    /// run-wide first then named budgets alphabetically.
    pub fn budget_usage(session_id: &str, agent: &str, snaps: &[NamedBudgetSnapshot]) -> Self {
        let budgets = snaps
            .iter()
            .map(|ns| {
                let s = &ns.snapshot;
                BudgetStatus {
                    name: ns.name.clone(),
                    cost: s.cost,
                    max_cost: s.max_cost,
                    tokens: s.tokens,
                    max_tokens: s.max_tokens,
                    elapsed_seconds: s.elapsed.as_secs_f64(),
                    max_time_seconds: s.max_time.as_secs_f64(),
                    unpriced: s.unpriced,
                    per_agent: s
                        .per_agent
                        .iter()
                        .map(|a| AgentBudgetUsage {
                            agent_name: a.agent_name.clone(),
                            cost: a.cost,
                            tokens: a.tokens,
                            active_seconds: a.active.as_secs_f64(),
                        })
                        .collect(),
                }
            })
            .collect();
        Event::BudgetUsage {
            ctx: AgentContext::new(agent),
            session_id: session_id.into(),
            budgets,
        }
    }

    /// Go `BudgetExceeded` (event.go:1018): only the safe fields of
    /// `stop_message` (role, content, creation time) are copied onto the
    /// wire, so a caller cannot leak the other chat.Message fields. A nil
    /// stop message omits `stop_message` entirely.
    pub fn budget_exceeded(
        session_id: &str,
        agent: &str,
        breach: &BudgetBreach,
        stop_message: Option<&ChatMessage>,
    ) -> Self {
        let stop = stop_message.map(|m| BudgetStopMessage {
            agent_name: agent.into(),
            message: BudgetStopChatMessage {
                role: m.role,
                content: m.content.clone(),
                created_at: m.created_at.clone(),
            },
        });
        Event::BudgetExceeded {
            ctx: AgentContext::new(agent),
            session_id: session_id.into(),
            budget: breach.budget.clone(),
            limit: breach.limit.as_str().into(),
            used: breach.used.clone(),
            max: breach.max.clone(),
            config_path: breach.config_path(),
            message: breach.message(),
            stop_message: stop,
        }
    }

    pub fn agent_choice(agent: &str, session_id: &str, content: &str, message_id: &str) -> Self {
        Event::AgentChoice {
            ctx: AgentContext::new(agent),
            content: content.into(),
            session_id: session_id.into(),
            message_id: message_id.into(),
        }
    }
    pub fn agent_choice_reasoning(
        agent: &str,
        session_id: &str,
        content: &str,
        message_id: &str,
    ) -> Self {
        Event::AgentChoiceReasoning {
            ctx: AgentContext::new(agent),
            content: content.into(),
            session_id: session_id.into(),
            message_id: message_id.into(),
        }
    }
    /// Go `Error`.
    pub fn error(msg: &str) -> Self {
        Self::error_for_session("", "", msg)
    }
    /// Go `ErrorWithCode`.
    pub fn error_with_code(code: &str, msg: &str) -> Self {
        Self::error_for_session("", code, msg)
    }
    /// Go `ErrorWithCodeForSession` (Go `ErrorForSession` passes "" as code).
    pub fn error_with_code_for_session(session_id: &str, code: &str, msg: &str) -> Self {
        Self::error_for_session(session_id, code, msg)
    }
    /// Go `ShellOutput`: a one-shot, finished shell output.
    pub fn shell_output(output: &str) -> Self {
        Self::shell_event("", "", output, "", true)
    }
    /// Go `ShellCommandStarted`.
    pub fn shell_command_started(id: &str, command: &str) -> Self {
        Self::shell_event(id, command, "", "", false)
    }
    /// Go `ShellCommandOutput`: an incremental output chunk.
    pub fn shell_command_output(id: &str, output: &str) -> Self {
        Self::shell_event(id, "", output, "", false)
    }
    /// Go `ShellCommandFinished`: `err` becomes the event's error text.
    pub fn shell_command_finished(
        id: &str,
        command: &str,
        output: &str,
        err: Option<&str>,
    ) -> Self {
        Self::shell_event(id, command, output, err.unwrap_or_default(), true)
    }
    fn shell_event(id: &str, command: &str, output: &str, error: &str, done: bool) -> Self {
        Event::ShellOutput {
            ctx: AgentContext::new(""),
            command_id: id.into(),
            command: command.into(),
            output: output.into(),
            error: error.into(),
            done,
        }
    }
    /// Go `WarningForSession`: tags a sub-session's warning with its session.
    pub fn warning_for_session(session_id: &str, message: &str, agent: &str) -> Self {
        Event::Warning {
            ctx: AgentContext::new(agent),
            message: message.into(),
            session_id: session_id.into(),
        }
    }
    /// Go `SessionCompactionCompleted`: the terminal counterpart of a
    /// "started" compaction event, carrying the outcome.
    pub fn session_compaction_completed(session_id: &str, outcome: &str, agent: &str) -> Self {
        Self::session_compaction(session_id, "completed", outcome, agent)
    }
    /// Go `SessionTitle`.
    pub fn session_title(session_id: &str, title: &str) -> Self {
        Self::session_title_versioned(session_id, title, 0, "")
    }
    /// Go `SessionTitleVersioned`: carries the title version and provenance
    /// so consumers drop stale automatic titles.
    pub fn session_title_versioned(
        session_id: &str,
        title: &str,
        version: i64,
        source: &str,
    ) -> Self {
        Event::SessionTitle {
            ctx: AgentContext::new(""),
            session_id: session_id.into(),
            title: title.into(),
            version,
            source: source.into(),
        }
    }
    /// Go `userMessageEvent`: a user-message event carrying the chat message ID.
    pub fn user_message_event(
        msg: &ruagent_core::chat::Message,
        session_id: &str,
        position: i64,
    ) -> Self {
        let mut e = Self::user_message(
            &msg.content,
            session_id,
            msg.multi_content.clone(),
            position,
        );
        if let Event::UserMessage { message_id, .. } = &mut e {
            message_id.clone_from(&msg.message_id);
        }
        e
    }
    /// Go `UserMessageEvent.sessionMessage`: the message a user-message
    /// event announces, as the session store keeps it; `None` for other
    /// events.
    pub fn session_message(&self) -> Option<crate::session::Message> {
        let Event::UserMessage {
            message_id,
            message,
            multi_content,
            ..
        } = self
        else {
            return None;
        };
        let mut msg = crate::session::Message::user(message.clone());
        msg.message.multi_content = multi_content.clone();
        msg.message.message_id = message_id.clone();
        Some(msg)
    }
    pub fn error_for_session(session_id: &str, code: &str, msg: &str) -> Self {
        Event::Error {
            session_id: session_id.into(),
            error: msg.into(),
            code: code.into(),
        }
    }
    pub fn warning(message: &str, agent: &str) -> Self {
        Event::Warning {
            ctx: AgentContext::new(agent),
            message: message.into(),
            session_id: String::new(),
        }
    }
    pub fn model_fallback(
        agent: &str,
        failed: &str,
        fallback: &str,
        reason: &str,
        attempt: i32,
        max: i32,
    ) -> Self {
        Event::ModelFallback {
            ctx: AgentContext::new(agent),
            failed_model: failed.into(),
            fallback_model: fallback.into(),
            reason: reason.into(),
            attempt,
            max_attempts: max,
        }
    }
    /// Go `NewTokenUsageEvent`.
    pub fn token_usage(session_id: &str, agent: &str, usage: Usage) -> Self {
        Event::TokenUsage {
            ctx: AgentContext::new(agent),
            session_id: session_id.into(),
            usage,
            assistant_message_empty: false,
        }
    }
    /// Go `EvaluationUsageEvent` (evaluator_usage.go:118).
    pub fn evaluation_usage(
        session_id: &str,
        agent: &str,
        evaluation: session::Evaluation,
    ) -> Self {
        Event::EvaluationUsage {
            ctx: AgentContext::new(agent),
            session_id: session_id.into(),
            evaluation,
        }
    }
    pub fn session_compaction(session_id: &str, status: &str, outcome: &str, agent: &str) -> Self {
        Event::SessionCompaction {
            ctx: AgentContext::new(agent),
            session_id: session_id.into(),
            status: status.into(),
            outcome: outcome.into(),
        }
    }
    pub fn session_summary(
        session_id: &str,
        summary: &str,
        agent: &str,
        first_kept_entry: usize,
    ) -> Self {
        Event::SessionSummary {
            ctx: AgentContext::new(agent),
            session_id: session_id.into(),
            summary: summary.into(),
            first_kept_entry,
            cost: 0.0,
            model: String::new(),
            usage: None,
        }
    }
    pub fn stream_stopped(
        session_id: &str,
        agent: &str,
        reason: &str,
        finish_reason: Option<FinishReason>,
    ) -> Self {
        Event::StreamStopped {
            ctx: AgentContext::new(agent),
            stream_id: String::new(),
            session_id: session_id.into(),
            reason: reason.into(),
            finish_reason,
        }
    }
    pub fn max_iterations_reached(n: i32) -> Self {
        Event::MaxIterationsReached { max_iterations: n }
    }
    pub fn agent_info(
        agent: &str,
        model: &str,
        description: &str,
        welcome: &str,
        context_limit: i64,
    ) -> Self {
        Event::AgentInfo {
            ctx: AgentContext::new(agent),
            session_id: String::new(),
            model: model.into(),
            description: description.into(),
            welcome_message: welcome.into(),
            context_limit,
        }
    }
    pub fn team_info(agents: Vec<AgentDetails>, current: &str) -> Self {
        Event::TeamInfo {
            ctx: AgentContext::new(current),
            available_agents: agents,
            current_agent: current.into(),
        }
    }
    pub fn agent_switching(switching: bool, from: &str, to: &str) -> Self {
        let name = if to.is_empty() { from } else { to };
        Event::AgentSwitching {
            ctx: AgentContext::new(name),
            switching,
            from_agent: from.into(),
            to_agent: to.into(),
        }
    }
    pub fn toolset_info(n: usize, loading: bool, agent: &str) -> Self {
        Event::ToolsetInfo {
            ctx: AgentContext::new(agent),
            available_tools: n,
            loading,
        }
    }
    pub fn hook_blocked(tool_call: ToolCall, def: Tool, message: &str, agent: &str) -> Self {
        Event::HookBlocked {
            ctx: AgentContext::new(agent),
            tool_call,
            tool_definition: def,
            message: message.into(),
        }
    }
    pub fn message_added(session_id: &str, msg: &session::Message, agent: &str) -> Self {
        let assistant =
            !msg.implicit && msg.message.role == ruagent_core::chat::MessageRole::Assistant;
        Event::MessageAdded {
            ctx: AgentContext::new(agent),
            session_id: session_id.into(),
            assistant_message_empty: assistant && msg.message.content.trim().is_empty(),
            has_tool_calls: assistant
                && (!msg.message.tool_calls.is_empty() || msg.message.function_call.is_some()),
            message: Box::new(Some(msg.clone())),
        }
    }
}

/// Go `EventSink`: non-blocking emit into the run's channel.
#[derive(Clone)]
pub struct EventSink {
    tx: mpsc::UnboundedSender<Event>,
}

impl EventSink {
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx }, rx)
    }

    /// Go `NewChannelSink`: bridges a caller-created event channel.
    pub fn new_channel_sink(tx: mpsc::UnboundedSender<Event>) -> Self {
        Self { tx }
    }

    /// Go `nonBlocking`: a sink safe for long-lived tasks that may outlive
    /// the consumer. The channel is unbounded, so every sink already never
    /// blocks and drops events once the receiver is gone.
    pub fn non_blocking(&self) -> Self {
        self.clone()
    }

    /// Dropped receivers are ignored: the consumer went away.
    pub fn emit(&self, e: Event) {
        let _ = self.tx.send(e);
    }

    /// The underlying sender (the elicitation bridge's stream slot).
    pub(crate) fn sender(&self) -> mpsc::UnboundedSender<Event> {
        self.tx.clone()
    }
}

/// Every wire `type` tag, mirroring `pkg/runtime/event_registry.go`.
pub const EVENT_TYPES: &[&str] = &[
    "agent_choice",
    "agent_choice_reasoning",
    "agent_choice_reasoning_reset",
    "agent_info",
    "agent_route",
    "agent_switching",
    "authorization_event",
    "background_agent_status",
    "budget_exceeded",
    "budget_usage",
    "elicitation_closed",
    "elicitation_request",
    "error",
    "evaluation_usage",
    "hook_blocked",
    "hook_finished",
    "hook_started",
    "max_iterations_reached",
    "mcp_app",
    "mcp_app_result",
    "mcp_init_finished",
    "mcp_init_started",
    "message_added",
    "model_fallback",
    "partial_tool_call",
    "plan_changed",
    "rag_indexing_completed",
    "rag_indexing_progress",
    "rag_indexing_started",
    "routing_decision",
    "runtime_paused",
    "session_compaction",
    "session_recovered",
    "session_summary",
    "session_title",
    "shell",
    "stream_started",
    "stream_stopped",
    "sub_session_completed",
    "team_info",
    "token_usage",
    "tool_call",
    "tool_call_confirmation",
    "tool_call_output",
    "tool_call_response",
    "tool_calls_retracted",
    "toolset_info",
    "user_message",
    "warning",
];

/// Go `EventTypes`: a copy of the registry of wire `type` tags.
pub fn event_types() -> Vec<&'static str> {
    EVENT_TYPES.to_vec()
}

/// Go `NewEvent`: decodes `payload` as the event registered under
/// `event_type`; `None` for unregistered tags. Go returns a zero value to
/// decode into, Rust decodes in one step (the tag is forced to
/// `event_type`).
pub fn new_event(
    event_type: &str,
    payload: &serde_json::Value,
) -> Option<serde_json::Result<Event>> {
    if !EVENT_TYPES.contains(&event_type) {
        return None;
    }
    let mut v = match payload {
        serde_json::Value::Object(m) => m.clone(),
        _ => serde_json::Map::new(),
    };
    v.insert("type".into(), serde_json::Value::String(event_type.into()));
    Some(serde_json::from_value(serde_json::Value::Object(v)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_registry_type_deserializes() {
        for t in EVENT_TYPES {
            let mut v = serde_json::json!({"type": t, "timestamp": "2026-01-01T00:00:00Z"});
            // Fill required fields with zero values by trying progressively.
            let e = loop {
                match serde_json::from_value::<Event>(v.clone()) {
                    Ok(e) => break e,
                    Err(err) => {
                        let msg = err.to_string();
                        let field = msg
                            .split('`')
                            .nth(1)
                            .unwrap_or_else(|| panic!("{t}: {msg}"))
                            .to_string();
                        assert!(msg.contains("missing field"), "{t}: {msg}");
                        v[field.as_str()] = zero_for(&field);
                    }
                }
            };
            assert_eq!(e.kind(), *t);
            assert_eq!(serde_json::to_value(&e).unwrap()["type"], *t);
        }
    }

    fn zero_for(field: &str) -> serde_json::Value {
        match field {
            "running" | "allowed" | "loading" | "switching" => serde_json::json!(false),
            "duration_ms" | "current" | "total" | "max_iterations" | "available_tools"
            | "session_position" | "attempt" | "max_attempts" => {
                serde_json::json!(0)
            }
            "arguments" => serde_json::json!({}),
            "available_agents" | "tool_call_ids" => serde_json::json!([]),
            "tool_call" => serde_json::json!({"id": "", "function": {"name": "", "arguments": ""}}),
            "tool_definition" => serde_json::json!({"name": ""}),
            "usage" => {
                serde_json::json!({"input_tokens":0,"output_tokens":0,"context_length":0,"context_limit":0,"cost":0.0})
            }
            "sub_session" => serde_json::to_value(crate::session::Session::new()).unwrap(),
            // Non-optional struct payloads need a real zero value; the
            // Option-typed ones below deserialize from null.
            "evaluation" => serde_json::to_value(crate::session::Evaluation::default()).unwrap(),
            "tool" | "result" | "decision" => serde_json::Value::Null,
            _ => serde_json::json!(""),
        }
    }

    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn json_type_tags_and_fields_match_go() {
        let v = serde_json::to_value(Event::stream_started("s1", "root")).unwrap();
        assert_eq!(v["type"], "stream_started");
        assert_eq!(v["session_id"], "s1");
        assert_eq!(v["agent_name"], "root");
        assert!(v.get("timestamp").is_some());

        let v = serde_json::to_value(Event::error_for_session("", "model_error", "boom")).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"type":"error","error":"boom","code":"model_error"})
        );

        let v = serde_json::to_value(Event::max_iterations_reached(3)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"type":"max_iterations_reached","max_iterations":3})
        );
    }

    #[test]
    fn partial_tool_call_omits_unnamed_definition() {
        let e = Event::partial_tool_call(ToolCall::function("c", "t", ""), Tool::default(), "a");
        let v = serde_json::to_value(&e).unwrap();
        assert!(v.get("tool_definition").is_none());
    }

    #[test]
    fn message_added_flags_and_skips_message() {
        let m = session::Message::agent("root", ruagent_core::chat::Message::assistant("  "));
        let v = serde_json::to_value(Event::message_added("s", &m, "root")).unwrap();
        assert_eq!(v["assistant_message_empty"], true);
        assert!(v.get("message").is_none());
    }

    #[test]
    fn event_roundtrips_and_equality_ignores_timestamp() {
        let a = Event::agent_choice("root", "s", "hi", "m1");
        let b: Event = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(a, b);
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert_eq!(a, Event::agent_choice("root", "s", "hi", "m1"));
        assert_eq!(a.kind(), "agent_choice");
        assert_eq!(a.agent_name(), "root");
    }

    #[test]
    fn message_usage_uses_go_untagged_names() {
        let mu = MessageUsage {
            usage: ChatUsage {
                input_tokens: 3,
                ..Default::default()
            },
            cost: 0.5,
            model: "p/m".into(),
            finish_reason: Some(FinishReason::Stop),
        };
        let v = serde_json::to_value(mu).unwrap();
        assert_eq!(
            (
                v["Cost"].as_f64(),
                v["Model"].as_str(),
                v["input_tokens"].as_i64()
            ),
            (Some(0.5), Some("p/m"), Some(3))
        );
    }

    #[test]
    fn sink_ignores_closed_receiver() {
        let (sink, rx) = EventSink::channel();
        drop(rx);
        sink.emit(Event::warning("x", "a"));
    }
}
