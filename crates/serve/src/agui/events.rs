//! Port of the AG-UI Go SDK wire types the server emits, from
//! `ag-ui/sdks/community/go/pkg/core/events`. The SDK is a dependency of the
//! Go server; here the handful of types the translator and server touch are
//! ported as serde structs with the SDK's exact JSON field names, so the wire
//! stays identical.
//!
//! Ported so far (more arrive with the modules that need them):
//! - [`TokenUsage`] (SDK `events/token_usage.go`).
//! - [`StateSnapshotEvent`], [`StateDeltaEvent`], [`JsonPatchOperation`]
//!   (SDK `events/state_events.go`).
//! - [`Interrupt`] (SDK `core/types`).
//! - The run/message/reasoning/tool/custom/step event set the translator
//!   emits (SDK `events/{run,message,reasoning,tool,custom}_events.go`):
//!   [`RunStartedEvent`] … [`StepFinishedEvent`].
//!
//! Deviation: the SDK's embedded `BaseEvent` also carries `timestamp`,
//! `rawEvent` and `metadata`; the server never sets them, so the ported
//! structs omit those three keys (the wire is identical for every event the
//! server produces).

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// SDK `events.EventTypeStateSnapshot`.
pub const EVENT_TYPE_STATE_SNAPSHOT: &str = "STATE_SNAPSHOT";
/// SDK `events.EventTypeStateDelta`.
pub const EVENT_TYPE_STATE_DELTA: &str = "STATE_DELTA";

/// SDK `events.JSONPatchOperation`: one RFC 6902 operation as the wire
/// carries it. `value` and `from` are omitted when unset, as the SDK's
/// `omitempty` does; the value is the raw encoded JSON so its text, and a
/// number's text especially, stays exact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonPatchOperation {
    /// "add", "remove", "replace", "move", "copy" or "test".
    pub op: String,
    /// JSON Pointer path of the target.
    pub path: String,
    /// Value for add, replace and test.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Box<RawValue>>,
    /// Source path for move and copy.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
}

// `RawValue` has no `PartialEq`; compare the encoded text, which is exact.
impl PartialEq for JsonPatchOperation {
    fn eq(&self, other: &Self) -> bool {
        self.op == other.op
            && self.path == other.path
            && match (&self.value, &other.value) {
                (None, None) => true,
                (Some(a), Some(b)) => a.get() == b.get(),
                _ => false,
            }
            && self.from == other.from
    }
}

/// SDK `events.StateSnapshotEvent`: a complete snapshot of the state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateSnapshotEvent {
    #[serde(rename = "type")]
    pub kind: String,
    /// The encoded state; a raw JSON value.
    pub snapshot: Box<RawValue>,
}

// `RawValue` has no `PartialEq`; compare the encoded text, which is exact.
impl PartialEq for StateSnapshotEvent {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.snapshot.get() == other.snapshot.get()
    }
}

/// SDK `events.StateDeltaEvent`: incremental state changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateDeltaEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub delta: Vec<JsonPatchOperation>,
}

/// An event the server sends; the variants serialize as the SDK carries
/// each, its own `type` discriminator included (untagged, so no wrapper).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Event {
    StateSnapshot(StateSnapshotEvent),
    StateDelta(StateDeltaEvent),
    RunStarted(crate::agui::version::RunStartedEvent),
    RunFinished(RunFinishedEvent),
    RunError(RunErrorEvent),
    StepStarted(StepStartedEvent),
    StepFinished(StepFinishedEvent),
    TextMessageStart(TextMessageStartEvent),
    TextMessageContent(TextMessageContentEvent),
    TextMessageEnd(TextMessageEndEvent),
    ReasoningStart(ReasoningStartEvent),
    ReasoningMessageStart(ReasoningMessageStartEvent),
    ReasoningMessageContent(ReasoningMessageContentEvent),
    ReasoningMessageEnd(ReasoningMessageEndEvent),
    ReasoningEnd(ReasoningEndEvent),
    ToolCallStart(ToolCallStartEvent),
    ToolCallArgs(ToolCallArgsEvent),
    ToolCallEnd(ToolCallEndEvent),
    ToolCallResult(ToolCallResultEvent),
    Custom(CustomEvent),
}

impl Event {
    /// SDK `Event.Type()`: the wire discriminator of the variant.
    pub fn kind(&self) -> &'static str {
        match self {
            Event::StateSnapshot(_) => EVENT_TYPE_STATE_SNAPSHOT,
            Event::StateDelta(_) => EVENT_TYPE_STATE_DELTA,
            Event::RunStarted(_) => EVENT_TYPE_RUN_STARTED,
            Event::RunFinished(_) => EVENT_TYPE_RUN_FINISHED,
            Event::RunError(_) => EVENT_TYPE_RUN_ERROR,
            Event::StepStarted(_) => EVENT_TYPE_STEP_STARTED,
            Event::StepFinished(_) => EVENT_TYPE_STEP_FINISHED,
            Event::TextMessageStart(_) => EVENT_TYPE_TEXT_MESSAGE_START,
            Event::TextMessageContent(_) => EVENT_TYPE_TEXT_MESSAGE_CONTENT,
            Event::TextMessageEnd(_) => EVENT_TYPE_TEXT_MESSAGE_END,
            Event::ReasoningStart(_) => EVENT_TYPE_REASONING_START,
            Event::ReasoningMessageStart(_) => EVENT_TYPE_REASONING_MESSAGE_START,
            Event::ReasoningMessageContent(_) => EVENT_TYPE_REASONING_MESSAGE_CONTENT,
            Event::ReasoningMessageEnd(_) => EVENT_TYPE_REASONING_MESSAGE_END,
            Event::ReasoningEnd(_) => EVENT_TYPE_REASONING_END,
            Event::ToolCallStart(_) => EVENT_TYPE_TOOL_CALL_START,
            Event::ToolCallArgs(_) => EVENT_TYPE_TOOL_CALL_ARGS,
            Event::ToolCallEnd(_) => EVENT_TYPE_TOOL_CALL_END,
            Event::ToolCallResult(_) => EVENT_TYPE_TOOL_CALL_RESULT,
            Event::Custom(_) => EVENT_TYPE_CUSTOM,
        }
    }
}

impl StateSnapshotEvent {
    /// SDK `NewStateSnapshotEvent`.
    pub fn new(snapshot: impl Into<Box<RawValue>>) -> Self {
        Self {
            kind: EVENT_TYPE_STATE_SNAPSHOT.into(),
            snapshot: snapshot.into(),
        }
    }

    /// SDK `StateSnapshotEvent.Validate`. The Rust type makes the snapshot
    /// always present, so only the empty encoding the SDK would also refuse
    /// is checked; a null snapshot is valid, as in Go.
    pub fn validate(&self) -> Result<(), String> {
        if self.snapshot.get().is_empty() {
            return Err("StateSnapshotEvent validation failed: snapshot field is required".into());
        }
        Ok(())
    }
}

impl StateDeltaEvent {
    /// SDK `NewStateDeltaEvent`.
    pub fn new(delta: Vec<JsonPatchOperation>) -> Self {
        Self {
            kind: EVENT_TYPE_STATE_DELTA.into(),
            delta,
        }
    }

    /// SDK `StateDeltaEvent.Validate`: at least one operation, each valid.
    pub fn validate(&self) -> Result<(), String> {
        if self.delta.is_empty() {
            return Err(
                "StateDeltaEvent validation failed: delta field must contain at least one operation"
                    .into(),
            );
        }
        for (i, op) in self.delta.iter().enumerate() {
            op.validate().map_err(|e| {
                format!("StateDeltaEvent validation failed: invalid operation at index {i}: {e}")
            })?;
        }
        Ok(())
    }
}

impl JsonPatchOperation {
    /// SDK `validateJSONPatchOperation`.
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(
            self.op.as_str(),
            "add" | "remove" | "replace" | "move" | "copy" | "test"
        ) {
            return Err(format!(
                "op field must be one of: add, remove, replace, move, copy, test, got: {}",
                self.op
            ));
        }
        if self.path.is_empty() {
            return Err("path field is required".into());
        }
        if matches!(self.op.as_str(), "add" | "replace" | "test") && self.value.is_none() {
            return Err(format!("value field is required for {} operation", self.op));
        }
        if matches!(self.op.as_str(), "move" | "copy") && self.from.is_empty() {
            return Err(format!("from field is required for {} operation", self.op));
        }
        Ok(())
    }
}

/// SDK `events.TokenUsage`: a numeric-only, per-(provider, model) token usage
/// summary. Deliberately carries no content-bearing or identifying fields —
/// usage feeds anonymous telemetry. Counts are options because zero is
/// meaningful data: a call that produced no output tokens is not the same as
/// a call that did not report the figure (Go `*int64`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TokenUsage {
    /// The model provider label (e.g. "openai", "google").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// The model label (e.g. "gemini-3.5-flash").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// The number of tokens in the prompt.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "inputTokens"
    )]
    pub input_tokens: Option<i64>,
    /// The number of tokens in the completion.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "outputTokens"
    )]
    pub output_tokens: Option<i64>,
    /// The total across input and output.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "totalTokens"
    )]
    pub total_tokens: Option<i64>,
    /// The number of tokens spent on reasoning.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "reasoningTokens"
    )]
    pub reasoning_tokens: Option<i64>,
    /// The number of prompt tokens served from cache.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "cachedInputTokens"
    )]
    pub cached_input_tokens: Option<i64>,
    /// The number of prompt tokens written to the cache, a part of
    /// inputTokens like cachedInputTokens.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "cacheWriteInputTokens"
    )]
    pub cache_write_input_tokens: Option<i64>,
}

impl TokenUsage {
    /// SDK `TokenUsage.Validate`: the peer SDKs constrain every count to a
    /// non-negative integer, and the SDK refuses a negative at the source
    /// rather than at the receiver.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("inputTokens", self.input_tokens),
            ("outputTokens", self.output_tokens),
            ("totalTokens", self.total_tokens),
            ("reasoningTokens", self.reasoning_tokens),
            ("cachedInputTokens", self.cached_input_tokens),
            ("cacheWriteInputTokens", self.cache_write_input_tokens),
        ] {
            if value.is_some_and(|v| v < 0) {
                return Err(format!(
                    "TokenUsage validation failed: {name} must not be negative"
                ));
            }
        }
        Ok(())
    }
}

/// SDK `events.TokenCount`: populates a count.
pub fn token_count(count: i64) -> Option<i64> {
    Some(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    // The wire names and the omit-empty shape, per the SDK's tags.
    #[test]
    fn token_usage_json_names_and_omits() {
        let u = TokenUsage {
            provider: "google".into(),
            model: "gemini-3".into(),
            input_tokens: token_count(12),
            output_tokens: token_count(0),
            total_tokens: token_count(12),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&u).unwrap(),
            json!({"provider":"google","model":"gemini-3","inputTokens":12,"outputTokens":0,"totalTokens":12})
        );
        // A zero is data and survives; an absent count does not appear.
        let bare = TokenUsage {
            model: "m".into(),
            ..Default::default()
        };
        assert_eq!(serde_json::to_value(&bare).unwrap(), json!({"model":"m"}));
        let round: TokenUsage = serde_json::from_value(serde_json::to_value(&u).unwrap()).unwrap();
        assert_eq!(round, u);
    }

    // SDK Validate: negative counts are refused.
    #[test]
    fn token_usage_validate_refuses_negative() {
        let ok = TokenUsage {
            input_tokens: token_count(0),
            ..Default::default()
        };
        assert!(ok.validate().is_ok());
        let bad = TokenUsage {
            output_tokens: token_count(-1),
            ..Default::default()
        };
        let err = bad.validate().unwrap_err();
        assert!(err.contains("outputTokens must not be negative"), "{err}");
    }
}

/// SDK `types.Interrupt`: a pause of a run waiting for the client — a tool
/// approval or an elicitation. The SDK also accepts snake_case on input; the
/// server only sends, so the camelCase names above are all this port needs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Interrupt {
    /// The unique identifier of the interrupt.
    pub id: String,
    /// The category of the interrupt (e.g. "tool_call", "input_required").
    pub reason: String,
    /// A human-readable explanation of why the agent paused.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// The tool call that triggered this interrupt, if applicable.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_call_id: String,
    /// A JSON Schema describing the expected resume payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<serde_json::Value>,
    /// An ISO 8601 timestamp after which the interrupt is no longer valid.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expires_at: String,
    /// Arbitrary metadata associated with the interrupt.
    #[serde(default, skip_serializing_if = "Interrupt::metadata_omitted")]
    pub metadata: Option<serde_json::Map<String, serde_json::Value>>,
    /// The subagent whose work raised this interrupt, when it was raised
    /// inside one; empty for a root-raised interrupt.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

impl Interrupt {
    /// The SDK's `omitempty` on a map: nil or empty is omitted.
    fn metadata_omitted(m: &Option<serde_json::Map<String, serde_json::Value>>) -> bool {
        m.as_ref().is_none_or(serde_json::Map::is_empty)
    }
}

/// SDK `events.EventTypeRunStarted` and friends: the wire discriminators of
/// the event set the translator emits.
pub const EVENT_TYPE_RUN_STARTED: &str = "RUN_STARTED";
pub const EVENT_TYPE_RUN_FINISHED: &str = "RUN_FINISHED";
pub const EVENT_TYPE_RUN_ERROR: &str = "RUN_ERROR";
pub const EVENT_TYPE_STEP_STARTED: &str = "STEP_STARTED";
pub const EVENT_TYPE_STEP_FINISHED: &str = "STEP_FINISHED";
pub const EVENT_TYPE_TEXT_MESSAGE_START: &str = "TEXT_MESSAGE_START";
pub const EVENT_TYPE_TEXT_MESSAGE_CONTENT: &str = "TEXT_MESSAGE_CONTENT";
pub const EVENT_TYPE_TEXT_MESSAGE_END: &str = "TEXT_MESSAGE_END";
pub const EVENT_TYPE_REASONING_START: &str = "REASONING_START";
pub const EVENT_TYPE_REASONING_MESSAGE_START: &str = "REASONING_MESSAGE_START";
pub const EVENT_TYPE_REASONING_MESSAGE_CONTENT: &str = "REASONING_MESSAGE_CONTENT";
pub const EVENT_TYPE_REASONING_MESSAGE_END: &str = "REASONING_MESSAGE_END";
pub const EVENT_TYPE_REASONING_END: &str = "REASONING_END";
pub const EVENT_TYPE_TOOL_CALL_START: &str = "TOOL_CALL_START";
pub const EVENT_TYPE_TOOL_CALL_ARGS: &str = "TOOL_CALL_ARGS";
pub const EVENT_TYPE_TOOL_CALL_END: &str = "TOOL_CALL_END";
pub const EVENT_TYPE_TOOL_CALL_RESULT: &str = "TOOL_CALL_RESULT";
pub const EVENT_TYPE_CUSTOM: &str = "CUSTOM";

/// SDK `events.RunStartedEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStartedEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub thread_id: String,
    pub run_id: String,
}

/// SDK `events.RunFinishedOutcomeType`.
pub const RUN_FINISHED_OUTCOME_SUCCESS: &str = "success";
pub const RUN_FINISHED_OUTCOME_INTERRUPT: &str = "interrupt";

/// SDK `events.RunFinishedOutcome`: why a run finished or paused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunFinishedOutcome {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interrupts: Vec<Interrupt>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        rename = "pendingToolCallIds"
    )]
    pub pending_tool_call_ids: Vec<String>,
}

impl RunFinishedOutcome {
    /// SDK `WithOutcome` with a success outcome naming the pending calls.
    pub fn success(pending_tool_call_ids: Vec<String>) -> Self {
        Self {
            kind: RUN_FINISHED_OUTCOME_SUCCESS.into(),
            interrupts: Vec::new(),
            pending_tool_call_ids,
        }
    }

    /// SDK `events.WithInterruptOutcome`.
    pub fn interrupt(interrupts: Vec<Interrupt>) -> Self {
        Self {
            kind: RUN_FINISHED_OUTCOME_INTERRUPT.into(),
            interrupts,
            pending_tool_call_ids: Vec::new(),
        }
    }
}

/// SDK `events.RunFinishedEvent`. `result` is the run's result payload; the
/// server sets neither it nor the outcome on a plain finish.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFinishedEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub thread_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunFinishedOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usage: Vec<TokenUsage>,
}

/// SDK `events.RunErrorEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunErrorEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usage: Vec<TokenUsage>,
}

/// SDK `events.CustomEvent`: a namespaced runtime event. `value` is required
/// on the wire, so it is written even when null (as in Go).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.TextMessageStartEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextMessageStartEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.TextMessageContentEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextMessageContentEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    pub delta: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.TextMessageEndEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextMessageEndEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ReasoningStartEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningStartEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ReasoningEndEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningEndEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ReasoningMessageStartEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningMessageStartEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ReasoningMessageContentEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningMessageContentEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    pub delta: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ReasoningMessageEndEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningMessageEndEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ToolCallStartEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallStartEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub tool_call_id: String,
    pub tool_call_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ToolCallArgsEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallArgsEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub tool_call_id: String,
    pub delta: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ToolCallEndEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallEndEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub tool_call_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.ToolCallResultEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallResultEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub message_id: String,
    pub tool_call_id: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.StepStartedEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepStartedEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub step_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

/// SDK `events.StepFinishedEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFinishedEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub step_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subagent_run_id: String,
}

impl RunStartedEvent {
    /// SDK `events.NewRunStartedEvent`.
    pub fn new(thread_id: impl Into<String>, run_id: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_RUN_STARTED.into(),
            thread_id: thread_id.into(),
            run_id: run_id.into(),
        }
    }
}

impl RunFinishedEvent {
    /// SDK `events.NewRunFinishedEventWithOptions` with no options.
    pub fn new(thread_id: impl Into<String>, run_id: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_RUN_FINISHED.into(),
            thread_id: thread_id.into(),
            run_id: run_id.into(),
            result: None,
            outcome: None,
            usage: Vec::new(),
        }
    }
}

impl RunErrorEvent {
    /// SDK `events.NewRunErrorEvent`.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_RUN_ERROR.into(),
            code: None,
            message: message.into(),
            run_id: String::new(),
            usage: Vec::new(),
        }
    }
}

impl CustomEvent {
    /// SDK `events.NewCustomEvent` with `WithValue`.
    pub fn new(name: impl Into<String>, value: serde_json::Value) -> Self {
        Self {
            kind: EVENT_TYPE_CUSTOM.into(),
            name: name.into(),
            value,
            subagent_run_id: String::new(),
        }
    }
}

impl TextMessageStartEvent {
    /// SDK `events.NewTextMessageStartEvent`.
    pub fn new(message_id: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_TEXT_MESSAGE_START.into(),
            message_id: message_id.into(),
            role: None,
            name: String::new(),
            subagent_run_id: String::new(),
        }
    }
}

impl TextMessageContentEvent {
    /// SDK `events.NewTextMessageContentEvent`.
    pub fn new(message_id: impl Into<String>, delta: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_TEXT_MESSAGE_CONTENT.into(),
            message_id: message_id.into(),
            delta: delta.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl TextMessageEndEvent {
    /// SDK `events.NewTextMessageEndEvent`.
    pub fn new(message_id: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_TEXT_MESSAGE_END.into(),
            message_id: message_id.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl ReasoningStartEvent {
    /// SDK `events.NewReasoningStartEvent`.
    pub fn new(message_id: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_REASONING_START.into(),
            message_id: message_id.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl ReasoningEndEvent {
    /// SDK `events.NewReasoningEndEvent`.
    pub fn new(message_id: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_REASONING_END.into(),
            message_id: message_id.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl ReasoningMessageStartEvent {
    /// SDK `events.NewReasoningMessageStartEvent`.
    pub fn new(message_id: impl Into<String>, role: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_REASONING_MESSAGE_START.into(),
            message_id: message_id.into(),
            role: role.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl ReasoningMessageContentEvent {
    /// SDK `events.NewReasoningMessageContentEvent`.
    pub fn new(message_id: impl Into<String>, delta: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_REASONING_MESSAGE_CONTENT.into(),
            message_id: message_id.into(),
            delta: delta.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl ReasoningMessageEndEvent {
    /// SDK `events.NewReasoningMessageEndEvent`.
    pub fn new(message_id: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_REASONING_MESSAGE_END.into(),
            message_id: message_id.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl ToolCallStartEvent {
    /// SDK `events.NewToolCallStartEvent`.
    pub fn new(tool_call_id: impl Into<String>, tool_call_name: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_TOOL_CALL_START.into(),
            tool_call_id: tool_call_id.into(),
            tool_call_name: tool_call_name.into(),
            parent_message_id: None,
            subagent_run_id: String::new(),
        }
    }
}

impl ToolCallArgsEvent {
    /// SDK `events.NewToolCallArgsEvent`.
    pub fn new(tool_call_id: impl Into<String>, delta: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_TOOL_CALL_ARGS.into(),
            tool_call_id: tool_call_id.into(),
            delta: delta.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl ToolCallEndEvent {
    /// SDK `events.NewToolCallEndEvent`.
    pub fn new(tool_call_id: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_TOOL_CALL_END.into(),
            tool_call_id: tool_call_id.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl ToolCallResultEvent {
    /// SDK `events.NewToolCallResultEvent`.
    pub fn new(
        message_id: impl Into<String>,
        tool_call_id: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            kind: EVENT_TYPE_TOOL_CALL_RESULT.into(),
            message_id: message_id.into(),
            tool_call_id: tool_call_id.into(),
            content: content.into(),
            // The SDK constructor always sets the role (Go: `role := "tool"`).
            role: Some("tool".into()),
            subagent_run_id: String::new(),
        }
    }
}

impl StepStartedEvent {
    /// SDK `events.NewStepStartedEvent`.
    pub fn new(step_name: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_STEP_STARTED.into(),
            step_name: step_name.into(),
            subagent_run_id: String::new(),
        }
    }
}

impl StepFinishedEvent {
    /// SDK `events.NewStepFinishedEvent`.
    pub fn new(step_name: impl Into<String>) -> Self {
        Self {
            kind: EVENT_TYPE_STEP_FINISHED.into(),
            step_name: step_name.into(),
            subagent_run_id: String::new(),
        }
    }
}

#[cfg(test)]
mod state_wire_tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn raw(text: &str) -> Box<RawValue> {
        serde_json::from_str(text).unwrap()
    }

    // SDK wire shapes: the type discriminator, field names and omitempty.
    #[test]
    fn interrupt_wire_camel_case_and_omits_empty() {
        let evt = Interrupt {
            id: "interrupt-1".into(),
            reason: "tool_call".into(),
            message: String::new(),
            tool_call_id: "c1".into(),
            response_schema: Some(serde_json::json!({"type": "object"})),
            expires_at: "2026-12-26T00:00:00Z".into(),
            metadata: Some(serde_json::Map::new()),
            subagent_run_id: String::new(),
        };
        let json = serde_json::to_string(&evt).unwrap();
        // Empty message and the empty metadata map are omitted, as the
        // SDK's omitempty does; the rest keep the camelCase names.
        assert_eq!(
            json,
            r#"{"id":"interrupt-1","reason":"tool_call","toolCallId":"c1","responseSchema":{"type":"object"},"expiresAt":"2026-12-26T00:00:00Z"}"#
        );
        let back: Interrupt = serde_json::from_str(&json).unwrap();
        // An omitted empty map decodes as None, as Go's nil map does; the
        // wire shape above is what the SDK peers see.
        assert_eq!(back.metadata, None);
        assert_eq!(back.id, evt.id);
        assert_eq!(back.response_schema, evt.response_schema);
    }

    // SDK wire shapes: the type discriminator, field names and omitempty.
    #[test]
    fn state_snapshot_event_wire() {
        let evt = StateSnapshotEvent::new(raw(r#"{"a":1}"#));
        let json = serde_json::to_string(&evt).unwrap();
        assert_eq!(json, r#"{"type":"STATE_SNAPSHOT","snapshot":{"a":1}}"#);
        evt.validate().unwrap();
    }

    #[test]
    fn state_delta_event_wire_omits_unset_fields() {
        let evt = StateDeltaEvent::new(vec![
            JsonPatchOperation {
                op: "add".into(),
                path: "/a".into(),
                value: Some(raw("1")),
                from: String::new(),
            },
            JsonPatchOperation {
                op: "remove".into(),
                path: "/b".into(),
                value: None,
                from: String::new(),
            },
            JsonPatchOperation {
                op: "move".into(),
                path: "/c".into(),
                value: None,
                from: "/b".into(),
            },
        ]);
        let json = serde_json::to_string(&evt).unwrap();
        assert_eq!(
            json,
            r#"{"type":"STATE_DELTA","delta":[{"op":"add","path":"/a","value":1},{"op":"remove","path":"/b"},{"op":"move","path":"/c","from":"/b"}]}"#
        );
        evt.validate().unwrap();
    }

    // Untagged enum: each variant serializes as the SDK event, no wrapper.
    #[test]
    fn event_enum_serializes_variants_untagged() {
        let snap = Event::StateSnapshot(StateSnapshotEvent::new(raw("null")));
        assert_eq!(
            serde_json::to_string(&snap).unwrap(),
            r#"{"type":"STATE_SNAPSHOT","snapshot":null}"#
        );
        let delta = Event::StateDelta(StateDeltaEvent::new(vec![JsonPatchOperation {
            op: "test".into(),
            path: "/0".into(),
            value: Some(raw("1")),
            from: String::new(),
        }]));
        assert_eq!(
            serde_json::to_string(&delta).unwrap(),
            r#"{"type":"STATE_DELTA","delta":[{"op":"test","path":"/0","value":1}]}"#
        );
    }

    // SDK Validate: an empty delta and each invalid operation are refused.
    #[test]
    fn state_delta_event_validate_refuses_invalid() {
        let empty = StateDeltaEvent::new(vec![]);
        let err = empty.validate().unwrap_err();
        assert!(
            err.contains("delta field must contain at least one operation"),
            "{err}"
        );

        let cases = [
            (
                JsonPatchOperation {
                    op: "merge".into(),
                    path: "/a".into(),
                    value: Some(raw("1")),
                    from: String::new(),
                },
                "op field must be one of",
            ),
            (
                JsonPatchOperation {
                    op: "add".into(),
                    path: String::new(),
                    value: Some(raw("1")),
                    from: String::new(),
                },
                "path field is required",
            ),
            (
                JsonPatchOperation {
                    op: "replace".into(),
                    path: "/a".into(),
                    value: None,
                    from: String::new(),
                },
                "value field is required for replace operation",
            ),
            (
                JsonPatchOperation {
                    op: "copy".into(),
                    path: "/a".into(),
                    value: None,
                    from: String::new(),
                },
                "from field is required for copy operation",
            ),
        ];
        for (op, want) in cases {
            let evt = StateDeltaEvent::new(vec![op]);
            let err = evt.validate().unwrap_err();
            assert!(
                err.contains(want) && err.contains("invalid operation at index 0"),
                "{err}"
            );
        }
    }

    // The delta round-trips through the SDK's exact JSON.
    #[test]
    fn json_patch_operation_round_trip() {
        let op = JsonPatchOperation {
            op: "add".into(),
            path: "/a".into(),
            value: Some(raw(r#"{"b":1.50}"#)),
            from: String::new(),
        };
        let json = serde_json::to_string(&op).unwrap();
        assert_eq!(json, r#"{"op":"add","path":"/a","value":{"b":1.50}}"#);
        let back: JsonPatchOperation = serde_json::from_str(&json).unwrap();
        assert_eq!(back, op);
    }
}

#[cfg(test)]
mod sdk_event_wire_tests {
    use super::*;
    use serde_json::json;

    fn raw(text: &str) -> Box<RawValue> {
        serde_json::from_str(text).unwrap()
    }

    /// The run events: discriminators, camelCase names, omitempty.
    #[test]
    fn run_event_wires() {
        let json = serde_json::to_value(RunStartedEvent::new("t1", "r1")).unwrap();
        assert_eq!(
            json,
            json!({"type": "RUN_STARTED", "threadId": "t1", "runId": "r1"})
        );

        // A plain finish carries usage only when there is any.
        let mut finished = RunFinishedEvent::new("t1", "r1");
        finished.usage = vec![TokenUsage::default()];
        let json = serde_json::to_value(&finished).unwrap();
        assert_eq!(json["type"], json!("RUN_FINISHED"));
        assert_eq!(json["threadId"], json!("t1"));
        assert!(json.get("outcome").is_none());
        assert!(json.get("result").is_none());
        assert_eq!(json["usage"].as_array().unwrap().len(), 1);

        // A success outcome names the pending calls; an interrupt outcome
        // carries the interrupts.
        let mut finished = RunFinishedEvent::new("t1", "r1");
        finished.outcome = Some(RunFinishedOutcome::success(vec!["c1".into()]));
        let json = serde_json::to_value(&finished).unwrap();
        assert_eq!(
            json["outcome"],
            json!({"type": "success", "pendingToolCallIds": ["c1"]})
        );
        let outcome = RunFinishedOutcome::interrupt(vec![Interrupt {
            id: "interrupt-1".into(),
            reason: "tool_call".into(),
            ..Interrupt::default()
        }]);
        let json = serde_json::to_value(&outcome).unwrap();
        assert_eq!(json["type"], json!("interrupt"));
        assert_eq!(json["interrupts"][0]["id"], json!("interrupt-1"));
        assert!(json.get("pendingToolCallIds").is_none());
    }

    #[test]
    fn run_error_wire_omits_an_absent_code_and_run_id() {
        let json = serde_json::to_value(RunErrorEvent::new("run failed")).unwrap();
        assert_eq!(json, json!({"type": "RUN_ERROR", "message": "run failed"}));
        let mut err = RunErrorEvent::new("canceled");
        err.code = Some("canceled".into());
        err.run_id = "r1".into();
        err.usage = vec![TokenUsage::default()];
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["code"], json!("canceled"));
        assert_eq!(json["runId"], json!("r1"));
        assert!(json["usage"].is_array());
    }

    /// The custom event writes its value even when null: peers reject a
    /// CUSTOM event with no value key (SDK `custom_events.go`).
    #[test]
    fn custom_event_always_carries_a_value() {
        let json = serde_json::to_value(CustomEvent::new(
            "docker-agent.warning",
            serde_json::Value::Null,
        ))
        .unwrap();
        assert_eq!(
            json,
            json!({"type": "CUSTOM", "name": "docker-agent.warning", "value": null})
        );
    }

    #[test]
    fn text_message_event_wires() {
        let mut start = TextMessageStartEvent::new("m1");
        start.role = Some("assistant".into());
        let json = serde_json::to_value(&start).unwrap();
        assert_eq!(
            json,
            json!({"type": "TEXT_MESSAGE_START", "messageId": "m1", "role": "assistant"})
        );
        // The name and the subagent run are omitted when unset.
        let json_no_role = serde_json::to_value(TextMessageStartEvent::new("m1")).unwrap();
        assert!(json_no_role.get("role").is_none());
        assert!(json_no_role.get("name").is_none());

        let json = serde_json::to_value(TextMessageContentEvent::new("m1", "hi")).unwrap();
        assert_eq!(
            json,
            json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "m1", "delta": "hi"})
        );
        let json = serde_json::to_value(TextMessageEndEvent::new("m1")).unwrap();
        assert_eq!(json, json!({"type": "TEXT_MESSAGE_END", "messageId": "m1"}));
    }

    #[test]
    fn reasoning_event_wires() {
        let json = serde_json::to_value(ReasoningStartEvent::new("m1")).unwrap();
        assert_eq!(json, json!({"type": "REASONING_START", "messageId": "m1"}));
        let json =
            serde_json::to_value(ReasoningMessageStartEvent::new("m1", "reasoning")).unwrap();
        assert_eq!(
            json,
            json!({"type": "REASONING_MESSAGE_START", "messageId": "m1", "role": "reasoning"})
        );
        let json = serde_json::to_value(ReasoningMessageContentEvent::new("m1", "think")).unwrap();
        assert_eq!(
            json,
            json!({"type": "REASONING_MESSAGE_CONTENT", "messageId": "m1", "delta": "think"})
        );
        let json = serde_json::to_value(ReasoningMessageEndEvent::new("m1")).unwrap();
        assert_eq!(
            json,
            json!({"type": "REASONING_MESSAGE_END", "messageId": "m1"})
        );
        let json = serde_json::to_value(ReasoningEndEvent::new("m1")).unwrap();
        assert_eq!(json, json!({"type": "REASONING_END", "messageId": "m1"}));
    }

    #[test]
    fn tool_call_event_wires() {
        let json = serde_json::to_value(ToolCallStartEvent::new("c1", "shell")).unwrap();
        assert_eq!(
            json,
            json!({"type": "TOOL_CALL_START", "toolCallId": "c1", "toolCallName": "shell"})
        );
        let json = serde_json::to_value(ToolCallArgsEvent::new("c1", "{}")).unwrap();
        assert_eq!(
            json,
            json!({"type": "TOOL_CALL_ARGS", "toolCallId": "c1", "delta": "{}"})
        );
        let json = serde_json::to_value(ToolCallEndEvent::new("c1")).unwrap();
        assert_eq!(json, json!({"type": "TOOL_CALL_END", "toolCallId": "c1"}));
        let json =
            serde_json::to_value(ToolCallResultEvent::new("c1-result", "c1", "out")).unwrap();
        assert_eq!(
            json,
            json!({"type": "TOOL_CALL_RESULT", "messageId": "c1-result", "toolCallId": "c1", "content": "out", "role": "tool"})
        );
    }

    #[test]
    fn step_event_wires() {
        let json = serde_json::to_value(StepStartedEvent::new("worker")).unwrap();
        assert_eq!(json, json!({"type": "STEP_STARTED", "stepName": "worker"}));
        let json = serde_json::to_value(StepFinishedEvent::new("worker")).unwrap();
        assert_eq!(json, json!({"type": "STEP_FINISHED", "stepName": "worker"}));
    }

    /// The untagged `Event` enum serializes each variant without a wrapper,
    /// and `kind()` reports the SDK discriminator (the translator's
    /// `delivered` checks STATE_DELTA/STATE_SNAPSHOT through it).
    #[test]
    fn event_enum_round_trips_untagged() {
        let evt = Event::TextMessageContent(TextMessageContentEvent::new("m1", "hi"));
        let json = serde_json::to_value(&evt).unwrap();
        assert_eq!(json["type"], json!("TEXT_MESSAGE_CONTENT"));
        assert_eq!(evt.kind(), "TEXT_MESSAGE_CONTENT");
        let snapshot = Event::StateSnapshot(StateSnapshotEvent::new(raw("{}")));
        assert_eq!(snapshot.kind(), "STATE_SNAPSHOT");
    }
}
