// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use std::collections::BTreeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.ChatInputOption` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<bool>,
}

/// Port of `ahptypes.ToolCallAuthRequiredState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallAuthRequiredState {
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(rename = "toolInput", default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    pub confirmed: ToolCallConfirmationReason,
    #[serde(rename = "selectedOption", default, skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
    pub status: ToolCallStatus,
    pub auth: McpAuthRequirement,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
}

/// Port of `ahptypes.ToolDefinition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "inputSchema", default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
    #[serde(rename = "outputSchema", default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SessionToolConfirmationRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionToolConfirmationRequest {
    pub id: String,
    pub chat: URI,
    pub kind: SessionInputRequestKind,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCall")]
    pub tool_call: ToolCallConfirmationState,
}

/// Port of `ahptypes.SessionConfigPropertySchema` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigPropertySchema {
    pub r#type: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub r#enum: Vec<serde_json::Value>,
    #[serde(rename = "enumLabels", default, skip_serializing_if = "Vec::is_empty")]
    pub enum_labels: Vec<String>,
    #[serde(rename = "enumDescriptions", default, skip_serializing_if = "Vec::is_empty")]
    pub enum_descriptions: Vec<String>,
    #[serde(rename = "readOnly", default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<ConfigPropertySchema>,
    #[serde(rename = "minItems", default, skip_serializing_if = "Option::is_none")]
    pub min_items: Option<i64>,
    #[serde(rename = "maxItems", default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ConfigPropertySchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(rename = "additionalProperties", default, skip_serializing_if = "Option::is_none")]
    pub additional_properties: Option<ConfigPropertySchema>,
    #[serde(rename = "enumDynamic", default, skip_serializing_if = "Option::is_none")]
    pub enum_dynamic: Option<bool>,
    #[serde(rename = "sessionMutable", default, skip_serializing_if = "Option::is_none")]
    pub session_mutable: Option<bool>,
    #[serde(rename = "chatMutable", default, skip_serializing_if = "Option::is_none")]
    pub chat_mutable: Option<bool>,
}

/// Port of `ahptypes.AutomationScheduleTrigger` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationScheduleTrigger {
    pub id: String,
    pub kind: AutomationTriggerKind,
    pub schedule: AutomationSchedule,
    #[serde(rename = "misfirePolicy", default, skip_serializing_if = "Option::is_none")]
    pub misfire_policy: Option<AutomationMisfirePolicy>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CustomizationErrorState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomizationErrorState {
    pub kind: CustomizationLoadStatus,
    pub message: String,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatConfigState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatConfigState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<SessionConfigSchema>,
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CanvasReference` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasReference {
    pub resource: URI,
}

/// Port of `ahptypes.ResourceWatchState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceWatchState {
    pub root: URI,
    pub recursive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excludes: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub includes: Option<serde_json::Value>,
}

/// Port of `ahptypes.AnnotationsSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationsSummary {
    pub resource: URI,
    #[serde(rename = "annotationCount")]
    pub annotation_count: i64,
    #[serde(rename = "entryCount")]
    pub entry_count: i64,
}

/// Port of `ahptypes.SessionToolAuthenticationRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionToolAuthenticationRequest {
    pub id: String,
    pub chat: URI,
    pub kind: SessionInputRequestKind,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCall")]
    pub tool_call: ToolCallAuthRequiredState,
}

/// Port of `ahptypes.TelemetryCapabilities` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traces: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<URI>,
}

/// Port of `ahptypes.FileEditCollection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEditCollection {
    pub items: Vec<FileEdit>,
}

/// Port of `ahptypes.ToolResultFileEditContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultFileEditContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<FileEditSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<FileEditSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<FileEditDiffStats>,
    pub r#type: ToolResultContentType,
}

/// Port of `ahptypes.SessionToolClientExecutionRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionToolClientExecutionRequest {
    pub id: String,
    pub chat: URI,
    pub kind: SessionInputRequestKind,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "clientId")]
    pub client_id: String,
    #[serde(rename = "toolCall")]
    pub tool_call: ToolCallRunningState,
}

/// Port of `ahptypes.McpOAuthClient` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpOAuthClient {
    #[serde(rename = "clientId")]
    pub client_id: String,
    #[serde(rename = "clientSecret", default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TerminalClientClaim` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalClientClaim {
    pub kind: TerminalClaimKind,
    #[serde(rename = "clientId")]
    pub client_id: String,
}

/// Port of `ahptypes.DirectoryCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectoryCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "clientId", default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<CustomizationLoadState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildCustomization>,
    pub r#type: CustomizationType,
    pub enabled: bool,
    pub contents: CustomizationType,
    pub writable: bool,
}

/// Port of `ahptypes.SnapshotState` (`state.generated.go`): snapshot-state union. The active
/// variant is probed from required members in canonical order; an object with
/// no members is the empty state; anything else is kept as raw JSON.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum SnapshotState {
    EmptyState(EmptyState),
    AutomationRunState(AutomationRunState),
    AutomationState(AutomationState),
    SessionState(SessionState),
    ChatState(ChatState),
    CanvasState(CanvasState),
    TerminalState(TerminalState),
    ChangesetState(ChangesetState),
    ResourceWatchState(ResourceWatchState),
    AnnotationsState(AnnotationsState),
    RootState(RootState),
    /// A state this build does not know: raw JSON, kept for round-trips.
    Unknown(serde_json::Value),
}

/// Go `containsAll` (`state.generated.go`): every key present in the object.
fn probe_has_all_keys(value: &serde_json::Value, keys: &[&str]) -> bool {
    match value {
        serde_json::Value::Object(object) => keys.iter().all(|k| object.contains_key(*k)),
        _ => false,
    }
}

impl SnapshotState {
    /// Go `SnapshotState.UnmarshalJSON`: probe required members in order. A
    /// variant whose members are present must decode, or the error stands
    /// (Go returns it); no members is the empty state; nothing matches is
    /// `Unknown`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        if let serde_json::Value::Object(object) = &value {
            if object.is_empty() {
                return Ok(Self::EmptyState(EmptyState {}));
            }
        }
        if probe_has_all_keys(&value, &["automation", "origin", "sessions"]) {
            return Ok(Self::AutomationRunState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["entries"]) {
            return Ok(Self::AutomationState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["lifecycle"]) {
            return Ok(Self::SessionState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["turns"]) {
            return Ok(Self::ChatState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["instanceId", "extensionId", "canvasId"]) {
            return Ok(Self::CanvasState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["content"]) {
            return Ok(Self::TerminalState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["status", "files"]) {
            return Ok(Self::ChangesetState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["root", "recursive"]) {
            return Ok(Self::ResourceWatchState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["annotations"]) {
            return Ok(Self::AnnotationsState(serde_json::from_value(value)?));
        }
        if probe_has_all_keys(&value, &["agents"]) {
            return Ok(Self::RootState(serde_json::from_value(value)?));
        }
        Ok(Self::Unknown(value))
    }
}

impl Serialize for SnapshotState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::EmptyState(v) => v.serialize(serializer),
            Self::AutomationRunState(v) => v.serialize(serializer),
            Self::AutomationState(v) => v.serialize(serializer),
            Self::SessionState(v) => v.serialize(serializer),
            Self::ChatState(v) => v.serialize(serializer),
            Self::CanvasState(v) => v.serialize(serializer),
            Self::TerminalState(v) => v.serialize(serializer),
            Self::ChangesetState(v) => v.serialize(serializer),
            Self::ResourceWatchState(v) => v.serialize(serializer),
            Self::AnnotationsState(v) => v.serialize(serializer),
            Self::RootState(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for SnapshotState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.AgentCapabilities` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentCapabilities {
    #[serde(rename = "multipleChats", default, skip_serializing_if = "Option::is_none")]
    pub multiple_chats: Option<MultipleChatsCapability>,
    #[serde(rename = "multipleWorkingDirectories", default, skip_serializing_if = "Option::is_none")]
    pub multiple_working_directories: Option<MultipleWorkingDirectoriesCapability>,
}

/// Port of `ahptypes.PluginCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "clientId", default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<CustomizationLoadState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildCustomization>,
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enablement: Vec<CustomizationEnablement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolCallResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallResponsePart {
    pub kind: ResponsePartKind,
    #[serde(rename = "toolCall")]
    pub tool_call: ToolCallState,
}

/// Port of `ahptypes.AutomationTrigger` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum AutomationTrigger {
    Schedule(AutomationScheduleTrigger),
    Event(AutomationEventTrigger),
}

impl AutomationTrigger {
    /// Go `AutomationTrigger.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "schedule" => Ok(Self::Schedule(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "event" => Ok(Self::Event(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("AutomationTrigger: missing \"kind\" discriminator".into()),
            other => Err(format!("AutomationTrigger: unknown kind {other:?}")),
        }
    }
}

impl Serialize for AutomationTrigger {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Schedule(v) => v.serialize(serializer),
            Self::Event(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationTrigger {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ToolCallCompletedState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallCompletedState {
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(rename = "toolInput", default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    pub success: bool,
    #[serde(rename = "pastTenseMessage")]
    pub past_tense_message: StringOrMarkdown,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
    #[serde(rename = "structuredContent", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub structured_content: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "resultMetadata", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub result_metadata: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<serde_json::Value>,
    pub confirmed: ToolCallConfirmationReason,
    #[serde(rename = "selectedOption", default, skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
    pub status: ToolCallStatus,
}

/// Port of `ahptypes.TerminalContentPart` (`state.generated.go`): discriminated union on the
/// `"type"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalContentPart {
    Unclassified(TerminalUnclassifiedPart),
    Command(TerminalCommandPart),
    /// A variant this build does not know (Go `TerminalContentPartUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl TerminalContentPart {
    /// Go `TerminalContentPart.UnmarshalJSON`: dispatch on `type`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "unclassified" => Ok(Self::Unclassified(serde_json::from_value(value)?)),
            "command" => Ok(Self::Command(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for TerminalContentPart {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Unclassified(v) => v.serialize(serializer),
            Self::Command(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for TerminalContentPart {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.AutomationRunOrigin` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum AutomationRunOrigin {
    Manual(AutomationManualRunOrigin),
    Trigger(AutomationTriggeredRunOrigin),
}

impl AutomationRunOrigin {
    /// Go `AutomationRunOrigin.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "manual" => Ok(Self::Manual(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "trigger" => Ok(Self::Trigger(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("AutomationRunOrigin: missing \"kind\" discriminator".into()),
            other => Err(format!("AutomationRunOrigin: unknown kind {other:?}")),
        }
    }
}

impl Serialize for AutomationRunOrigin {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Manual(v) => v.serialize(serializer),
            Self::Trigger(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationRunOrigin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ChannelFlowControl` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelFlowControl {
    #[serde(rename = "clientReceive")]
    pub client_receive: ChannelReceiveLimits,
    #[serde(rename = "hostReceive")]
    pub host_receive: ChannelReceiveLimits,
}

/// Port of `ahptypes.AhpMcpUiHostCapabilities` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AhpMcpUiHostCapabilities {
    #[serde(rename = "serverTools", default, skip_serializing_if = "Option::is_none")]
    pub server_tools: Option<serde_json::Value>,
    #[serde(rename = "serverResources", default, skip_serializing_if = "Option::is_none")]
    pub server_resources: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub logging: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling: Option<serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolCallContributor` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ToolCallContributor {
    Client(ToolCallClientContributor),
    Mcp(ToolCallMcpContributor),
    /// A variant this build does not know (Go `ToolCallContributorUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ToolCallContributor {
    /// Go `ToolCallContributor.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "client" => Ok(Self::Client(serde_json::from_value(value)?)),
            "mcp" => Ok(Self::Mcp(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ToolCallContributor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Client(v) => v.serialize(serializer),
            Self::Mcp(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ToolCallContributor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.FileEditSide` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEditSide {
    pub uri: URI,
    pub content: ContentRef,
}

/// Port of `ahptypes.TerminalUnclassifiedPart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalUnclassifiedPart {
    pub r#type: String,
    pub value: String,
}

/// Port of `ahptypes.AutomationSessionOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationSessionOrigin {
    pub kind: SessionOriginKind,
    pub automation: URI,
    pub run: URI,
}

/// Port of `ahptypes.SimpleMessageAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimpleMessageAttachment {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "displayKind", default, skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: MessageAttachmentKind,
    #[serde(rename = "modelRepresentation", default, skip_serializing_if = "Option::is_none")]
    pub model_representation: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ErrorInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorInfo {
    #[serde(rename = "errorType")]
    pub error_type: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationState {
    pub entries: Vec<AutomationEntry>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatInputBooleanAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputBooleanAnswerValue {
    pub kind: ChatInputAnswerValueKind,
    pub value: bool,
}

/// Port of `ahptypes.ToolCallConfirmationState` (`state.generated.go`): discriminated union on the
/// `"status"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ToolCallConfirmationState {
    PendingConfirmation(ToolCallPendingConfirmationState),
    PendingResultConfirmation(ToolCallPendingResultConfirmationState),
    /// A variant this build does not know (Go `ToolCallConfirmationStateUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ToolCallConfirmationState {
    /// Go `ToolCallConfirmationState.UnmarshalJSON`: dispatch on `status`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("status").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "pending-confirmation" => Ok(Self::PendingConfirmation(serde_json::from_value(value)?)),
            "pending-result-confirmation" => Ok(Self::PendingResultConfirmation(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ToolCallConfirmationState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::PendingConfirmation(v) => v.serialize(serializer),
            Self::PendingResultConfirmation(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ToolCallConfirmationState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.SessionChatInputRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionChatInputRequest {
    pub id: String,
    pub chat: URI,
    pub kind: SessionInputRequestKind,
    pub request: ChatInputRequest,
}

/// Port of `ahptypes.Snapshot` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub resource: URI,
    pub state: SnapshotState,
    #[serde(rename = "fromSeq")]
    pub from_seq: i64,
}

/// Port of `ahptypes.MessageOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageOrigin {
    pub kind: MessageKind,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationDefinition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationDefinition {
    pub title: String,
    pub message: Message,
    pub session: AutomationSessionTemplate,
    pub enabled: bool,
    pub triggers: Vec<AutomationTrigger>,
    #[serde(rename = "disableConditions", default, skip_serializing_if = "Option::is_none")]
    pub disable_conditions: Option<Vec<AutomationDisableCondition>>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CustomizationEnablement` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum CustomizationEnablement {
    Global(CustomizationEnablementGlobal),
    Workspace(CustomizationEnablementWorkspace),
    Session(CustomizationEnablementSession),
}

impl CustomizationEnablement {
    /// Go `CustomizationEnablement.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "global" => Ok(Self::Global(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "workspace" => Ok(Self::Workspace(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "session" => Ok(Self::Session(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("CustomizationEnablement: missing \"kind\" discriminator".into()),
            other => Err(format!("CustomizationEnablement: unknown kind {other:?}")),
        }
    }
}

impl Serialize for CustomizationEnablement {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Global(v) => v.serialize(serializer),
            Self::Workspace(v) => v.serialize(serializer),
            Self::Session(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for CustomizationEnablement {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.CustomizationLoadState` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum CustomizationLoadState {
    Loading(CustomizationLoadingState),
    Loaded(CustomizationLoadedState),
    Degraded(CustomizationDegradedState),
    Error(CustomizationErrorState),
}

impl CustomizationLoadState {
    /// Go `CustomizationLoadState.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "loading" => Ok(Self::Loading(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "loaded" => Ok(Self::Loaded(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "degraded" => Ok(Self::Degraded(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "error" => Ok(Self::Error(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("CustomizationLoadState: missing \"kind\" discriminator".into()),
            other => Err(format!("CustomizationLoadState: unknown kind {other:?}")),
        }
    }
}

impl Serialize for CustomizationLoadState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Loading(v) => v.serialize(serializer),
            Self::Loaded(v) => v.serialize(serializer),
            Self::Degraded(v) => v.serialize(serializer),
            Self::Error(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for CustomizationLoadState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ToolCallState` (`state.generated.go`): discriminated union on the
/// `"status"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ToolCallState {
    Streaming(ToolCallStreamingState),
    PendingConfirmation(ToolCallPendingConfirmationState),
    Running(ToolCallRunningState),
    AuthRequired(ToolCallAuthRequiredState),
    PendingResultConfirmation(ToolCallPendingResultConfirmationState),
    Completed(ToolCallCompletedState),
    Cancelled(ToolCallCancelledState),
    /// A variant this build does not know (Go `ToolCallStateUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ToolCallState {
    /// Go `ToolCallState.UnmarshalJSON`: dispatch on `status`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("status").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "streaming" => Ok(Self::Streaming(serde_json::from_value(value)?)),
            "pending-confirmation" => Ok(Self::PendingConfirmation(serde_json::from_value(value)?)),
            "running" => Ok(Self::Running(serde_json::from_value(value)?)),
            "auth-required" => Ok(Self::AuthRequired(serde_json::from_value(value)?)),
            "pending-result-confirmation" => Ok(Self::PendingResultConfirmation(serde_json::from_value(value)?)),
            "completed" => Ok(Self::Completed(serde_json::from_value(value)?)),
            "cancelled" => Ok(Self::Cancelled(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ToolCallState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Streaming(v) => v.serialize(serializer),
            Self::PendingConfirmation(v) => v.serialize(serializer),
            Self::Running(v) => v.serialize(serializer),
            Self::AuthRequired(v) => v.serialize(serializer),
            Self::PendingResultConfirmation(v) => v.serialize(serializer),
            Self::Completed(v) => v.serialize(serializer),
            Self::Cancelled(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ToolCallState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.MessageAnnotationsAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageAnnotationsAttachment {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "displayKind", default, skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: MessageAttachmentKind,
    pub resource: URI,
    #[serde(rename = "annotationIds", default, skip_serializing_if = "Vec::is_empty")]
    pub annotation_ids: Vec<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChangesSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<i64>,
}

/// Port of `ahptypes.ChangesetCapabilities` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetCapabilities {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub review: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SessionConfigState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigState {
    pub schema: SessionConfigSchema,
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatInputTextAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputTextAnswerValue {
    pub kind: ChatInputAnswerValueKind,
    pub value: String,
}

/// Port of `ahptypes.MessageChatAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageChatAttachment {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "displayKind", default, skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: MessageAttachmentKind,
    pub resource: URI,
    #[serde(rename = "endTurn", default, skip_serializing_if = "Option::is_none")]
    pub end_turn: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolCallClientContributor` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallClientContributor {
    pub kind: ToolCallContributorKind,
    #[serde(rename = "clientId")]
    pub client_id: String,
}

/// Port of `ahptypes.AutomationFailedRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationFailedRunLifecycle {
    pub status: AutomationRunStatus,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "startedAt", default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(rename = "completedAt")]
    pub completed_at: String,
    pub error: ErrorInfo,
}

/// Port of `ahptypes.ChatInputAnswerValue` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ChatInputAnswerValue {
    Text(ChatInputTextAnswerValue),
    Number(ChatInputNumberAnswerValue),
    Boolean(ChatInputBooleanAnswerValue),
    Selected(ChatInputSelectedAnswerValue),
    SelectedMany(ChatInputSelectedManyAnswerValue),
    /// A variant this build does not know (Go `ChatInputAnswerValueUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ChatInputAnswerValue {
    /// Go `ChatInputAnswerValue.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "text" => Ok(Self::Text(serde_json::from_value(value)?)),
            "number" => Ok(Self::Number(serde_json::from_value(value)?)),
            "boolean" => Ok(Self::Boolean(serde_json::from_value(value)?)),
            "selected" => Ok(Self::Selected(serde_json::from_value(value)?)),
            "selected-many" => Ok(Self::SelectedMany(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ChatInputAnswerValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(v) => v.serialize(serializer),
            Self::Number(v) => v.serialize(serializer),
            Self::Boolean(v) => v.serialize(serializer),
            Self::Selected(v) => v.serialize(serializer),
            Self::SelectedMany(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChatInputAnswerValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.Changeset` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Changeset {
    pub label: String,
    #[serde(rename = "uriTemplate")]
    pub uri_template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "changeKind")]
    pub change_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ChangesetCapabilities>,
}

/// Port of `ahptypes.ToolCallCancelledState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallCancelledState {
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(rename = "toolInput", default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    pub status: ToolCallStatus,
    pub reason: ToolCallCancellationReason,
    #[serde(rename = "reasonMessage", default, skip_serializing_if = "Option::is_none")]
    pub reason_message: Option<StringOrMarkdown>,
    #[serde(rename = "userSuggestion", default, skip_serializing_if = "Option::is_none")]
    pub user_suggestion: Option<Message>,
    #[serde(rename = "selectedOption", default, skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
}

/// Port of `ahptypes.ResponsePart` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ResponsePart {
    Markdown(MarkdownResponsePart),
    ContentRef(ResourceResponsePart),
    ToolCall(ToolCallResponsePart),
    Reasoning(ReasoningResponsePart),
    SystemNotification(SystemNotificationResponsePart),
    InputRequest(InputRequestResponsePart),
    Error(ErrorResponsePart),
    /// A variant this build does not know (Go `ResponsePartUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ResponsePart {
    /// Go `ResponsePart.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "markdown" => Ok(Self::Markdown(serde_json::from_value(value)?)),
            "contentRef" => Ok(Self::ContentRef(serde_json::from_value(value)?)),
            "toolCall" => Ok(Self::ToolCall(serde_json::from_value(value)?)),
            "reasoning" => Ok(Self::Reasoning(serde_json::from_value(value)?)),
            "systemNotification" => Ok(Self::SystemNotification(serde_json::from_value(value)?)),
            "inputRequest" => Ok(Self::InputRequest(serde_json::from_value(value)?)),
            "error" => Ok(Self::Error(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ResponsePart {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Markdown(v) => v.serialize(serializer),
            Self::ContentRef(v) => v.serialize(serializer),
            Self::ToolCall(v) => v.serialize(serializer),
            Self::Reasoning(v) => v.serialize(serializer),
            Self::SystemNotification(v) => v.serialize(serializer),
            Self::InputRequest(v) => v.serialize(serializer),
            Self::Error(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ResponsePart {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.InputRequestResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputRequestResponsePart {
    pub kind: ResponsePartKind,
    pub request: ChatInputRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<ChatInputResponseKind>,
}

/// Port of `ahptypes.ChangesetOperation` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetOperation {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub scopes: Vec<ChangesetOperationScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<StringOrMarkdown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub status: ChangesetOperationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

/// Port of `ahptypes.MultipleChatsCapability` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultipleChatsCapability {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<bool>,
    #[serde(rename = "sideChat", default, skip_serializing_if = "Option::is_none")]
    pub side_chat: Option<bool>,
}

/// Port of `ahptypes.ChatToolOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolOrigin {
    pub kind: ChatOriginKind,
    pub chat: URI,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
}

/// Port of `ahptypes.McpServerState` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum McpServerState {
    Starting(McpServerStartingState),
    Ready(McpServerReadyState),
    AuthRequired(McpServerAuthRequiredState),
    Error(McpServerErrorState),
    Stopped(McpServerStoppedState),
    /// A variant this build does not know (Go `McpServerStateUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl McpServerState {
    /// Go `McpServerState.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "starting" => Ok(Self::Starting(serde_json::from_value(value)?)),
            "ready" => Ok(Self::Ready(serde_json::from_value(value)?)),
            "authRequired" => Ok(Self::AuthRequired(serde_json::from_value(value)?)),
            "error" => Ok(Self::Error(serde_json::from_value(value)?)),
            "stopped" => Ok(Self::Stopped(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for McpServerState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Starting(v) => v.serialize(serializer),
            Self::Ready(v) => v.serialize(serializer),
            Self::AuthRequired(v) => v.serialize(serializer),
            Self::Error(v) => v.serialize(serializer),
            Self::Stopped(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for McpServerState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ToolCallStreamingState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallStreamingState {
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub status: ToolCallStatus,
    #[serde(rename = "partialInput", default, skip_serializing_if = "Option::is_none")]
    pub partial_input: Option<String>,
    #[serde(rename = "invocationMessage", default, skip_serializing_if = "Option::is_none")]
    pub invocation_message: Option<StringOrMarkdown>,
}

/// Port of `ahptypes.ChatInputTextQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputTextQuestion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    pub kind: ChatInputQuestionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    #[serde(rename = "defaultValue", default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
}

/// Port of `ahptypes.ChatInputRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputRequest {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<URI>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<ChatInputQuestion>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, ChatInputAnswer>,
}

/// Port of `ahptypes.Customization` (`state.generated.go`): discriminated union on the
/// `"type"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Customization {
    Plugin(PluginCustomization),
    Directory(DirectoryCustomization),
    McpServer(McpServerCustomization),
    /// A variant this build does not know (Go `CustomizationUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl Customization {
    /// Go `Customization.UnmarshalJSON`: dispatch on `type`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "plugin" => Ok(Self::Plugin(serde_json::from_value(value)?)),
            "directory" => Ok(Self::Directory(serde_json::from_value(value)?)),
            "mcpServer" => Ok(Self::McpServer(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for Customization {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Plugin(v) => v.serialize(serializer),
            Self::Directory(v) => v.serialize(serializer),
            Self::McpServer(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Customization {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.SessionModelInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionModelInfo {
    pub id: String,
    pub provider: String,
    pub name: String,
    #[serde(rename = "maxContextWindow", default, skip_serializing_if = "Option::is_none")]
    pub max_context_window: Option<i64>,
    #[serde(rename = "maxOutputTokens", default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    #[serde(rename = "maxPromptTokens", default, skip_serializing_if = "Option::is_none")]
    pub max_prompt_tokens: Option<i64>,
    #[serde(rename = "supportsVision", default, skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    #[serde(rename = "policyState", default, skip_serializing_if = "Option::is_none")]
    pub policy_state: Option<PolicyState>,
    #[serde(rename = "configSchema", default, skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<ConfigSchema>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
}

/// Port of `ahptypes.ChatInputSelectedAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputSelectedAnswerValue {
    pub kind: ChatInputAnswerValueKind,
    pub value: String,
    #[serde(rename = "freeformValues", default, skip_serializing_if = "Vec::is_empty")]
    pub freeform_values: Vec<String>,
}

/// Port of `ahptypes.ChatInputSelectedManyAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputSelectedManyAnswerValue {
    pub kind: ChatInputAnswerValueKind,
    pub value: Vec<String>,
    #[serde(rename = "freeformValues", default, skip_serializing_if = "Vec::is_empty")]
    pub freeform_values: Vec<String>,
}

/// Port of `ahptypes.Icon` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Icon {
    pub src: URI,
    #[serde(rename = "contentType", default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sizes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.PendingMessage` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingMessage {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PendingMessageKind>,
    pub message: Message,
}

/// Port of `ahptypes.ChatSideChatOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatSideChatOrigin {
    pub kind: ChatOriginKind,
    pub chat: URI,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SideChatSelection>,
}

/// Port of `ahptypes.ChatInputBooleanQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputBooleanQuestion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    pub kind: ChatInputQuestionKind,
    #[serde(rename = "defaultValue", default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<bool>,
}

/// Port of `ahptypes.ChatInputAnswered` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputAnswered {
    pub state: ChatInputAnswerState,
    pub value: ChatInputAnswerValue,
}

/// Port of `ahptypes.ToolResultTerminalContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultTerminalContent {
    pub r#type: ToolResultContentType,
    pub resource: URI,
    pub title: String,
    #[serde(rename = "isPty", default, skip_serializing_if = "Option::is_none")]
    pub is_pty: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<TerminalCommandResult>,
}

/// Port of `ahptypes.McpServerErrorState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerErrorState {
    pub kind: McpServerStatus,
    pub error: ErrorInfo,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AgentCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(rename = "disableModelInvocation", default, skip_serializing_if = "Option::is_none")]
    pub disable_model_invocation: Option<bool>,
    #[serde(rename = "disableUserInvocation", default, skip_serializing_if = "Option::is_none")]
    pub disable_user_invocation: Option<bool>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChangesetFile` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetFile {
    pub id: String,
    pub edit: FileEdit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed: Option<bool>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ChangesetFileStatus>,
}

/// Port of `ahptypes.CustomizationEnablementWorkspace` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomizationEnablementWorkspace {
    pub kind: String,
    pub uri: URI,
    pub enabled: bool,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatInputQuestion` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ChatInputQuestion {
    Text(ChatInputTextQuestion),
    Number(ChatInputNumberQuestion),
    Integer(ChatInputNumberQuestion),
    Boolean(ChatInputBooleanQuestion),
    SingleSelect(ChatInputSingleSelectQuestion),
    MultiSelect(ChatInputMultiSelectQuestion),
    /// A variant this build does not know (Go `ChatInputQuestionUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ChatInputQuestion {
    /// Go `ChatInputQuestion.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "text" => Ok(Self::Text(serde_json::from_value(value)?)),
            "number" => Ok(Self::Number(serde_json::from_value(value)?)),
            "integer" => Ok(Self::Integer(serde_json::from_value(value)?)),
            "boolean" => Ok(Self::Boolean(serde_json::from_value(value)?)),
            "single-select" => Ok(Self::SingleSelect(serde_json::from_value(value)?)),
            "multi-select" => Ok(Self::MultiSelect(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ChatInputQuestion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(v) => v.serialize(serializer),
            Self::Number(v) => v.serialize(serializer),
            Self::Integer(v) => v.serialize(serializer),
            Self::Boolean(v) => v.serialize(serializer),
            Self::SingleSelect(v) => v.serialize(serializer),
            Self::MultiSelect(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChatInputQuestion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.CustomizationEnablementGlobal` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomizationEnablementGlobal {
    pub kind: String,
    pub enabled: bool,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TerminalClaim` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalClaim {
    Client(TerminalClientClaim),
    Session(TerminalSessionClaim),
}

impl TerminalClaim {
    /// Go `TerminalClaim.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "client" => Ok(Self::Client(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "session" => Ok(Self::Session(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("TerminalClaim: missing \"kind\" discriminator".into()),
            other => Err(format!("TerminalClaim: unknown kind {other:?}")),
        }
    }
}

impl Serialize for TerminalClaim {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Client(v) => v.serialize(serializer),
            Self::Session(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for TerminalClaim {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ChatOrigin` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ChatOrigin {
    User(ChatUserOrigin),
    Fork(ChatForkOrigin),
    SideChat(ChatSideChatOrigin),
    Tool(ChatToolOrigin),
    /// A variant this build does not know (Go `ChatOriginUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ChatOrigin {
    /// Go `ChatOrigin.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "user" => Ok(Self::User(serde_json::from_value(value)?)),
            "fork" => Ok(Self::Fork(serde_json::from_value(value)?)),
            "sideChat" => Ok(Self::SideChat(serde_json::from_value(value)?)),
            "tool" => Ok(Self::Tool(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ChatOrigin {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::User(v) => v.serialize(serializer),
            Self::Fork(v) => v.serialize(serializer),
            Self::SideChat(v) => v.serialize(serializer),
            Self::Tool(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChatOrigin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.TerminalInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub resource: URI,
    pub title: String,
    pub claim: TerminalClaim,
    pub lifecycle: TerminalLifecycleState,
}

/// Port of `ahptypes.SkillCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "disableModelInvocation", default, skip_serializing_if = "Option::is_none")]
    pub disable_model_invocation: Option<bool>,
    #[serde(rename = "disableUserInvocation", default, skip_serializing_if = "Option::is_none")]
    pub disable_user_invocation: Option<bool>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CustomizationLoadingState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomizationLoadingState {
    pub kind: CustomizationLoadStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationTriggeredRunOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationTriggeredRunOrigin {
    pub kind: AutomationRunOriginKind,
    #[serde(rename = "triggerId")]
    pub trigger_id: String,
    #[serde(rename = "scheduledFor", default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<String>,
    #[serde(rename = "catchUp", default, skip_serializing_if = "Option::is_none")]
    pub catch_up: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub event: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TerminalRunningLifecycleState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalRunningLifecycleState {
    pub status: TerminalLifecycleStatus,
}

/// Port of `ahptypes.SessionSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub provider: String,
    pub title: String,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<SessionOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectInfo>,
    #[serde(rename = "workingDirectories", default, skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<AnnotationsSummary>,
    pub resource: URI,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "modifiedAt")]
    pub modified_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangesSummary>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chats: Vec<SessionChatSummary>,
    #[serde(rename = "defaultChat", default, skip_serializing_if = "Option::is_none")]
    pub default_chat: Option<URI>,
}

/// Port of `ahptypes.ToolCallRiskAssessment` (`state.generated.go`): discriminated union on the
/// `"status"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ToolCallRiskAssessment {
    Loading(ToolCallRiskAssessmentLoadingState),
    Complete(ToolCallRiskAssessmentCompleteState),
    /// A variant this build does not know (Go `ToolCallRiskAssessmentUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ToolCallRiskAssessment {
    /// Go `ToolCallRiskAssessment.UnmarshalJSON`: dispatch on `status`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("status").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "loading" => Ok(Self::Loading(serde_json::from_value(value)?)),
            "complete" => Ok(Self::Complete(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ToolCallRiskAssessment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Loading(v) => v.serialize(serializer),
            Self::Complete(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ToolCallRiskAssessment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.McpServerAuthRequiredState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerAuthRequiredState {
    pub reason: McpAuthRequiredReason,
    #[serde(rename = "oauthClient", default, skip_serializing_if = "Option::is_none")]
    pub oauth_client: Option<McpOAuthClient>,
    pub resource: ProtectedResourceMetadata,
    #[serde(rename = "requiredScopes", default, skip_serializing_if = "Vec::is_empty")]
    pub required_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kind: McpServerStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ErrorResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorResponsePart {
    pub kind: ResponsePartKind,
    pub error: ErrorInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumable: Option<bool>,
}

/// Port of `ahptypes.McpAuthRequirement` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpAuthRequirement {
    pub reason: McpAuthRequiredReason,
    #[serde(rename = "oauthClient", default, skip_serializing_if = "Option::is_none")]
    pub oauth_client: Option<McpOAuthClient>,
    pub resource: ProtectedResourceMetadata,
    #[serde(rename = "requiredScopes", default, skip_serializing_if = "Vec::is_empty")]
    pub required_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationManualRunOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationManualRunOrigin {
    pub kind: AutomationRunOriginKind,
}

/// Port of `ahptypes.AutomationSessionTemplate` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationSessionTemplate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentSelection>,
    #[serde(rename = "workingDirectories", default, skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<ClientPluginCustomization>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationAfterDateCondition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationAfterDateCondition {
    pub kind: AutomationDisableConditionKind,
    pub date: String,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatInputSingleSelectQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputSingleSelectQuestion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    pub kind: ChatInputQuestionKind,
    pub options: Vec<ChatInputOption>,
    #[serde(rename = "allowFreeformInput", default, skip_serializing_if = "Option::is_none")]
    pub allow_freeform_input: Option<bool>,
}

/// Port of `ahptypes.ToolCallPendingConfirmationState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallPendingConfirmationState {
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(rename = "toolInput", default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    pub status: ToolCallStatus,
    #[serde(rename = "confirmationTitle", default, skip_serializing_if = "Option::is_none")]
    pub confirmation_title: Option<StringOrMarkdown>,
    #[serde(rename = "riskAssessment", default, skip_serializing_if = "Option::is_none")]
    pub risk_assessment: Option<ToolCallRiskAssessment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<FileEditCollection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ConfirmationOption>,
}

/// Port of `ahptypes.MessageEmbeddedResourceAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageEmbeddedResourceAttachment {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "displayKind", default, skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: MessageAttachmentKind,
    pub data: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<TextSelection>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatSummary {
    pub resource: URI,
    pub title: String,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(rename = "modifiedAt")]
    pub modified_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangesSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ChatOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactivity: Option<ChatInteractivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(rename = "workingDirectories", default, skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
}

/// Port of `ahptypes.TerminalCommandResult` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalCommandResult {
    #[serde(rename = "exitCode", default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

/// Port of `ahptypes.BackgroundShellWork` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackgroundShellWork {
    pub id: String,
    pub label: String,
    #[serde(rename = "startedAt")]
    pub started_at: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub kind: BackgroundWorkKind,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<URI>,
}

/// Port of `ahptypes.AutomationSchedule` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationSchedule {
    pub expression: String,
    #[serde(rename = "timeZone")]
    pub time_zone: String,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TerminalSessionClaim` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalSessionClaim {
    pub kind: TerminalClaimKind,
    pub session: URI,
    pub chat: URI,
    #[serde(rename = "turnId", default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(rename = "toolCallId", default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// Port of `ahptypes.AutomationRunState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunState {
    pub resource: URI,
    pub automation: URI,
    pub origin: AutomationRunOrigin,
    pub lifecycle: AutomationRunLifecycle,
    pub sessions: Vec<URI>,
    #[serde(rename = "primarySession", default, skip_serializing_if = "Option::is_none")]
    pub primary_session: Option<URI>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CustomizationLoadedState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomizationLoadedState {
    pub kind: CustomizationLoadStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolResultResourceContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultResourceContent {
    pub uri: URI,
    #[serde(rename = "sizeHint", default, skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<i64>,
    #[serde(rename = "contentType", default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    pub r#type: ToolResultContentType,
}

/// Port of `ahptypes.ConfigPropertySchema` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigPropertySchema {
    pub r#type: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub r#enum: Vec<serde_json::Value>,
    #[serde(rename = "enumLabels", default, skip_serializing_if = "Vec::is_empty")]
    pub enum_labels: Vec<String>,
    #[serde(rename = "enumDescriptions", default, skip_serializing_if = "Vec::is_empty")]
    pub enum_descriptions: Vec<String>,
    #[serde(rename = "readOnly", default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<ConfigPropertySchema>>,
    #[serde(rename = "minItems", default, skip_serializing_if = "Option::is_none")]
    pub min_items: Option<i64>,
    #[serde(rename = "maxItems", default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ConfigPropertySchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(rename = "additionalProperties", default, skip_serializing_if = "Option::is_none")]
    pub additional_properties: Option<Box<ConfigPropertySchema>>,
}

/// Port of `ahptypes.AnnotationEntry` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationEntry {
    pub id: String,
    pub text: StringOrMarkdown,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerCustomizationApps` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerCustomizationApps {
    pub capabilities: AhpMcpUiHostCapabilities,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChildCustomization` (`state.generated.go`): discriminated union on the
/// `"type"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ChildCustomization {
    Agent(AgentCustomization),
    Skill(SkillCustomization),
    Prompt(PromptCustomization),
    Rule(RuleCustomization),
    Hook(HookCustomization),
    McpServer(McpServerCustomization),
    /// A variant this build does not know (Go `ChildCustomizationUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ChildCustomization {
    /// Go `ChildCustomization.UnmarshalJSON`: dispatch on `type`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "agent" => Ok(Self::Agent(serde_json::from_value(value)?)),
            "skill" => Ok(Self::Skill(serde_json::from_value(value)?)),
            "prompt" => Ok(Self::Prompt(serde_json::from_value(value)?)),
            "rule" => Ok(Self::Rule(serde_json::from_value(value)?)),
            "hook" => Ok(Self::Hook(serde_json::from_value(value)?)),
            "mcpServer" => Ok(Self::McpServer(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ChildCustomization {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Agent(v) => v.serialize(serializer),
            Self::Skill(v) => v.serialize(serializer),
            Self::Prompt(v) => v.serialize(serializer),
            Self::Rule(v) => v.serialize(serializer),
            Self::Hook(v) => v.serialize(serializer),
            Self::McpServer(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChildCustomization {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ResourceChange` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceChange {
    pub uri: URI,
    pub r#type: ResourceChangeType,
}

/// Port of `ahptypes.RootState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootState {
    pub agents: Vec<AgentInfo>,
    #[serde(rename = "activeSessions", default, skip_serializing_if = "Option::is_none")]
    pub active_sessions: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<TerminalInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<RootConfigState>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SideChatSelection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SideChatSelection {
    pub text: String,
    #[serde(rename = "responsePartId", default, skip_serializing_if = "Option::is_none")]
    pub response_part_id: Option<String>,
}

/// Port of `ahptypes.HookCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub r#type: CustomizationType,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerStoppedState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerStoppedState {
    pub kind: McpServerStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationRunLifecycle` (`state.generated.go`): discriminated union on the
/// `"status"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum AutomationRunLifecycle {
    Pending(AutomationPendingRunLifecycle),
    Running(AutomationRunningRunLifecycle),
    Completed(AutomationCompletedRunLifecycle),
    Failed(AutomationFailedRunLifecycle),
    Cancelled(AutomationCancelledRunLifecycle),
}

impl AutomationRunLifecycle {
    /// Go `AutomationRunLifecycle.UnmarshalJSON`: dispatch on `status`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("status").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "pending" => Ok(Self::Pending(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "running" => Ok(Self::Running(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "completed" => Ok(Self::Completed(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "failed" => Ok(Self::Failed(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "cancelled" => Ok(Self::Cancelled(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("AutomationRunLifecycle: missing \"status\" discriminator".into()),
            other => Err(format!("AutomationRunLifecycle: unknown status {other:?}")),
        }
    }
}

impl Serialize for AutomationRunLifecycle {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Pending(v) => v.serialize(serializer),
            Self::Running(v) => v.serialize(serializer),
            Self::Completed(v) => v.serialize(serializer),
            Self::Failed(v) => v.serialize(serializer),
            Self::Cancelled(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationRunLifecycle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ActiveTurn` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveTurn {
    pub id: String,
    #[serde(rename = "startedAt")]
    pub started_at: String,
    pub message: Message,
    #[serde(rename = "responseParts")]
    pub response_parts: Vec<ResponsePart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
}

/// Port of `ahptypes.AutomationEntry` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationEntry {
    pub resource: URI,
    pub definition: AutomationDefinition,
    #[serde(rename = "nextRunAt", default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(rename = "runCount", default, skip_serializing_if = "Option::is_none")]
    pub run_count: Option<i64>,
    pub runs: Vec<AutomationRunSummary>,
    #[serde(rename = "runsNextCursor", default, skip_serializing_if = "Option::is_none")]
    pub runs_next_cursor: Option<String>,
    pub operations: Vec<AutomationOperation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<PluginCustomization>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "modifiedAt")]
    pub modified_at: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MessageResourceAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageResourceAttachment {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "displayKind", default, skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: URI,
    #[serde(rename = "sizeHint", default, skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<i64>,
    #[serde(rename = "contentType", default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    pub r#type: MessageAttachmentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<TextSelection>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SessionActiveClient` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionActiveClient {
    #[serde(rename = "clientId")]
    pub client_id: String,
    #[serde(rename = "displayName", default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub tools: Vec<ToolDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<ClientPluginCustomization>,
}

/// Port of `ahptypes.ResourceResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceResponsePart {
    pub uri: URI,
    #[serde(rename = "sizeHint", default, skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<i64>,
    #[serde(rename = "contentType", default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    pub kind: ResponsePartKind,
}

/// Port of `ahptypes.AutomationRunSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunSummary {
    pub resource: URI,
    pub automation: URI,
    pub origin: AutomationRunOrigin,
    pub lifecycle: AutomationRunLifecycle,
    #[serde(rename = "primarySession", default, skip_serializing_if = "Option::is_none")]
    pub primary_session: Option<URI>,
    #[serde(rename = "sessionCount")]
    pub session_count: i64,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationDisableCondition` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum AutomationDisableCondition {
    AfterRuns(AutomationAfterRunsCondition),
    AfterDate(AutomationAfterDateCondition),
}

impl AutomationDisableCondition {
    /// Go `AutomationDisableCondition.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "afterRuns" => Ok(Self::AfterRuns(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "afterDate" => Ok(Self::AfterDate(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("AutomationDisableCondition: missing \"kind\" discriminator".into()),
            other => Err(format!("AutomationDisableCondition: unknown kind {other:?}")),
        }
    }
}

impl Serialize for AutomationDisableCondition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::AfterRuns(v) => v.serialize(serializer),
            Self::AfterDate(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationDisableCondition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.CustomizationEnablementSession` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomizationEnablementSession {
    pub kind: String,
    pub enabled: bool,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatState {
    pub resource: URI,
    pub title: String,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(rename = "modifiedAt")]
    pub modified_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangesSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ChatOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactivity: Option<ChatInteractivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(rename = "workingDirectories", default, skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<Changeset>,
    #[serde(rename = "backgroundWork", default, skip_serializing_if = "Option::is_none")]
    pub background_work: Option<Vec<BackgroundWork>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvases: Vec<CanvasReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ChatConfigState>,
    pub turns: Vec<Turn>,
    #[serde(rename = "turnsNextCursor", default, skip_serializing_if = "Option::is_none")]
    pub turns_next_cursor: Option<String>,
    #[serde(rename = "activeTurn", default, skip_serializing_if = "Option::is_none")]
    pub active_turn: Option<ActiveTurn>,
    #[serde(rename = "steeringMessage", default, skip_serializing_if = "Option::is_none")]
    pub steering_message: Option<PendingMessage>,
    #[serde(rename = "queuedMessages", default, skip_serializing_if = "Vec::is_empty")]
    pub queued_messages: Vec<PendingMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Message>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TerminalCommandPart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalCommandPart {
    pub r#type: String,
    #[serde(rename = "commandId")]
    pub command_id: String,
    #[serde(rename = "commandLine")]
    pub command_line: String,
    pub output: String,
    pub timestamp: i64,
    #[serde(rename = "isComplete")]
    pub is_complete: bool,
    #[serde(rename = "exitCode", default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(rename = "durationMs", default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
}

/// Port of `ahptypes.ChatInputNumberQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputNumberQuestion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    pub kind: ChatInputQuestionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(rename = "defaultValue", default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<f64>,
}

/// Port of `ahptypes.ProtectedResourceMetadata` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProtectedResourceMetadata {
    pub resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authorization_servers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jwks_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bearer_methods_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_signing_alg_values_supported: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_documentation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_policy_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_tos_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolResultTextContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultTextContent {
    pub r#type: ToolResultContentType,
    pub text: String,
}

/// Port of `ahptypes.ChatForkOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatForkOrigin {
    pub kind: ChatOriginKind,
    pub chat: URI,
    #[serde(rename = "turnId")]
    pub turn_id: String,
}

/// Port of `ahptypes.ChangesetState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetState {
    pub status: ChangesetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    pub files: Vec<ChangesetFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<ChangesetOperation>,
}

/// Port of `ahptypes.ModelSelection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSelection {
    pub id: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CanvasState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasState {
    #[serde(rename = "instanceId")]
    pub instance_id: String,
    #[serde(rename = "extensionId")]
    pub extension_id: String,
    #[serde(rename = "extensionName", default, skip_serializing_if = "Option::is_none")]
    pub extension_name: Option<String>,
    #[serde(rename = "canvasId")]
    pub canvas_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<URI>,
}

/// Port of `ahptypes.CustomizationDegradedState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomizationDegradedState {
    pub kind: CustomizationLoadStatus,
    pub message: String,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationAfterRunsCondition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationAfterRunsCondition {
    pub kind: AutomationDisableConditionKind,
    pub max: i64,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.RootConfigState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootConfigState {
    pub schema: ConfigSchema,
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MarkdownResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkdownResponsePart {
    pub kind: ResponsePartKind,
    pub id: String,
    pub content: String,
}

/// Port of `ahptypes.ChatInputNumberAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputNumberAnswerValue {
    pub kind: ChatInputAnswerValueKind,
    pub value: f64,
}

/// Port of `ahptypes.ContentRef` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentRef {
    pub uri: URI,
    #[serde(rename = "sizeHint", default, skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<i64>,
    #[serde(rename = "contentType", default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enablement: Vec<CustomizationEnablement>,
    pub state: McpServerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<URI>,
    #[serde(rename = "mcpApp", default, skip_serializing_if = "Option::is_none")]
    pub mcp_app: Option<McpServerCustomizationApps>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SkillCustomization>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerReadyState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerReadyState {
    pub kind: McpServerStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ProjectInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub uri: URI,
    #[serde(rename = "displayName")]
    pub display_name: String,
}

/// Port of `ahptypes.ClientPluginCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientPluginCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "clientId", default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<CustomizationLoadState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildCustomization>,
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enablement: Vec<CustomizationEnablement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(rename = "childEnablement", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub child_enablement: BTreeMap<String, Vec<CustomizationEnablement>>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ConfirmationOption` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfirmationOption {
    pub id: String,
    pub label: String,
    pub kind: ConfirmationOptionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<i64>,
}

/// Port of `ahptypes.AutomationEventTrigger` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationEventTrigger {
    pub id: String,
    pub kind: AutomationTriggerKind,
    pub r#type: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub events: Vec<AutomationTriggerEventDefinition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TerminalState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalState {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<i64>,
    pub content: Vec<TerminalContentPart>,
    pub lifecycle: TerminalLifecycleState,
    pub claim: TerminalClaim,
    #[serde(rename = "supportsCommandDetection", default, skip_serializing_if = "Option::is_none")]
    pub supports_command_detection: Option<bool>,
    #[serde(rename = "isPty", default, skip_serializing_if = "Option::is_none")]
    pub is_pty: Option<bool>,
}

/// Port of `ahptypes.RuleCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "alwaysApply", default, skip_serializing_if = "Option::is_none")]
    pub always_apply: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub globs: Vec<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.Message` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub text: String,
    pub origin: MessageOrigin,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<MessageAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentSelection>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolAnnotations` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolAnnotations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(rename = "readOnlyHint", default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(rename = "destructiveHint", default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(rename = "idempotentHint", default, skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(rename = "openWorldHint", default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

/// Port of `ahptypes.SessionOrigin` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum SessionOrigin {
    Automation(AutomationSessionOrigin),
    /// A variant this build does not know (Go `SessionOriginUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl SessionOrigin {
    /// Go `SessionOrigin.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "automation" => Ok(Self::Automation(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for SessionOrigin {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Automation(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for SessionOrigin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ConfigSchema` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSchema {
    pub r#type: String,
    pub properties: BTreeMap<String, ConfigPropertySchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
}

/// Port of `ahptypes.AutomationCompletedRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationCompletedRunLifecycle {
    pub status: AutomationRunStatus,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "startedAt")]
    pub started_at: String,
    #[serde(rename = "completedAt")]
    pub completed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
}

/// Port of `ahptypes.TcpConnectionsCapability` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TcpConnectionsCapability {
}

/// Port of `ahptypes.Annotation` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: String,
    pub origin: AnnotationOrigin,
    pub resource: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    pub resolved: bool,
    pub entries: Vec<AnnotationEntry>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolResultEmbeddedResourceContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultEmbeddedResourceContent {
    pub r#type: ToolResultContentType,
    pub data: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
}

/// Port of `ahptypes.TextPosition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextPosition {
    pub line: i64,
    pub character: i64,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.BackgroundWork` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum BackgroundWork {
    Shell(BackgroundShellWork),
    Subagent(BackgroundSubagentWork),
    /// A variant this build does not know (Go `BackgroundWorkUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl BackgroundWork {
    /// Go `BackgroundWork.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "shell" => Ok(Self::Shell(serde_json::from_value(value)?)),
            "subagent" => Ok(Self::Subagent(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for BackgroundWork {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Shell(v) => v.serialize(serializer),
            Self::Subagent(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for BackgroundWork {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.AgentSelection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSelection {
    pub uri: URI,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChannelReceiveLimits` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelReceiveLimits {
    #[serde(rename = "windowBytes")]
    pub window_bytes: i64,
    #[serde(rename = "maxFrameBytes")]
    pub max_frame_bytes: i64,
}

/// Port of `ahptypes.ToolCallRunningState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRunningState {
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(rename = "toolInput", default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    pub confirmed: ToolCallConfirmationReason,
    #[serde(rename = "selectedOption", default, skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
    pub status: ToolCallStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
}

/// Port of `ahptypes.AgentInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub provider: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    pub description: String,
    pub models: Vec<SessionModelInfo>,
    #[serde(rename = "protectedResources", default, skip_serializing_if = "Vec::is_empty")]
    pub protected_resources: Vec<ProtectedResourceMetadata>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<Customization>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<AgentCapabilities>,
}

/// Port of `ahptypes.SessionInputRequest` (`state.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum SessionInputRequest {
    ChatInput(SessionChatInputRequest),
    ToolConfirmation(SessionToolConfirmationRequest),
    ToolClientExecution(SessionToolClientExecutionRequest),
    ToolAuthentication(SessionToolAuthenticationRequest),
    /// A variant this build does not know (Go `SessionInputRequestUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl SessionInputRequest {
    /// Go `SessionInputRequest.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "chatInput" => Ok(Self::ChatInput(serde_json::from_value(value)?)),
            "toolConfirmation" => Ok(Self::ToolConfirmation(serde_json::from_value(value)?)),
            "toolClientExecution" => Ok(Self::ToolClientExecution(serde_json::from_value(value)?)),
            "toolAuthentication" => Ok(Self::ToolAuthentication(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for SessionInputRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::ChatInput(v) => v.serialize(serializer),
            Self::ToolConfirmation(v) => v.serialize(serializer),
            Self::ToolClientExecution(v) => v.serialize(serializer),
            Self::ToolAuthentication(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for SessionInputRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.EmptyState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmptyState {
}

/// Port of `ahptypes.ToolCallResult` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub success: bool,
    #[serde(rename = "pastTenseMessage")]
    pub past_tense_message: StringOrMarkdown,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
    #[serde(rename = "structuredContent", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub structured_content: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "resultMetadata", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub result_metadata: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<serde_json::Value>,
}

/// Port of `ahptypes.AutomationPendingRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationPendingRunLifecycle {
    pub status: AutomationRunStatus,
    #[serde(rename = "createdAt")]
    pub created_at: String,
}

/// Port of `ahptypes.ToolCallRiskAssessmentCompleteState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRiskAssessmentCompleteState {
    pub kind: ToolCallRiskAssessmentKind,
    pub status: ToolCallRiskAssessmentStatus,
    pub reason: StringOrMarkdown,
    pub safety: f64,
}

/// Port of `ahptypes.ResumedChannelSubscription` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResumedChannelSubscription {
    pub channel: URI,
    #[serde(rename = "flowControl")]
    pub flow_control: ChannelFlowControl,
    pub recovery: ChannelRecoveryKind,
}

/// Port of `ahptypes.TextRange` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextRange {
    pub start: TextPosition,
    pub end: TextPosition,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TerminalExitedLifecycleState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalExitedLifecycleState {
    pub status: TerminalLifecycleStatus,
    #[serde(rename = "exitCode", default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// Port of `ahptypes.AnnotationOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationOrigin {
    pub session: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<URI>,
    #[serde(rename = "turnId", default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

/// Port of `ahptypes.ToolInput` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInput {
    pub inline: Option<String>,
    pub content_ref: Option<ContentRef>,
}

/// Port of `ahptypes.McpServerStartingState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerStartingState {
    pub kind: McpServerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking: Option<bool>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.PromptCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptCustomization {
    pub id: String,
    pub uri: URI,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MessageAttachment` (`state.generated.go`): discriminated union on the
/// `"type"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum MessageAttachment {
    Simple(SimpleMessageAttachment),
    EmbeddedResource(MessageEmbeddedResourceAttachment),
    Resource(MessageResourceAttachment),
    Annotations(MessageAnnotationsAttachment),
    Chat(MessageChatAttachment),
    /// A variant this build does not know (Go `MessageAttachmentUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl MessageAttachment {
    /// Go `MessageAttachment.UnmarshalJSON`: dispatch on `type`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "simple" => Ok(Self::Simple(serde_json::from_value(value)?)),
            "embeddedResource" => Ok(Self::EmbeddedResource(serde_json::from_value(value)?)),
            "resource" => Ok(Self::Resource(serde_json::from_value(value)?)),
            "annotations" => Ok(Self::Annotations(serde_json::from_value(value)?)),
            "chat" => Ok(Self::Chat(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for MessageAttachment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Simple(v) => v.serialize(serializer),
            Self::EmbeddedResource(v) => v.serialize(serializer),
            Self::Resource(v) => v.serialize(serializer),
            Self::Annotations(v) => v.serialize(serializer),
            Self::Chat(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for MessageAttachment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.BackgroundSubagentWork` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackgroundSubagentWork {
    pub id: String,
    pub label: String,
    #[serde(rename = "startedAt")]
    pub started_at: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub kind: BackgroundWorkKind,
    pub chat: URI,
}

/// Port of `ahptypes.Turn` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub id: String,
    #[serde(rename = "startedAt", default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    pub message: Message,
    #[serde(rename = "responseParts")]
    pub response_parts: Vec<ResponsePart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
    pub state: TurnState,
}

/// Port of `ahptypes.SystemNotificationResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemNotificationResponsePart {
    pub kind: ResponsePartKind,
    pub content: StringOrMarkdown,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ReasoningResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReasoningResponsePart {
    pub kind: ResponsePartKind,
    pub id: String,
    pub content: String,
    #[serde(rename = "startedAt", default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
}

/// Port of `ahptypes.FileEdit` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEdit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<FileEditSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<FileEditSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<FileEditDiffStats>,
}

/// Port of `ahptypes.TextSelection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextSelection {
    pub range: TextRange,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatInputAnswer` (`state.generated.go`): discriminated union on the
/// `"state"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ChatInputAnswer {
    Draft(ChatInputAnswered),
    Submitted(ChatInputAnswered),
    Skipped(ChatInputSkipped),
}

impl ChatInputAnswer {
    /// Go `ChatInputAnswer.UnmarshalJSON`: dispatch on `state`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("state").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "draft" => Ok(Self::Draft(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "submitted" => Ok(Self::Submitted(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "skipped" => Ok(Self::Skipped(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("ChatInputAnswer: missing \"state\" discriminator".into()),
            other => Err(format!("ChatInputAnswer: unknown state {other:?}")),
        }
    }
}

impl Serialize for ChatInputAnswer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Draft(v) => v.serialize(serializer),
            Self::Submitted(v) => v.serialize(serializer),
            Self::Skipped(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChatInputAnswer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ToolCallMcpContributor` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallMcpContributor {
    pub kind: ToolCallContributorKind,
    #[serde(rename = "customizationId")]
    pub customization_id: String,
}

/// Port of `ahptypes.ChatUserOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatUserOrigin {
    pub kind: ChatOriginKind,
}

/// Port of `ahptypes.SessionState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionState {
    pub provider: String,
    pub title: String,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<SessionOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectInfo>,
    #[serde(rename = "workingDirectories", default, skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<AnnotationsSummary>,
    pub lifecycle: SessionLifecycle,
    #[serde(rename = "creationError", default, skip_serializing_if = "Option::is_none")]
    pub creation_error: Option<ErrorInfo>,
    #[serde(rename = "serverTools", default, skip_serializing_if = "Vec::is_empty")]
    pub server_tools: Vec<ToolDefinition>,
    #[serde(rename = "activeClients")]
    pub active_clients: Vec<SessionActiveClient>,
    pub chats: Vec<ChatSummary>,
    #[serde(rename = "defaultChat", default, skip_serializing_if = "Option::is_none")]
    pub default_chat: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<SessionConfigState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<Customization>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<Changeset>,
    #[serde(rename = "inputNeeded", default, skip_serializing_if = "Vec::is_empty")]
    pub input_needed: Vec<SessionInputRequest>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationTriggerEventDefinition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationTriggerEventDefinition {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolResultContent` (`state.generated.go`): discriminated union on the
/// `"type"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ToolResultContent {
    Text(ToolResultTextContent),
    EmbeddedResource(ToolResultEmbeddedResourceContent),
    Resource(ToolResultResourceContent),
    FileEdit(ToolResultFileEditContent),
    Terminal(ToolResultTerminalContent),
    Subagent(ToolResultSubagentContent),
    /// A variant this build does not know (Go `ToolResultContentUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ToolResultContent {
    /// Go `ToolResultContent.UnmarshalJSON`: dispatch on `type`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "text" => Ok(Self::Text(serde_json::from_value(value)?)),
            "embeddedResource" => Ok(Self::EmbeddedResource(serde_json::from_value(value)?)),
            "resource" => Ok(Self::Resource(serde_json::from_value(value)?)),
            "fileEdit" => Ok(Self::FileEdit(serde_json::from_value(value)?)),
            "terminal" => Ok(Self::Terminal(serde_json::from_value(value)?)),
            "subagent" => Ok(Self::Subagent(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ToolResultContent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(v) => v.serialize(serializer),
            Self::EmbeddedResource(v) => v.serialize(serializer),
            Self::Resource(v) => v.serialize(serializer),
            Self::FileEdit(v) => v.serialize(serializer),
            Self::Terminal(v) => v.serialize(serializer),
            Self::Subagent(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ToolResultContent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ToolCallPendingResultConfirmationState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallPendingResultConfirmationState {
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(rename = "toolInput", default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    pub success: bool,
    #[serde(rename = "pastTenseMessage")]
    pub past_tense_message: StringOrMarkdown,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
    #[serde(rename = "structuredContent", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub structured_content: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "resultMetadata", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub result_metadata: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<serde_json::Value>,
    pub confirmed: ToolCallConfirmationReason,
    #[serde(rename = "selectedOption", default, skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
    pub status: ToolCallStatus,
}

/// Port of `ahptypes.AnnotationsState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationsState {
    pub annotations: Vec<Annotation>,
}

/// Port of `ahptypes.AutomationRunningRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunningRunLifecycle {
    pub status: AutomationRunStatus,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "startedAt")]
    pub started_at: String,
}

/// Port of `ahptypes.AutomationDefinitionPatch` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationDefinitionPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<AutomationSessionTemplate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triggers: Option<Vec<AutomationTrigger>>,
    #[serde(rename = "disableConditions", default, skip_serializing_if = "Option::is_none")]
    pub disable_conditions: Option<Vec<AutomationDisableCondition>>,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<BTreeMap<String, serde_json::Value>>,
}

/// Port of `ahptypes.TerminalLifecycleState` (`state.generated.go`): discriminated union on the
/// `"status"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalLifecycleState {
    Running(TerminalRunningLifecycleState),
    Exited(TerminalExitedLifecycleState),
}

impl TerminalLifecycleState {
    /// Go `TerminalLifecycleState.UnmarshalJSON`: dispatch on `status`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("status").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "running" => Ok(Self::Running(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "exited" => Ok(Self::Exited(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("TerminalLifecycleState: missing \"status\" discriminator".into()),
            other => Err(format!("TerminalLifecycleState: unknown status {other:?}")),
        }
    }
}

impl Serialize for TerminalLifecycleState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Running(v) => v.serialize(serializer),
            Self::Exited(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for TerminalLifecycleState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.SessionConfigSchema` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigSchema {
    pub r#type: String,
    pub properties: BTreeMap<String, SessionConfigPropertySchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
}

/// Port of `ahptypes.ChatInputSkipped` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputSkipped {
    pub state: ChatInputAnswerState,
    #[serde(rename = "freeformValues", default, skip_serializing_if = "Vec::is_empty")]
    pub freeform_values: Vec<String>,
}

/// Port of `ahptypes.SessionChatSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionChatSummary {
    pub resource: URI,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ChatOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactivity: Option<ChatInteractivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SessionStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangesSummary>,
}

/// Port of `ahptypes.ToolCallRiskAssessmentLoadingState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRiskAssessmentLoadingState {
    pub kind: ToolCallRiskAssessmentKind,
    pub status: ToolCallRiskAssessmentStatus,
}

/// Port of `ahptypes.ChatInputMultiSelectQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputMultiSelectQuestion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    pub kind: ChatInputQuestionKind,
    pub options: Vec<ChatInputOption>,
    #[serde(rename = "allowFreeformInput", default, skip_serializing_if = "Option::is_none")]
    pub allow_freeform_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
}

/// Port of `ahptypes.MultipleWorkingDirectoriesCapability` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultipleWorkingDirectoriesCapability {
    #[serde(rename = "immutablePrimary", default, skip_serializing_if = "Option::is_none")]
    pub immutable_primary: Option<bool>,
    #[serde(rename = "primaryReplacement", default, skip_serializing_if = "Option::is_none")]
    pub primary_replacement: Option<bool>,
}

/// Port of `ahptypes.AutomationCancelledRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationCancelledRunLifecycle {
    pub status: AutomationRunStatus,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "startedAt", default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(rename = "completedAt")]
    pub completed_at: String,
}

/// Port of `ahptypes.UsageInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageInfo {
    #[serde(rename = "inputTokens", default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    #[serde(rename = "outputTokens", default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(rename = "cacheReadTokens", default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<i64>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolResultSubagentContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultSubagentContent {
    pub r#type: ToolResultContentType,
    pub resource: URI,
    pub title: String,
    #[serde(rename = "agentName", default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Port of `ahptypes.FileEditDiffStats` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEditDiffStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<i64>,
}

/// Port of `ahptypes.ChangesetOperationScope` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangesetOperationScope {
    #[serde(rename = "changeset")]
    Changeset,
    #[serde(rename = "resource")]
    Resource,
    #[serde(rename = "range")]
    Range,
}

impl ChangesetOperationScope {
    /// Go `ChangesetOperationScopeChangeset`.
    pub const CHANGESET: Self = Self::Changeset;
    /// Go `ChangesetOperationScopeResource`.
    pub const RESOURCE: Self = Self::Resource;
    /// Go `ChangesetOperationScopeRange`.
    pub const RANGE: Self = Self::Range;
}

/// Port of `ahptypes.McpServerStatus` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpServerStatus {
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "starting")]
    Starting,
    #[serde(rename = "stopped")]
    Stopped,
    #[serde(rename = "authRequired")]
    AuthRequired,
}

impl McpServerStatus {
    /// Go `McpServerStatusError`.
    pub const ERROR: Self = Self::Error;
    /// Go `McpServerStatusReady`.
    pub const READY: Self = Self::Ready;
    /// Go `McpServerStatusStarting`.
    pub const STARTING: Self = Self::Starting;
    /// Go `McpServerStatusStopped`.
    pub const STOPPED: Self = Self::Stopped;
    /// Go `McpServerStatusAuthRequired`.
    pub const AUTH_REQUIRED: Self = Self::AuthRequired;
}

/// Port of `ahptypes.TerminalClaimKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TerminalClaimKind {
    #[serde(rename = "client")]
    Client,
    #[serde(rename = "session")]
    Session,
}

impl TerminalClaimKind {
    /// Go `TerminalClaimKindClient`.
    pub const CLIENT: Self = Self::Client;
    /// Go `TerminalClaimKindSession`.
    pub const SESSION: Self = Self::Session;
}

/// Port of `ahptypes.ToolCallContributorKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCallContributorKind {
    #[serde(rename = "mcp")]
    MCP,
    #[serde(rename = "client")]
    Client,
}

impl ToolCallContributorKind {
    /// Go `ToolCallContributorKindMCP`.
    pub const MCP: Self = Self::MCP;
    /// Go `ToolCallContributorKindClient`.
    pub const CLIENT: Self = Self::Client;
}

/// Port of `ahptypes.ToolCallConfirmationReason` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCallConfirmationReason {
    #[serde(rename = "user-action")]
    UserAction,
    #[serde(rename = "setting")]
    Setting,
    #[serde(rename = "not-needed")]
    NotNeeded,
}

impl ToolCallConfirmationReason {
    /// Go `ToolCallConfirmationReasonUserAction`.
    pub const USER_ACTION: Self = Self::UserAction;
    /// Go `ToolCallConfirmationReasonSetting`.
    pub const SETTING: Self = Self::Setting;
    /// Go `ToolCallConfirmationReasonNotNeeded`.
    pub const NOT_NEEDED: Self = Self::NotNeeded;
}

/// Port of `ahptypes.ChatInteractivity` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatInteractivity {
    #[serde(rename = "full")]
    Full,
    #[serde(rename = "read-only")]
    ReadOnly,
    #[serde(rename = "hidden")]
    Hidden,
}

impl ChatInteractivity {
    /// Go `ChatInteractivityFull`.
    pub const FULL: Self = Self::Full;
    /// Go `ChatInteractivityReadOnly`.
    pub const READ_ONLY: Self = Self::ReadOnly;
    /// Go `ChatInteractivityHidden`.
    pub const HIDDEN: Self = Self::Hidden;
}

/// Port of `ahptypes.AutomationRunStatus` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationRunStatus {
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "completed")]
    Completed,
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "pending")]
    Pending,
}

impl AutomationRunStatus {
    /// Go `AutomationRunStatusCancelled`.
    pub const CANCELLED: Self = Self::Cancelled;
    /// Go `AutomationRunStatusCompleted`.
    pub const COMPLETED: Self = Self::Completed;
    /// Go `AutomationRunStatusRunning`.
    pub const RUNNING: Self = Self::Running;
    /// Go `AutomationRunStatusFailed`.
    pub const FAILED: Self = Self::Failed;
    /// Go `AutomationRunStatusPending`.
    pub const PENDING: Self = Self::Pending;
}

/// Port of `ahptypes.ChangesetOperationStatus` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangesetOperationStatus {
    #[serde(rename = "disabled")]
    Disabled,
    #[serde(rename = "idle")]
    Idle,
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "error")]
    Error,
}

impl ChangesetOperationStatus {
    /// Go `ChangesetOperationStatusDisabled`.
    pub const DISABLED: Self = Self::Disabled;
    /// Go `ChangesetOperationStatusIdle`.
    pub const IDLE: Self = Self::Idle;
    /// Go `ChangesetOperationStatusRunning`.
    pub const RUNNING: Self = Self::Running;
    /// Go `ChangesetOperationStatusError`.
    pub const ERROR: Self = Self::Error;
}

/// Port of `ahptypes.TerminalLifecycleStatus` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TerminalLifecycleStatus {
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "exited")]
    Exited,
}

impl TerminalLifecycleStatus {
    /// Go `TerminalLifecycleStatusRunning`.
    pub const RUNNING: Self = Self::Running;
    /// Go `TerminalLifecycleStatusExited`.
    pub const EXITED: Self = Self::Exited;
}

/// Port of `ahptypes.CustomizationLoadStatus` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CustomizationLoadStatus {
    #[serde(rename = "loading")]
    Loading,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "degraded")]
    Degraded,
    #[serde(rename = "loaded")]
    Loaded,
}

impl CustomizationLoadStatus {
    /// Go `CustomizationLoadStatusLoading`.
    pub const LOADING: Self = Self::Loading;
    /// Go `CustomizationLoadStatusError`.
    pub const ERROR: Self = Self::Error;
    /// Go `CustomizationLoadStatusDegraded`.
    pub const DEGRADED: Self = Self::Degraded;
    /// Go `CustomizationLoadStatusLoaded`.
    pub const LOADED: Self = Self::Loaded;
}

/// Port of `ahptypes.PendingMessageKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PendingMessageKind {
    #[serde(rename = "queued")]
    Queued,
    #[serde(rename = "steering")]
    Steering,
}

impl PendingMessageKind {
    /// Go `PendingMessageKindQueued`.
    pub const QUEUED: Self = Self::Queued;
    /// Go `PendingMessageKindSteering`.
    pub const STEERING: Self = Self::Steering;
}

/// Port of `ahptypes.SessionLifecycle` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionLifecycle {
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "creating")]
    Creating,
}

impl SessionLifecycle {
    /// Go `SessionLifecycleFailed`.
    pub const FAILED: Self = Self::Failed;
    /// Go `SessionLifecycleReady`.
    pub const READY: Self = Self::Ready;
    /// Go `SessionLifecycleCreating`.
    pub const CREATING: Self = Self::Creating;
}

/// Port of `ahptypes.ResourceChangeType` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResourceChangeType {
    #[serde(rename = "updated")]
    Updated,
    #[serde(rename = "added")]
    Added,
    #[serde(rename = "deleted")]
    Deleted,
}

impl ResourceChangeType {
    /// Go `ResourceChangeTypeUpdated`.
    pub const UPDATED: Self = Self::Updated;
    /// Go `ResourceChangeTypeAdded`.
    pub const ADDED: Self = Self::Added;
    /// Go `ResourceChangeTypeDeleted`.
    pub const DELETED: Self = Self::Deleted;
}

/// Port of `ahptypes.ChatInputQuestionKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatInputQuestionKind {
    #[serde(rename = "integer")]
    Integer,
    #[serde(rename = "text")]
    Text,
    #[serde(rename = "number")]
    Number,
    #[serde(rename = "single-select")]
    SingleSelect,
    #[serde(rename = "boolean")]
    Boolean,
    #[serde(rename = "multi-select")]
    MultiSelect,
}

impl ChatInputQuestionKind {
    /// Go `ChatInputQuestionKindInteger`.
    pub const INTEGER: Self = Self::Integer;
    /// Go `ChatInputQuestionKindText`.
    pub const TEXT: Self = Self::Text;
    /// Go `ChatInputQuestionKindNumber`.
    pub const NUMBER: Self = Self::Number;
    /// Go `ChatInputQuestionKindSingleSelect`.
    pub const SINGLE_SELECT: Self = Self::SingleSelect;
    /// Go `ChatInputQuestionKindBoolean`.
    pub const BOOLEAN: Self = Self::Boolean;
    /// Go `ChatInputQuestionKindMultiSelect`.
    pub const MULTI_SELECT: Self = Self::MultiSelect;
}

/// Port of `ahptypes.BackgroundWorkKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BackgroundWorkKind {
    #[serde(rename = "shell")]
    Shell,
    #[serde(rename = "subagent")]
    Subagent,
}

impl BackgroundWorkKind {
    /// Go `BackgroundWorkKindShell`.
    pub const SHELL: Self = Self::Shell;
    /// Go `BackgroundWorkKindSubagent`.
    pub const SUBAGENT: Self = Self::Subagent;
}

/// Port of `ahptypes.AutomationOperation` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationOperation {
    #[serde(rename = "run")]
    Run,
    #[serde(rename = "remove")]
    Remove,
    #[serde(rename = "update")]
    Update,
}

impl AutomationOperation {
    /// Go `AutomationOperationRun`.
    pub const RUN: Self = Self::Run;
    /// Go `AutomationOperationRemove`.
    pub const REMOVE: Self = Self::Remove;
    /// Go `AutomationOperationUpdate`.
    pub const UPDATE: Self = Self::Update;
}

/// Port of `ahptypes.PolicyState` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PolicyState {
    #[serde(rename = "enabled")]
    Enabled,
    #[serde(rename = "unconfigured")]
    Unconfigured,
    #[serde(rename = "disabled")]
    Disabled,
}

impl PolicyState {
    /// Go `PolicyStateEnabled`.
    pub const ENABLED: Self = Self::Enabled;
    /// Go `PolicyStateUnconfigured`.
    pub const UNCONFIGURED: Self = Self::Unconfigured;
    /// Go `PolicyStateDisabled`.
    pub const DISABLED: Self = Self::Disabled;
}

/// Port of `ahptypes.McpAuthRequiredReason` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpAuthRequiredReason {
    #[serde(rename = "required")]
    Required,
    #[serde(rename = "insufficientScope")]
    InsufficientScope,
    #[serde(rename = "expired")]
    Expired,
}

impl McpAuthRequiredReason {
    /// Go `McpAuthRequiredReasonRequired`.
    pub const REQUIRED: Self = Self::Required;
    /// Go `McpAuthRequiredReasonInsufficientScope`.
    pub const INSUFFICIENT_SCOPE: Self = Self::InsufficientScope;
    /// Go `McpAuthRequiredReasonExpired`.
    pub const EXPIRED: Self = Self::Expired;
}

/// Port of `ahptypes.ChatInputAnswerValueKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatInputAnswerValueKind {
    #[serde(rename = "selected-many")]
    SelectedMany,
    #[serde(rename = "number")]
    Number,
    #[serde(rename = "selected")]
    Selected,
    #[serde(rename = "text")]
    Text,
    #[serde(rename = "boolean")]
    Boolean,
}

impl ChatInputAnswerValueKind {
    /// Go `ChatInputAnswerValueKindSelectedMany`.
    pub const SELECTED_MANY: Self = Self::SelectedMany;
    /// Go `ChatInputAnswerValueKindNumber`.
    pub const NUMBER: Self = Self::Number;
    /// Go `ChatInputAnswerValueKindSelected`.
    pub const SELECTED: Self = Self::Selected;
    /// Go `ChatInputAnswerValueKindText`.
    pub const TEXT: Self = Self::Text;
    /// Go `ChatInputAnswerValueKindBoolean`.
    pub const BOOLEAN: Self = Self::Boolean;
}

/// Port of `ahptypes.AutomationRunOriginKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationRunOriginKind {
    #[serde(rename = "trigger")]
    Trigger,
    #[serde(rename = "manual")]
    Manual,
}

impl AutomationRunOriginKind {
    /// Go `AutomationRunOriginKindTrigger`.
    pub const TRIGGER: Self = Self::Trigger;
    /// Go `AutomationRunOriginKindManual`.
    pub const MANUAL: Self = Self::Manual;
}

/// Port of `ahptypes.AutomationTriggerKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationTriggerKind {
    #[serde(rename = "event")]
    Event,
    #[serde(rename = "schedule")]
    Schedule,
}

impl AutomationTriggerKind {
    /// Go `AutomationTriggerKindEvent`.
    pub const EVENT: Self = Self::Event;
    /// Go `AutomationTriggerKindSchedule`.
    pub const SCHEDULE: Self = Self::Schedule;
}

/// Port of `ahptypes.SessionOriginKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionOriginKind {
    #[serde(rename = "automation")]
    Automation,
}

impl SessionOriginKind {
    /// Go `SessionOriginKindAutomation`.
    pub const AUTOMATION: Self = Self::Automation;
}

/// Port of `ahptypes.ToolCallRiskAssessmentKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCallRiskAssessmentKind {
    #[serde(rename = "judge")]
    Judge,
}

impl ToolCallRiskAssessmentKind {
    /// Go `ToolCallRiskAssessmentKindJudge`.
    pub const JUDGE: Self = Self::Judge;
}

/// Port of `ahptypes.ChatInputAnswerState` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatInputAnswerState {
    #[serde(rename = "draft")]
    Draft,
    #[serde(rename = "skipped")]
    Skipped,
    #[serde(rename = "submitted")]
    Submitted,
}

impl ChatInputAnswerState {
    /// Go `ChatInputAnswerStateDraft`.
    pub const DRAFT: Self = Self::Draft;
    /// Go `ChatInputAnswerStateSkipped`.
    pub const SKIPPED: Self = Self::Skipped;
    /// Go `ChatInputAnswerStateSubmitted`.
    pub const SUBMITTED: Self = Self::Submitted;
}

/// Port of `ahptypes.ToolResultContentType` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolResultContentType {
    #[serde(rename = "text")]
    Text,
    #[serde(rename = "embeddedResource")]
    EmbeddedResource,
    #[serde(rename = "fileEdit")]
    FileEdit,
    #[serde(rename = "resource")]
    Resource,
    #[serde(rename = "terminal")]
    Terminal,
    #[serde(rename = "subagent")]
    Subagent,
}

impl ToolResultContentType {
    /// Go `ToolResultContentTypeText`.
    pub const TEXT: Self = Self::Text;
    /// Go `ToolResultContentTypeEmbeddedResource`.
    pub const EMBEDDED_RESOURCE: Self = Self::EmbeddedResource;
    /// Go `ToolResultContentTypeFileEdit`.
    pub const FILE_EDIT: Self = Self::FileEdit;
    /// Go `ToolResultContentTypeResource`.
    pub const RESOURCE: Self = Self::Resource;
    /// Go `ToolResultContentTypeTerminal`.
    pub const TERMINAL: Self = Self::Terminal;
    /// Go `ToolResultContentTypeSubagent`.
    pub const SUBAGENT: Self = Self::Subagent;
}

/// Port of `ahptypes.ToolCallStatus` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCallStatus {
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "pending-confirmation")]
    PendingConfirmation,
    #[serde(rename = "completed")]
    Completed,
    #[serde(rename = "streaming")]
    Streaming,
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "auth-required")]
    AuthRequired,
    #[serde(rename = "pending-result-confirmation")]
    PendingResultConfirmation,
}

impl ToolCallStatus {
    /// Go `ToolCallStatusRunning`.
    pub const RUNNING: Self = Self::Running;
    /// Go `ToolCallStatusPendingConfirmation`.
    pub const PENDING_CONFIRMATION: Self = Self::PendingConfirmation;
    /// Go `ToolCallStatusCompleted`.
    pub const COMPLETED: Self = Self::Completed;
    /// Go `ToolCallStatusStreaming`.
    pub const STREAMING: Self = Self::Streaming;
    /// Go `ToolCallStatusCancelled`.
    pub const CANCELLED: Self = Self::Cancelled;
    /// Go `ToolCallStatusAuthRequired`.
    pub const AUTH_REQUIRED: Self = Self::AuthRequired;
    /// Go `ToolCallStatusPendingResultConfirmation`.
    pub const PENDING_RESULT_CONFIRMATION: Self = Self::PendingResultConfirmation;
}

/// Port of `ahptypes.AutomationDisableConditionKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationDisableConditionKind {
    #[serde(rename = "afterRuns")]
    AfterRuns,
    #[serde(rename = "afterDate")]
    AfterDate,
}

impl AutomationDisableConditionKind {
    /// Go `AutomationDisableConditionKindAfterRuns`.
    pub const AFTER_RUNS: Self = Self::AfterRuns;
    /// Go `AutomationDisableConditionKindAfterDate`.
    pub const AFTER_DATE: Self = Self::AfterDate;
}

/// Port of `ahptypes.TurnState` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TurnState {
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "complete")]
    Complete,
}

impl TurnState {
    /// Go `TurnStateCancelled`.
    pub const CANCELLED: Self = Self::Cancelled;
    /// Go `TurnStateError`.
    pub const ERROR: Self = Self::Error;
    /// Go `TurnStateComplete`.
    pub const COMPLETE: Self = Self::Complete;
}

/// Port of `ahptypes.ChannelRecoveryKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChannelRecoveryKind {
    #[serde(rename = "snapshot")]
    Snapshot,
    #[serde(rename = "replay")]
    Replay,
    #[serde(rename = "live")]
    Live,
}

impl ChannelRecoveryKind {
    /// Go `ChannelRecoveryKindSnapshot`.
    pub const SNAPSHOT: Self = Self::Snapshot;
    /// Go `ChannelRecoveryKindReplay`.
    pub const REPLAY: Self = Self::Replay;
    /// Go `ChannelRecoveryKindLive`.
    pub const LIVE: Self = Self::Live;
}

/// Port of `ahptypes.CustomizationType` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CustomizationType {
    #[serde(rename = "mcpServer")]
    McpServer,
    #[serde(rename = "skill")]
    Skill,
    #[serde(rename = "plugin")]
    Plugin,
    #[serde(rename = "prompt")]
    Prompt,
    #[serde(rename = "hook")]
    Hook,
    #[serde(rename = "rule")]
    Rule,
    #[serde(rename = "agent")]
    Agent,
    #[serde(rename = "directory")]
    Directory,
}

impl CustomizationType {
    /// Go `CustomizationTypeMcpServer`.
    pub const MCP_SERVER: Self = Self::McpServer;
    /// Go `CustomizationTypeSkill`.
    pub const SKILL: Self = Self::Skill;
    /// Go `CustomizationTypePlugin`.
    pub const PLUGIN: Self = Self::Plugin;
    /// Go `CustomizationTypePrompt`.
    pub const PROMPT: Self = Self::Prompt;
    /// Go `CustomizationTypeHook`.
    pub const HOOK: Self = Self::Hook;
    /// Go `CustomizationTypeRule`.
    pub const RULE: Self = Self::Rule;
    /// Go `CustomizationTypeAgent`.
    pub const AGENT: Self = Self::Agent;
    /// Go `CustomizationTypeDirectory`.
    pub const DIRECTORY: Self = Self::Directory;
}

/// Port of `ahptypes.AutomationMisfirePolicy` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationMisfirePolicy {
    #[serde(rename = "skip")]
    Skip,
    #[serde(rename = "runOnce")]
    RunOnce,
}

impl AutomationMisfirePolicy {
    /// Go `AutomationMisfirePolicySkip`.
    pub const SKIP: Self = Self::Skip;
    /// Go `AutomationMisfirePolicyRunOnce`.
    pub const RUN_ONCE: Self = Self::RunOnce;
}

/// Port of `ahptypes.ChatInputResponseKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatInputResponseKind {
    #[serde(rename = "decline")]
    Decline,
    #[serde(rename = "cancel")]
    Cancel,
    #[serde(rename = "accept")]
    Accept,
}

impl ChatInputResponseKind {
    /// Go `ChatInputResponseKindDecline`.
    pub const DECLINE: Self = Self::Decline;
    /// Go `ChatInputResponseKindCancel`.
    pub const CANCEL: Self = Self::Cancel;
    /// Go `ChatInputResponseKindAccept`.
    pub const ACCEPT: Self = Self::Accept;
}

/// Port of `ahptypes.SessionInputRequestKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionInputRequestKind {
    #[serde(rename = "chatInput")]
    ChatInput,
    #[serde(rename = "toolConfirmation")]
    ToolConfirmation,
    #[serde(rename = "toolClientExecution")]
    ToolClientExecution,
    #[serde(rename = "toolAuthentication")]
    ToolAuthentication,
}

impl SessionInputRequestKind {
    /// Go `SessionInputRequestKindChatInput`.
    pub const CHAT_INPUT: Self = Self::ChatInput;
    /// Go `SessionInputRequestKindToolConfirmation`.
    pub const TOOL_CONFIRMATION: Self = Self::ToolConfirmation;
    /// Go `SessionInputRequestKindToolClientExecution`.
    pub const TOOL_CLIENT_EXECUTION: Self = Self::ToolClientExecution;
    /// Go `SessionInputRequestKindToolAuthentication`.
    pub const TOOL_AUTHENTICATION: Self = Self::ToolAuthentication;
}

/// Port of `ahptypes.ConfirmationOptionKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConfirmationOptionKind {
    #[serde(rename = "deny")]
    Deny,
    #[serde(rename = "approve")]
    Approve,
}

impl ConfirmationOptionKind {
    /// Go `ConfirmationOptionKindDeny`.
    pub const DENY: Self = Self::Deny;
    /// Go `ConfirmationOptionKindApprove`.
    pub const APPROVE: Self = Self::Approve;
}

/// Port of `ahptypes.ToolCallCancellationReason` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCallCancellationReason {
    #[serde(rename = "skipped")]
    Skipped,
    #[serde(rename = "result-denied")]
    ResultDenied,
    #[serde(rename = "denied")]
    Denied,
}

impl ToolCallCancellationReason {
    /// Go `ToolCallCancellationReasonSkipped`.
    pub const SKIPPED: Self = Self::Skipped;
    /// Go `ToolCallCancellationReasonResultDenied`.
    pub const RESULT_DENIED: Self = Self::ResultDenied;
    /// Go `ToolCallCancellationReasonDenied`.
    pub const DENIED: Self = Self::Denied;
}

/// Port of `ahptypes.MessageAttachmentKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MessageAttachmentKind {
    #[serde(rename = "chat")]
    Chat,
    #[serde(rename = "annotations")]
    Annotations,
    #[serde(rename = "resource")]
    Resource,
    #[serde(rename = "simple")]
    Simple,
    #[serde(rename = "embeddedResource")]
    EmbeddedResource,
}

impl MessageAttachmentKind {
    /// Go `MessageAttachmentKindChat`.
    pub const CHAT: Self = Self::Chat;
    /// Go `MessageAttachmentKindAnnotations`.
    pub const ANNOTATIONS: Self = Self::Annotations;
    /// Go `MessageAttachmentKindResource`.
    pub const RESOURCE: Self = Self::Resource;
    /// Go `MessageAttachmentKindSimple`.
    pub const SIMPLE: Self = Self::Simple;
    /// Go `MessageAttachmentKindEmbeddedResource`.
    pub const EMBEDDED_RESOURCE: Self = Self::EmbeddedResource;
}

/// Port of `ahptypes.ChangesetStatus` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangesetStatus {
    #[serde(rename = "computing")]
    Computing,
    #[serde(rename = "recomputing")]
    Recomputing,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "ready")]
    Ready,
}

impl ChangesetStatus {
    /// Go `ChangesetStatusComputing`.
    pub const COMPUTING: Self = Self::Computing;
    /// Go `ChangesetStatusRecomputing`.
    pub const RECOMPUTING: Self = Self::Recomputing;
    /// Go `ChangesetStatusError`.
    pub const ERROR: Self = Self::Error;
    /// Go `ChangesetStatusReady`.
    pub const READY: Self = Self::Ready;
}

/// Port of `ahptypes.ResponsePartKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResponsePartKind {
    #[serde(rename = "markdown")]
    Markdown,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "contentRef")]
    ContentRef,
    #[serde(rename = "systemNotification")]
    SystemNotification,
    #[serde(rename = "inputRequest")]
    InputRequest,
    #[serde(rename = "toolCall")]
    ToolCall,
    #[serde(rename = "reasoning")]
    Reasoning,
}

impl ResponsePartKind {
    /// Go `ResponsePartKindMarkdown`.
    pub const MARKDOWN: Self = Self::Markdown;
    /// Go `ResponsePartKindError`.
    pub const ERROR: Self = Self::Error;
    /// Go `ResponsePartKindContentRef`.
    pub const CONTENT_REF: Self = Self::ContentRef;
    /// Go `ResponsePartKindSystemNotification`.
    pub const SYSTEM_NOTIFICATION: Self = Self::SystemNotification;
    /// Go `ResponsePartKindInputRequest`.
    pub const INPUT_REQUEST: Self = Self::InputRequest;
    /// Go `ResponsePartKindToolCall`.
    pub const TOOL_CALL: Self = Self::ToolCall;
    /// Go `ResponsePartKindReasoning`.
    pub const REASONING: Self = Self::Reasoning;
}

/// Port of `ahptypes.MessageKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MessageKind {
    #[serde(rename = "systemNotification")]
    SystemNotification,
    #[serde(rename = "agent")]
    Agent,
    #[serde(rename = "automation")]
    Automation,
    #[serde(rename = "tool")]
    Tool,
    #[serde(rename = "user")]
    User,
}

impl MessageKind {
    /// Go `MessageKindSystemNotification`.
    pub const SYSTEM_NOTIFICATION: Self = Self::SystemNotification;
    /// Go `MessageKindAgent`.
    pub const AGENT: Self = Self::Agent;
    /// Go `MessageKindAutomation`.
    pub const AUTOMATION: Self = Self::Automation;
    /// Go `MessageKindTool`.
    pub const TOOL: Self = Self::Tool;
    /// Go `MessageKindUser`.
    pub const USER: Self = Self::User;
}

/// Port of `ahptypes.ToolCallRiskAssessmentStatus` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCallRiskAssessmentStatus {
    #[serde(rename = "complete")]
    Complete,
    #[serde(rename = "loading")]
    Loading,
}

impl ToolCallRiskAssessmentStatus {
    /// Go `ToolCallRiskAssessmentStatusComplete`.
    pub const COMPLETE: Self = Self::Complete;
    /// Go `ToolCallRiskAssessmentStatusLoading`.
    pub const LOADING: Self = Self::Loading;
}

/// Port of `ahptypes.ChatOriginKind` (`state.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatOriginKind {
    #[serde(rename = "tool")]
    Tool,
    #[serde(rename = "fork")]
    Fork,
    #[serde(rename = "sideChat")]
    SideChat,
    #[serde(rename = "user")]
    User,
}

impl ChatOriginKind {
    /// Go `ChatOriginKindTool`.
    pub const TOOL: Self = Self::Tool;
    /// Go `ChatOriginKindFork`.
    pub const FORK: Self = Self::Fork;
    /// Go `ChatOriginKindSideChat`.
    pub const SIDE_CHAT: Self = Self::SideChat;
    /// Go `ChatOriginKindUser`.
    pub const USER: Self = Self::User;
}

/// Port of `ahptypes.ChangesetFileStatus` (`state.generated.go`): bitset enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChangesetFileStatus(pub u32);

impl ChangesetFileStatus {
    /// Go `ChangesetFileStatusEditing`.
    pub const EDITING: Self = Self(1);
    /// Go `Has`: every flag in `other` is set in `self`.
    pub fn has(&self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    /// Go `Or`: the two bitsets combined.
    pub fn or(&self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Port of `ahptypes.SessionStatus` (`state.generated.go`): bitset enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionStatus(pub u32);

impl SessionStatus {
    /// Go `SessionStatusIsArchived`.
    pub const IS_ARCHIVED: Self = Self(64);
    /// Go `SessionStatusIdle`.
    pub const IDLE: Self = Self(1);
    /// Go `SessionStatusInProgress`.
    pub const IN_PROGRESS: Self = Self(8);
    /// Go `SessionStatusError`.
    pub const ERROR: Self = Self(2);
    /// Go `SessionStatusInputNeeded`.
    pub const INPUT_NEEDED: Self = Self(24);
    /// Go `SessionStatusIsRead`.
    pub const IS_READ: Self = Self(32);
    /// Go `Has`: every flag in `other` is set in `self`.
    pub fn has(&self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    /// Go `Or`: the two bitsets combined.
    pub fn or(&self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}
