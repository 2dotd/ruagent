// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use std::collections::BTreeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.ActiveTurn` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ActiveTurn {
    #[serde(default)]
    pub id: String,
    #[serde(default, rename = "startedAt")]
    pub started_at: String,
    #[serde(default)]
    pub message: Message,
    #[serde(default, rename = "responseParts")]
    pub response_parts: Vec<ResponsePart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
}

/// Port of `ahptypes.AgentCapabilities` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AgentCapabilities {
    #[serde(default, rename = "multipleChats", skip_serializing_if = "Option::is_none")]
    pub multiple_chats: Option<MultipleChatsCapability>,
    #[serde(default, rename = "multipleWorkingDirectories", skip_serializing_if = "Option::is_none")]
    pub multiple_working_directories: Option<MultipleWorkingDirectoriesCapability>,
}

/// Port of `ahptypes.AgentCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AgentCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, rename = "disableModelInvocation", skip_serializing_if = "Option::is_none")]
    pub disable_model_invocation: Option<bool>,
    #[serde(default, rename = "disableUserInvocation", skip_serializing_if = "Option::is_none")]
    pub disable_user_invocation: Option<bool>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AgentInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AgentInfo {
    #[serde(default)]
    pub provider: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub models: Vec<SessionModelInfo>,
    #[serde(default, rename = "protectedResources", skip_serializing_if = "Vec::is_empty")]
    pub protected_resources: Vec<ProtectedResourceMetadata>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<Customization>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<AgentCapabilities>,
}

/// Port of `ahptypes.AgentSelection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AgentSelection {
    #[serde(default)]
    pub uri: URI,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AhpMcpUiHostCapabilities` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AhpMcpUiHostCapabilities {
    #[serde(default, rename = "serverTools", skip_serializing_if = "Option::is_none")]
    pub server_tools: Option<serde_json::Value>,
    #[serde(default, rename = "serverResources", skip_serializing_if = "Option::is_none")]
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

/// Port of `ahptypes.Annotation` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Annotation {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub origin: AnnotationOrigin,
    #[serde(default)]
    pub resource: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub entries: Vec<AnnotationEntry>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AnnotationEntry` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: StringOrMarkdown,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AnnotationOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationOrigin {
    #[serde(default)]
    pub session: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<URI>,
    #[serde(default, rename = "turnId", skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

/// Port of `ahptypes.AnnotationsState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationsState {
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

/// Port of `ahptypes.AnnotationsSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationsSummary {
    #[serde(default)]
    pub resource: URI,
    #[serde(default, rename = "annotationCount")]
    pub annotation_count: i64,
    #[serde(default, rename = "entryCount")]
    pub entry_count: i64,
}

/// Port of `ahptypes.AutomationAfterDateCondition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationAfterDateCondition {
    #[serde(default)]
    pub kind: AutomationDisableConditionKind,
    #[serde(default)]
    pub date: String,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationAfterRunsCondition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationAfterRunsCondition {
    #[serde(default)]
    pub kind: AutomationDisableConditionKind,
    #[serde(default)]
    pub max: i64,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationCancelledRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationCancelledRunLifecycle {
    #[serde(default)]
    pub status: AutomationRunStatus,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
    #[serde(default, rename = "startedAt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, rename = "completedAt")]
    pub completed_at: String,
}

/// Port of `ahptypes.AutomationCompletedRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationCompletedRunLifecycle {
    #[serde(default)]
    pub status: AutomationRunStatus,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
    #[serde(default, rename = "startedAt")]
    pub started_at: String,
    #[serde(default, rename = "completedAt")]
    pub completed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
}

/// Port of `ahptypes.AutomationDefinition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationDefinition {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub message: Message,
    #[serde(default)]
    pub session: AutomationSessionTemplate,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub triggers: Vec<AutomationTrigger>,
    #[serde(default, rename = "disableConditions", skip_serializing_if = "Option::is_none")]
    pub disable_conditions: Option<Vec<AutomationDisableCondition>>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationDefinitionPatch` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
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
    #[serde(default, rename = "disableConditions", skip_serializing_if = "Option::is_none")]
    pub disable_conditions: Option<Vec<AutomationDisableCondition>>,
    #[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<BTreeMap<String, serde_json::Value>>,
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationDisableCondition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for AutomationDisableCondition {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.AutomationEntry` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationEntry {
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub definition: AutomationDefinition,
    #[serde(default, rename = "nextRunAt", skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<String>,
    #[serde(default, rename = "runCount", skip_serializing_if = "Option::is_none")]
    pub run_count: Option<i64>,
    #[serde(default)]
    pub runs: Vec<AutomationRunSummary>,
    #[serde(default, rename = "runsNextCursor", skip_serializing_if = "Option::is_none")]
    pub runs_next_cursor: Option<String>,
    #[serde(default)]
    pub operations: Vec<AutomationOperation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<PluginCustomization>,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
    #[serde(default, rename = "modifiedAt")]
    pub modified_at: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationEventTrigger` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationEventTrigger {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: AutomationTriggerKind,
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub events: Vec<AutomationTriggerEventDefinition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationFailedRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationFailedRunLifecycle {
    #[serde(default)]
    pub status: AutomationRunStatus,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
    #[serde(default, rename = "startedAt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, rename = "completedAt")]
    pub completed_at: String,
    #[serde(default)]
    pub error: ErrorInfo,
}

/// Port of `ahptypes.AutomationManualRunOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationManualRunOrigin {
    #[serde(default)]
    pub kind: AutomationRunOriginKind,
}

/// Port of `ahptypes.AutomationPendingRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationPendingRunLifecycle {
    #[serde(default)]
    pub status: AutomationRunStatus,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationRunLifecycle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for AutomationRunLifecycle {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationRunOrigin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for AutomationRunOrigin {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.AutomationRunState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunState {
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub automation: URI,
    #[serde(default)]
    pub origin: AutomationRunOrigin,
    #[serde(default)]
    pub lifecycle: AutomationRunLifecycle,
    #[serde(default)]
    pub sessions: Vec<URI>,
    #[serde(default, rename = "primarySession", skip_serializing_if = "Option::is_none")]
    pub primary_session: Option<URI>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationRunSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunSummary {
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub automation: URI,
    #[serde(default)]
    pub origin: AutomationRunOrigin,
    #[serde(default)]
    pub lifecycle: AutomationRunLifecycle,
    #[serde(default, rename = "primarySession", skip_serializing_if = "Option::is_none")]
    pub primary_session: Option<URI>,
    #[serde(default, rename = "sessionCount")]
    pub session_count: i64,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationRunningRunLifecycle` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunningRunLifecycle {
    #[serde(default)]
    pub status: AutomationRunStatus,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
    #[serde(default, rename = "startedAt")]
    pub started_at: String,
}

/// Port of `ahptypes.AutomationSchedule` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationSchedule {
    #[serde(default)]
    pub expression: String,
    #[serde(default, rename = "timeZone")]
    pub time_zone: String,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationScheduleTrigger` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationScheduleTrigger {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: AutomationTriggerKind,
    #[serde(default)]
    pub schedule: AutomationSchedule,
    #[serde(default, rename = "misfirePolicy", skip_serializing_if = "Option::is_none")]
    pub misfire_policy: Option<AutomationMisfirePolicy>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationSessionOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationSessionOrigin {
    #[serde(default)]
    pub kind: SessionOriginKind,
    #[serde(default)]
    pub automation: URI,
    #[serde(default)]
    pub run: URI,
}

/// Port of `ahptypes.AutomationSessionTemplate` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationSessionTemplate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentSelection>,
    #[serde(default, rename = "workingDirectories", skip_serializing_if = "Vec::is_empty")]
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

/// Port of `ahptypes.AutomationState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationState {
    #[serde(default)]
    pub entries: Vec<AutomationEntry>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationTrigger {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for AutomationTrigger {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.AutomationTriggerEventDefinition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationTriggerEventDefinition {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationTriggeredRunOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationTriggeredRunOrigin {
    #[serde(default)]
    pub kind: AutomationRunOriginKind,
    #[serde(default, rename = "triggerId")]
    pub trigger_id: String,
    #[serde(default, rename = "scheduledFor", skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<String>,
    #[serde(default, rename = "catchUp", skip_serializing_if = "Option::is_none")]
    pub catch_up: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub event: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.BackgroundShellWork` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct BackgroundShellWork {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, rename = "startedAt")]
    pub started_at: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub kind: BackgroundWorkKind,
    #[serde(default)]
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<URI>,
}

/// Port of `ahptypes.BackgroundSubagentWork` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct BackgroundSubagentWork {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, rename = "startedAt")]
    pub started_at: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub kind: BackgroundWorkKind,
    #[serde(default)]
    pub chat: URI,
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

impl Default for BackgroundWork {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.CanvasReference` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CanvasReference {
    #[serde(default)]
    pub resource: URI,
}

/// Port of `ahptypes.CanvasState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CanvasState {
    #[serde(default, rename = "instanceId")]
    pub instance_id: String,
    #[serde(default, rename = "extensionId")]
    pub extension_id: String,
    #[serde(default, rename = "extensionName", skip_serializing_if = "Option::is_none")]
    pub extension_name: Option<String>,
    #[serde(default, rename = "canvasId")]
    pub canvas_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<URI>,
}

/// Port of `ahptypes.ChangesSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<i64>,
}

/// Port of `ahptypes.Changeset` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Changeset {
    #[serde(default)]
    pub label: String,
    #[serde(default, rename = "uriTemplate")]
    pub uri_template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, rename = "changeKind")]
    pub change_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ChangesetCapabilities>,
}

/// Port of `ahptypes.ChangesetCapabilities` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetCapabilities {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub review: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChangesetFile` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetFile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub edit: FileEdit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed: Option<bool>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ChangesetFileStatus>,
}

/// Port of `ahptypes.ChangesetOperation` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetOperation {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub scopes: Vec<ChangesetOperationScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<StringOrMarkdown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default)]
    pub status: ChangesetOperationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

/// Port of `ahptypes.ChangesetState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetState {
    #[serde(default)]
    pub status: ChangesetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    #[serde(default)]
    pub files: Vec<ChangesetFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<ChangesetOperation>,
}

/// Port of `ahptypes.ChannelFlowControl` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChannelFlowControl {
    #[serde(default, rename = "clientReceive")]
    pub client_receive: ChannelReceiveLimits,
    #[serde(default, rename = "hostReceive")]
    pub host_receive: ChannelReceiveLimits,
}

/// Port of `ahptypes.ChannelReceiveLimits` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChannelReceiveLimits {
    #[serde(default, rename = "windowBytes")]
    pub window_bytes: i64,
    #[serde(default, rename = "maxFrameBytes")]
    pub max_frame_bytes: i64,
}

/// Port of `ahptypes.ChatConfigState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatConfigState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<SessionConfigSchema>,
    #[serde(default)]
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatForkOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatForkOrigin {
    #[serde(default)]
    pub kind: ChatOriginKind,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for ChatInputAnswer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for ChatInputAnswer {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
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

impl Default for ChatInputAnswerValue {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ChatInputAnswered` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputAnswered {
    #[serde(default)]
    pub state: ChatInputAnswerState,
    #[serde(default)]
    pub value: ChatInputAnswerValue,
}

/// Port of `ahptypes.ChatInputBooleanAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputBooleanAnswerValue {
    #[serde(default)]
    pub kind: ChatInputAnswerValueKind,
    #[serde(default)]
    pub value: bool,
}

/// Port of `ahptypes.ChatInputBooleanQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputBooleanQuestion {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default)]
    pub kind: ChatInputQuestionKind,
    #[serde(default, rename = "defaultValue", skip_serializing_if = "Option::is_none")]
    pub default_value: Option<bool>,
}

/// Port of `ahptypes.ChatInputMultiSelectQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputMultiSelectQuestion {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default)]
    pub kind: ChatInputQuestionKind,
    #[serde(default)]
    pub options: Vec<ChatInputOption>,
    #[serde(default, rename = "allowFreeformInput", skip_serializing_if = "Option::is_none")]
    pub allow_freeform_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
}

/// Port of `ahptypes.ChatInputNumberAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputNumberAnswerValue {
    #[serde(default)]
    pub kind: ChatInputAnswerValueKind,
    #[serde(default)]
    pub value: f64,
}

/// Port of `ahptypes.ChatInputNumberQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputNumberQuestion {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default)]
    pub kind: ChatInputQuestionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, rename = "defaultValue", skip_serializing_if = "Option::is_none")]
    pub default_value: Option<f64>,
}

/// Port of `ahptypes.ChatInputOption` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputOption {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<bool>,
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

impl Default for ChatInputQuestion {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ChatInputRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputRequest {
    #[serde(default)]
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

/// Port of `ahptypes.ChatInputSelectedAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputSelectedAnswerValue {
    #[serde(default)]
    pub kind: ChatInputAnswerValueKind,
    #[serde(default)]
    pub value: String,
    #[serde(default, rename = "freeformValues", skip_serializing_if = "Vec::is_empty")]
    pub freeform_values: Vec<String>,
}

/// Port of `ahptypes.ChatInputSelectedManyAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputSelectedManyAnswerValue {
    #[serde(default)]
    pub kind: ChatInputAnswerValueKind,
    #[serde(default)]
    pub value: Vec<String>,
    #[serde(default, rename = "freeformValues", skip_serializing_if = "Vec::is_empty")]
    pub freeform_values: Vec<String>,
}

/// Port of `ahptypes.ChatInputSingleSelectQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputSingleSelectQuestion {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default)]
    pub kind: ChatInputQuestionKind,
    #[serde(default)]
    pub options: Vec<ChatInputOption>,
    #[serde(default, rename = "allowFreeformInput", skip_serializing_if = "Option::is_none")]
    pub allow_freeform_input: Option<bool>,
}

/// Port of `ahptypes.ChatInputSkipped` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputSkipped {
    #[serde(default)]
    pub state: ChatInputAnswerState,
    #[serde(default, rename = "freeformValues", skip_serializing_if = "Vec::is_empty")]
    pub freeform_values: Vec<String>,
}

/// Port of `ahptypes.ChatInputTextAnswerValue` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputTextAnswerValue {
    #[serde(default)]
    pub kind: ChatInputAnswerValueKind,
    #[serde(default)]
    pub value: String,
}

/// Port of `ahptypes.ChatInputTextQuestion` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputTextQuestion {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default)]
    pub kind: ChatInputQuestionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    #[serde(default, rename = "defaultValue", skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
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

impl Default for ChatOrigin {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ChatSideChatOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatSideChatOrigin {
    #[serde(default)]
    pub kind: ChatOriginKind,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SideChatSelection>,
}

/// Port of `ahptypes.ChatState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatState {
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, rename = "modifiedAt")]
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
    #[serde(default, rename = "workingDirectories", skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<Changeset>,
    #[serde(default, rename = "backgroundWork", skip_serializing_if = "Option::is_none")]
    pub background_work: Option<Vec<BackgroundWork>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvases: Vec<CanvasReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ChatConfigState>,
    #[serde(default)]
    pub turns: Vec<Turn>,
    #[serde(default, rename = "turnsNextCursor", skip_serializing_if = "Option::is_none")]
    pub turns_next_cursor: Option<String>,
    #[serde(default, rename = "activeTurn", skip_serializing_if = "Option::is_none")]
    pub active_turn: Option<ActiveTurn>,
    #[serde(default, rename = "steeringMessage", skip_serializing_if = "Option::is_none")]
    pub steering_message: Option<PendingMessage>,
    #[serde(default, rename = "queuedMessages", skip_serializing_if = "Vec::is_empty")]
    pub queued_messages: Vec<PendingMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Message>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatSummary {
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, rename = "modifiedAt")]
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
    #[serde(default, rename = "workingDirectories", skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
}

/// Port of `ahptypes.ChatToolOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolOrigin {
    #[serde(default)]
    pub kind: ChatOriginKind,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
}

/// Port of `ahptypes.ChatUserOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatUserOrigin {
    #[serde(default)]
    pub kind: ChatOriginKind,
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

impl Default for ChildCustomization {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ClientPluginCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ClientPluginCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "clientId", skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<CustomizationLoadState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildCustomization>,
    #[serde(default)]
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enablement: Vec<CustomizationEnablement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default, rename = "childEnablement", skip_serializing_if = "BTreeMap::is_empty")]
    pub child_enablement: BTreeMap<String, Vec<CustomizationEnablement>>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ConfigPropertySchema` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ConfigPropertySchema {
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub r#enum: Vec<serde_json::Value>,
    #[serde(default, rename = "enumLabels", skip_serializing_if = "Vec::is_empty")]
    pub enum_labels: Vec<String>,
    #[serde(default, rename = "enumDescriptions", skip_serializing_if = "Vec::is_empty")]
    pub enum_descriptions: Vec<String>,
    #[serde(default, rename = "readOnly", skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<ConfigPropertySchema>>,
    #[serde(default, rename = "minItems", skip_serializing_if = "Option::is_none")]
    pub min_items: Option<i64>,
    #[serde(default, rename = "maxItems", skip_serializing_if = "Option::is_none")]
    pub max_items: Option<i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ConfigPropertySchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(default, rename = "additionalProperties", skip_serializing_if = "Option::is_none")]
    pub additional_properties: Option<Box<ConfigPropertySchema>>,
}

/// Port of `ahptypes.ConfigSchema` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ConfigSchema {
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub properties: BTreeMap<String, ConfigPropertySchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
}

/// Port of `ahptypes.ConfirmationOption` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ConfirmationOption {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: ConfirmationOptionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<i64>,
}

/// Port of `ahptypes.ContentRef` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ContentRef {
    #[serde(default)]
    pub uri: URI,
    #[serde(default, rename = "sizeHint", skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<i64>,
    #[serde(default, rename = "contentType", skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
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

impl Default for Customization {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.CustomizationDegradedState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomizationDegradedState {
    #[serde(default)]
    pub kind: CustomizationLoadStatus,
    #[serde(default)]
    pub message: String,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for CustomizationEnablement {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for CustomizationEnablement {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.CustomizationEnablementGlobal` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomizationEnablementGlobal {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub enabled: bool,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CustomizationEnablementSession` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomizationEnablementSession {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub enabled: bool,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CustomizationEnablementWorkspace` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomizationEnablementWorkspace {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub enabled: bool,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CustomizationErrorState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomizationErrorState {
    #[serde(default)]
    pub kind: CustomizationLoadStatus,
    #[serde(default)]
    pub message: String,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for CustomizationLoadState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for CustomizationLoadState {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.CustomizationLoadedState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomizationLoadedState {
    #[serde(default)]
    pub kind: CustomizationLoadStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CustomizationLoadingState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomizationLoadingState {
    #[serde(default)]
    pub kind: CustomizationLoadStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.DirectoryCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DirectoryCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "clientId", skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<CustomizationLoadState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildCustomization>,
    #[serde(default)]
    pub r#type: CustomizationType,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub contents: CustomizationType,
    #[serde(default)]
    pub writable: bool,
}

/// Port of `ahptypes.EmptyState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct EmptyState {
}

/// Port of `ahptypes.ErrorInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ErrorInfo {
    #[serde(default, rename = "errorType")]
    pub error_type: String,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ErrorResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ErrorResponsePart {
    #[serde(default)]
    pub kind: ResponsePartKind,
    #[serde(default)]
    pub error: ErrorInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumable: Option<bool>,
}

/// Port of `ahptypes.FileEdit` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FileEdit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<FileEditSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<FileEditSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<FileEditDiffStats>,
}

/// Port of `ahptypes.FileEditCollection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FileEditCollection {
    #[serde(default)]
    pub items: Vec<FileEdit>,
}

/// Port of `ahptypes.FileEditDiffStats` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FileEditDiffStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<i64>,
}

/// Port of `ahptypes.FileEditSide` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FileEditSide {
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub content: ContentRef,
}

/// Port of `ahptypes.HookCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HookCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub r#type: CustomizationType,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.Icon` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Icon {
    #[serde(default)]
    pub src: URI,
    #[serde(default, rename = "contentType", skip_serializing_if = "Option::is_none")]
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

/// Port of `ahptypes.InputRequestResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct InputRequestResponsePart {
    #[serde(default)]
    pub kind: ResponsePartKind,
    #[serde(default)]
    pub request: ChatInputRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<ChatInputResponseKind>,
}

/// Port of `ahptypes.MarkdownResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MarkdownResponsePart {
    #[serde(default)]
    pub kind: ResponsePartKind,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub content: String,
}

/// Port of `ahptypes.McpAuthRequirement` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpAuthRequirement {
    #[serde(default)]
    pub reason: McpAuthRequiredReason,
    #[serde(default, rename = "oauthClient", skip_serializing_if = "Option::is_none")]
    pub oauth_client: Option<McpOAuthClient>,
    #[serde(default)]
    pub resource: ProtectedResourceMetadata,
    #[serde(default, rename = "requiredScopes", skip_serializing_if = "Vec::is_empty")]
    pub required_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpOAuthClient` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpOAuthClient {
    #[serde(default, rename = "clientId")]
    pub client_id: String,
    #[serde(default, rename = "clientSecret", skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerAuthRequiredState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpServerAuthRequiredState {
    #[serde(default)]
    pub reason: McpAuthRequiredReason,
    #[serde(default, rename = "oauthClient", skip_serializing_if = "Option::is_none")]
    pub oauth_client: Option<McpOAuthClient>,
    #[serde(default)]
    pub resource: ProtectedResourceMetadata,
    #[serde(default, rename = "requiredScopes", skip_serializing_if = "Vec::is_empty")]
    pub required_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub kind: McpServerStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpServerCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enablement: Vec<CustomizationEnablement>,
    #[serde(default)]
    pub state: McpServerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<URI>,
    #[serde(default, rename = "mcpApp", skip_serializing_if = "Option::is_none")]
    pub mcp_app: Option<McpServerCustomizationApps>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SkillCustomization>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerCustomizationApps` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpServerCustomizationApps {
    #[serde(default)]
    pub capabilities: AhpMcpUiHostCapabilities,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerErrorState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpServerErrorState {
    #[serde(default)]
    pub kind: McpServerStatus,
    #[serde(default)]
    pub error: ErrorInfo,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerReadyState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpServerReadyState {
    #[serde(default)]
    pub kind: McpServerStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.McpServerStartingState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpServerStartingState {
    #[serde(default)]
    pub kind: McpServerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking: Option<bool>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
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

impl Default for McpServerState {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.McpServerStoppedState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpServerStoppedState {
    #[serde(default)]
    pub kind: McpServerStatus,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.Message` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Message {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub origin: MessageOrigin,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<MessageAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentSelection>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MessageAnnotationsAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MessageAnnotationsAttachment {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "displayKind", skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: MessageAttachmentKind,
    #[serde(default)]
    pub resource: URI,
    #[serde(default, rename = "annotationIds", skip_serializing_if = "Vec::is_empty")]
    pub annotation_ids: Vec<String>,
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

impl Default for MessageAttachment {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.MessageChatAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MessageChatAttachment {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "displayKind", skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: MessageAttachmentKind,
    #[serde(default)]
    pub resource: URI,
    #[serde(default, rename = "endTurn", skip_serializing_if = "Option::is_none")]
    pub end_turn: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MessageEmbeddedResourceAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MessageEmbeddedResourceAttachment {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "displayKind", skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: MessageAttachmentKind,
    #[serde(default)]
    pub data: String,
    #[serde(default, rename = "contentType")]
    pub content_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<TextSelection>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MessageOrigin` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MessageOrigin {
    #[serde(default)]
    pub kind: MessageKind,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MessageResourceAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MessageResourceAttachment {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "displayKind", skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: URI,
    #[serde(default, rename = "sizeHint", skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<i64>,
    #[serde(default, rename = "contentType", skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default)]
    pub r#type: MessageAttachmentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<TextSelection>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ModelSelection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelSelection {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MultipleChatsCapability` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MultipleChatsCapability {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<bool>,
    #[serde(default, rename = "sideChat", skip_serializing_if = "Option::is_none")]
    pub side_chat: Option<bool>,
}

/// Port of `ahptypes.MultipleWorkingDirectoriesCapability` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MultipleWorkingDirectoriesCapability {
    #[serde(default, rename = "immutablePrimary", skip_serializing_if = "Option::is_none")]
    pub immutable_primary: Option<bool>,
    #[serde(default, rename = "primaryReplacement", skip_serializing_if = "Option::is_none")]
    pub primary_replacement: Option<bool>,
}

/// Port of `ahptypes.PendingMessage` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PendingMessage {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PendingMessageKind>,
    #[serde(default)]
    pub message: Message,
}

/// Port of `ahptypes.PluginCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PluginCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "clientId", skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<CustomizationLoadState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildCustomization>,
    #[serde(default)]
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

/// Port of `ahptypes.ProjectInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ProjectInfo {
    #[serde(default)]
    pub uri: URI,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
}

/// Port of `ahptypes.PromptCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PromptCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ProtectedResourceMetadata` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ProtectedResourceMetadata {
    #[serde(default)]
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

/// Port of `ahptypes.ReasoningResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReasoningResponsePart {
    #[serde(default)]
    pub kind: ResponsePartKind,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, rename = "startedAt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
}

/// Port of `ahptypes.ResourceChange` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceChange {
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub r#type: ResourceChangeType,
}

/// Port of `ahptypes.ResourceResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceResponsePart {
    #[serde(default)]
    pub uri: URI,
    #[serde(default, rename = "sizeHint", skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<i64>,
    #[serde(default, rename = "contentType", skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default)]
    pub kind: ResponsePartKind,
}

/// Port of `ahptypes.ResourceWatchState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceWatchState {
    #[serde(default)]
    pub root: URI,
    #[serde(default)]
    pub recursive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excludes: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub includes: Option<serde_json::Value>,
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

impl Default for ResponsePart {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ResumedChannelSubscription` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResumedChannelSubscription {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "flowControl")]
    pub flow_control: ChannelFlowControl,
    #[serde(default)]
    pub recovery: ChannelRecoveryKind,
}

/// Port of `ahptypes.RootConfigState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RootConfigState {
    #[serde(default)]
    pub schema: ConfigSchema,
    #[serde(default)]
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.RootState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RootState {
    #[serde(default)]
    pub agents: Vec<AgentInfo>,
    #[serde(default, rename = "activeSessions", skip_serializing_if = "Option::is_none")]
    pub active_sessions: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<TerminalInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<RootConfigState>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.RuleCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RuleCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, rename = "alwaysApply", skip_serializing_if = "Option::is_none")]
    pub always_apply: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub globs: Vec<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SessionActiveClient` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionActiveClient {
    #[serde(default, rename = "clientId")]
    pub client_id: String,
    #[serde(default, rename = "displayName", skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub tools: Vec<ToolDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<ClientPluginCustomization>,
}

/// Port of `ahptypes.SessionChatInputRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionChatInputRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat: URI,
    #[serde(default)]
    pub kind: SessionInputRequestKind,
    #[serde(default)]
    pub request: ChatInputRequest,
}

/// Port of `ahptypes.SessionChatSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionChatSummary {
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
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

/// Port of `ahptypes.SessionConfigPropertySchema` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionConfigPropertySchema {
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub r#enum: Vec<serde_json::Value>,
    #[serde(default, rename = "enumLabels", skip_serializing_if = "Vec::is_empty")]
    pub enum_labels: Vec<String>,
    #[serde(default, rename = "enumDescriptions", skip_serializing_if = "Vec::is_empty")]
    pub enum_descriptions: Vec<String>,
    #[serde(default, rename = "readOnly", skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<ConfigPropertySchema>,
    #[serde(default, rename = "minItems", skip_serializing_if = "Option::is_none")]
    pub min_items: Option<i64>,
    #[serde(default, rename = "maxItems", skip_serializing_if = "Option::is_none")]
    pub max_items: Option<i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, ConfigPropertySchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(default, rename = "additionalProperties", skip_serializing_if = "Option::is_none")]
    pub additional_properties: Option<ConfigPropertySchema>,
    #[serde(default, rename = "enumDynamic", skip_serializing_if = "Option::is_none")]
    pub enum_dynamic: Option<bool>,
    #[serde(default, rename = "sessionMutable", skip_serializing_if = "Option::is_none")]
    pub session_mutable: Option<bool>,
    #[serde(default, rename = "chatMutable", skip_serializing_if = "Option::is_none")]
    pub chat_mutable: Option<bool>,
}

/// Port of `ahptypes.SessionConfigSchema` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionConfigSchema {
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub properties: BTreeMap<String, SessionConfigPropertySchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
}

/// Port of `ahptypes.SessionConfigState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionConfigState {
    #[serde(default)]
    pub schema: SessionConfigSchema,
    #[serde(default)]
    pub values: BTreeMap<String, serde_json::Value>,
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

impl Default for SessionInputRequest {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.SessionModelInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionModelInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "maxContextWindow", skip_serializing_if = "Option::is_none")]
    pub max_context_window: Option<i64>,
    #[serde(default, rename = "maxOutputTokens", skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    #[serde(default, rename = "maxPromptTokens", skip_serializing_if = "Option::is_none")]
    pub max_prompt_tokens: Option<i64>,
    #[serde(default, rename = "supportsVision", skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    #[serde(default, rename = "policyState", skip_serializing_if = "Option::is_none")]
    pub policy_state: Option<PolicyState>,
    #[serde(default, rename = "configSchema", skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<ConfigSchema>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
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

impl Default for SessionOrigin {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.SessionState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionState {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<SessionOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectInfo>,
    #[serde(default, rename = "workingDirectories", skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<AnnotationsSummary>,
    #[serde(default)]
    pub lifecycle: SessionLifecycle,
    #[serde(default, rename = "creationError", skip_serializing_if = "Option::is_none")]
    pub creation_error: Option<ErrorInfo>,
    #[serde(default, rename = "serverTools", skip_serializing_if = "Vec::is_empty")]
    pub server_tools: Vec<ToolDefinition>,
    #[serde(default, rename = "activeClients")]
    pub active_clients: Vec<SessionActiveClient>,
    #[serde(default)]
    pub chats: Vec<ChatSummary>,
    #[serde(default, rename = "defaultChat", skip_serializing_if = "Option::is_none")]
    pub default_chat: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<SessionConfigState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub customizations: Vec<Customization>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<Changeset>,
    #[serde(default, rename = "inputNeeded", skip_serializing_if = "Vec::is_empty")]
    pub input_needed: Vec<SessionInputRequest>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SessionSummary` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionSummary {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<SessionOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectInfo>,
    #[serde(default, rename = "workingDirectories", skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<AnnotationsSummary>,
    #[serde(default)]
    pub resource: URI,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
    #[serde(default, rename = "modifiedAt")]
    pub modified_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangesSummary>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chats: Vec<SessionChatSummary>,
    #[serde(default, rename = "defaultChat", skip_serializing_if = "Option::is_none")]
    pub default_chat: Option<URI>,
}

/// Port of `ahptypes.SessionToolAuthenticationRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionToolAuthenticationRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat: URI,
    #[serde(default)]
    pub kind: SessionInputRequestKind,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCall")]
    pub tool_call: ToolCallAuthRequiredState,
}

/// Port of `ahptypes.SessionToolClientExecutionRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionToolClientExecutionRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat: URI,
    #[serde(default)]
    pub kind: SessionInputRequestKind,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "clientId")]
    pub client_id: String,
    #[serde(default, rename = "toolCall")]
    pub tool_call: ToolCallRunningState,
}

/// Port of `ahptypes.SessionToolConfirmationRequest` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionToolConfirmationRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat: URI,
    #[serde(default)]
    pub kind: SessionInputRequestKind,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCall")]
    pub tool_call: ToolCallConfirmationState,
}

/// Port of `ahptypes.SideChatSelection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SideChatSelection {
    #[serde(default)]
    pub text: String,
    #[serde(default, rename = "responsePartId", skip_serializing_if = "Option::is_none")]
    pub response_part_id: Option<String>,
}

/// Port of `ahptypes.SimpleMessageAttachment` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SimpleMessageAttachment {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "displayKind", skip_serializing_if = "Option::is_none")]
    pub display_kind: Option<String>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: MessageAttachmentKind,
    #[serde(default, rename = "modelRepresentation", skip_serializing_if = "Option::is_none")]
    pub model_representation: Option<String>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SkillCustomization` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SkillCustomization {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub r#type: CustomizationType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, rename = "disableModelInvocation", skip_serializing_if = "Option::is_none")]
    pub disable_model_invocation: Option<bool>,
    #[serde(default, rename = "disableUserInvocation", skip_serializing_if = "Option::is_none")]
    pub disable_user_invocation: Option<bool>,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.Snapshot` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub state: SnapshotState,
    #[serde(default, rename = "fromSeq")]
    pub from_seq: i64,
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

impl Default for SnapshotState {
    /// Go zero value: no active variant, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.SystemNotificationResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SystemNotificationResponsePart {
    #[serde(default)]
    pub kind: ResponsePartKind,
    #[serde(default)]
    pub content: StringOrMarkdown,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TcpConnectionsCapability` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TcpConnectionsCapability {
}

/// Port of `ahptypes.TelemetryCapabilities` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TelemetryCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traces: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<URI>,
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for TerminalClaim {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for TerminalClaim {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.TerminalClientClaim` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalClientClaim {
    #[serde(default)]
    pub kind: TerminalClaimKind,
    #[serde(default, rename = "clientId")]
    pub client_id: String,
}

/// Port of `ahptypes.TerminalCommandPart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalCommandPart {
    #[serde(default)]
    pub r#type: String,
    #[serde(default, rename = "commandId")]
    pub command_id: String,
    #[serde(default, rename = "commandLine")]
    pub command_line: String,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub timestamp: i64,
    #[serde(default, rename = "isComplete")]
    pub is_complete: bool,
    #[serde(default, rename = "exitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, rename = "durationMs", skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
}

/// Port of `ahptypes.TerminalCommandResult` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalCommandResult {
    #[serde(default, rename = "exitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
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

impl Default for TerminalContentPart {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.TerminalExitedLifecycleState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalExitedLifecycleState {
    #[serde(default)]
    pub status: TerminalLifecycleStatus,
    #[serde(default, rename = "exitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// Port of `ahptypes.TerminalInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalInfo {
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub claim: TerminalClaim,
    #[serde(default)]
    pub lifecycle: TerminalLifecycleState,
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
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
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
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for TerminalLifecycleState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for TerminalLifecycleState {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.TerminalRunningLifecycleState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalRunningLifecycleState {
    #[serde(default)]
    pub status: TerminalLifecycleStatus,
}

/// Port of `ahptypes.TerminalSessionClaim` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalSessionClaim {
    #[serde(default)]
    pub kind: TerminalClaimKind,
    #[serde(default)]
    pub session: URI,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "turnId", skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, rename = "toolCallId", skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// Port of `ahptypes.TerminalState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalState {
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<i64>,
    #[serde(default)]
    pub content: Vec<TerminalContentPart>,
    #[serde(default)]
    pub lifecycle: TerminalLifecycleState,
    #[serde(default)]
    pub claim: TerminalClaim,
    #[serde(default, rename = "supportsCommandDetection", skip_serializing_if = "Option::is_none")]
    pub supports_command_detection: Option<bool>,
    #[serde(default, rename = "isPty", skip_serializing_if = "Option::is_none")]
    pub is_pty: Option<bool>,
}

/// Port of `ahptypes.TerminalUnclassifiedPart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalUnclassifiedPart {
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub value: String,
}

/// Port of `ahptypes.TextPosition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TextPosition {
    #[serde(default)]
    pub line: i64,
    #[serde(default)]
    pub character: i64,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TextRange` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TextRange {
    #[serde(default)]
    pub start: TextPosition,
    #[serde(default)]
    pub end: TextPosition,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.TextSelection` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TextSelection {
    #[serde(default)]
    pub range: TextRange,
    /// Unrecognized wire members, kept for full round-trips
    /// (Go `Extra map[string]json.RawMessage`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolAnnotations` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolAnnotations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, rename = "readOnlyHint", skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(default, rename = "destructiveHint", skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(default, rename = "idempotentHint", skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(default, rename = "openWorldHint", skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

/// Port of `ahptypes.ToolCallAuthRequiredState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallAuthRequiredState {
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "toolName")]
    pub tool_name: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(default, rename = "toolInput", skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    #[serde(default)]
    pub confirmed: ToolCallConfirmationReason,
    #[serde(default, rename = "selectedOption", skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
    #[serde(default)]
    pub status: ToolCallStatus,
    #[serde(default)]
    pub auth: McpAuthRequirement,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
}

/// Port of `ahptypes.ToolCallCancelledState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallCancelledState {
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "toolName")]
    pub tool_name: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(default, rename = "toolInput", skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    #[serde(default)]
    pub status: ToolCallStatus,
    #[serde(default)]
    pub reason: ToolCallCancellationReason,
    #[serde(default, rename = "reasonMessage", skip_serializing_if = "Option::is_none")]
    pub reason_message: Option<StringOrMarkdown>,
    #[serde(default, rename = "userSuggestion", skip_serializing_if = "Option::is_none")]
    pub user_suggestion: Option<Message>,
    #[serde(default, rename = "selectedOption", skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
}

/// Port of `ahptypes.ToolCallClientContributor` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallClientContributor {
    #[serde(default)]
    pub kind: ToolCallContributorKind,
    #[serde(default, rename = "clientId")]
    pub client_id: String,
}

/// Port of `ahptypes.ToolCallCompletedState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallCompletedState {
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "toolName")]
    pub tool_name: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(default, rename = "toolInput", skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    #[serde(default)]
    pub success: bool,
    #[serde(default, rename = "pastTenseMessage")]
    pub past_tense_message: StringOrMarkdown,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
    #[serde(default, rename = "structuredContent", skip_serializing_if = "BTreeMap::is_empty")]
    pub structured_content: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "resultMetadata", skip_serializing_if = "BTreeMap::is_empty")]
    pub result_metadata: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<serde_json::Value>,
    #[serde(default)]
    pub confirmed: ToolCallConfirmationReason,
    #[serde(default, rename = "selectedOption", skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
    #[serde(default)]
    pub status: ToolCallStatus,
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

impl Default for ToolCallConfirmationState {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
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

impl Default for ToolCallContributor {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ToolCallMcpContributor` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallMcpContributor {
    #[serde(default)]
    pub kind: ToolCallContributorKind,
    #[serde(default, rename = "customizationId")]
    pub customization_id: String,
}

/// Port of `ahptypes.ToolCallPendingConfirmationState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallPendingConfirmationState {
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "toolName")]
    pub tool_name: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(default, rename = "toolInput", skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    #[serde(default)]
    pub status: ToolCallStatus,
    #[serde(default, rename = "confirmationTitle", skip_serializing_if = "Option::is_none")]
    pub confirmation_title: Option<StringOrMarkdown>,
    #[serde(default, rename = "riskAssessment", skip_serializing_if = "Option::is_none")]
    pub risk_assessment: Option<ToolCallRiskAssessment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<FileEditCollection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ConfirmationOption>,
}

/// Port of `ahptypes.ToolCallPendingResultConfirmationState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallPendingResultConfirmationState {
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "toolName")]
    pub tool_name: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(default, rename = "toolInput", skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    #[serde(default)]
    pub success: bool,
    #[serde(default, rename = "pastTenseMessage")]
    pub past_tense_message: StringOrMarkdown,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
    #[serde(default, rename = "structuredContent", skip_serializing_if = "BTreeMap::is_empty")]
    pub structured_content: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "resultMetadata", skip_serializing_if = "BTreeMap::is_empty")]
    pub result_metadata: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<serde_json::Value>,
    #[serde(default)]
    pub confirmed: ToolCallConfirmationReason,
    #[serde(default, rename = "selectedOption", skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
    #[serde(default)]
    pub status: ToolCallStatus,
}

/// Port of `ahptypes.ToolCallResponsePart` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallResponsePart {
    #[serde(default)]
    pub kind: ResponsePartKind,
    #[serde(default, rename = "toolCall")]
    pub tool_call: ToolCallState,
}

/// Port of `ahptypes.ToolCallResult` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallResult {
    #[serde(default)]
    pub success: bool,
    #[serde(default, rename = "pastTenseMessage")]
    pub past_tense_message: StringOrMarkdown,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
    #[serde(default, rename = "structuredContent", skip_serializing_if = "BTreeMap::is_empty")]
    pub structured_content: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "resultMetadata", skip_serializing_if = "BTreeMap::is_empty")]
    pub result_metadata: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<serde_json::Value>,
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

impl Default for ToolCallRiskAssessment {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ToolCallRiskAssessmentCompleteState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallRiskAssessmentCompleteState {
    #[serde(default)]
    pub kind: ToolCallRiskAssessmentKind,
    #[serde(default)]
    pub status: ToolCallRiskAssessmentStatus,
    #[serde(default)]
    pub reason: StringOrMarkdown,
    #[serde(default)]
    pub safety: f64,
}

/// Port of `ahptypes.ToolCallRiskAssessmentLoadingState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallRiskAssessmentLoadingState {
    #[serde(default)]
    pub kind: ToolCallRiskAssessmentKind,
    #[serde(default)]
    pub status: ToolCallRiskAssessmentStatus,
}

/// Port of `ahptypes.ToolCallRunningState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallRunningState {
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "toolName")]
    pub tool_name: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(default, rename = "toolInput", skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    #[serde(default)]
    pub confirmed: ToolCallConfirmationReason,
    #[serde(default, rename = "selectedOption", skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<ConfirmationOption>,
    #[serde(default)]
    pub status: ToolCallStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolResultContent>,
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

impl Default for ToolCallState {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ToolCallStreamingState` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolCallStreamingState {
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "toolName")]
    pub tool_name: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub status: ToolCallStatus,
    #[serde(default, rename = "partialInput", skip_serializing_if = "Option::is_none")]
    pub partial_input: Option<String>,
    #[serde(default, rename = "invocationMessage", skip_serializing_if = "Option::is_none")]
    pub invocation_message: Option<StringOrMarkdown>,
}

/// Port of `ahptypes.ToolDefinition` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolDefinition {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, rename = "inputSchema", skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
    #[serde(default, rename = "outputSchema", skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ToolInput` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolInput {
    #[serde(default)]
    pub inline: Option<String>,
    #[serde(default)]
    pub content_ref: Option<ContentRef>,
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

impl Default for ToolResultContent {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ToolResultEmbeddedResourceContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolResultEmbeddedResourceContent {
    #[serde(default)]
    pub r#type: ToolResultContentType,
    #[serde(default)]
    pub data: String,
    #[serde(default, rename = "contentType")]
    pub content_type: String,
}

/// Port of `ahptypes.ToolResultFileEditContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolResultFileEditContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<FileEditSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<FileEditSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<FileEditDiffStats>,
    #[serde(default)]
    pub r#type: ToolResultContentType,
}

/// Port of `ahptypes.ToolResultResourceContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolResultResourceContent {
    #[serde(default)]
    pub uri: URI,
    #[serde(default, rename = "sizeHint", skip_serializing_if = "Option::is_none")]
    pub size_hint: Option<i64>,
    #[serde(default, rename = "contentType", skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default)]
    pub r#type: ToolResultContentType,
}

/// Port of `ahptypes.ToolResultSubagentContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolResultSubagentContent {
    #[serde(default)]
    pub r#type: ToolResultContentType,
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "agentName", skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Port of `ahptypes.ToolResultTerminalContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolResultTerminalContent {
    #[serde(default)]
    pub r#type: ToolResultContentType,
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "isPty", skip_serializing_if = "Option::is_none")]
    pub is_pty: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<TerminalCommandResult>,
}

/// Port of `ahptypes.ToolResultTextContent` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolResultTextContent {
    #[serde(default)]
    pub r#type: ToolResultContentType,
    #[serde(default)]
    pub text: String,
}

/// Port of `ahptypes.Turn` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Turn {
    #[serde(default)]
    pub id: String,
    #[serde(default, rename = "startedAt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(default)]
    pub message: Message,
    #[serde(default, rename = "responseParts")]
    pub response_parts: Vec<ResponsePart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageInfo>,
    #[serde(default)]
    pub state: TurnState,
}

/// Port of `ahptypes.UsageInfo` (`state.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UsageInfo {
    #[serde(default, rename = "inputTokens", skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    #[serde(default, rename = "outputTokens", skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, rename = "cacheReadTokens", skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<i64>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationDisableConditionKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AutomationDisableConditionKind {
    AfterDate,
    AfterRuns,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl AutomationDisableConditionKind {
    /// Go `AutomationDisableConditionKindAfterDate`.
    pub const AFTER_DATE: Self = Self::AfterDate;
    /// Go `AutomationDisableConditionKindAfterRuns`.
    pub const AFTER_RUNS: Self = Self::AfterRuns;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::AfterDate => "afterDate",
            Self::AfterRuns => "afterRuns",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "afterDate" => Self::AfterDate,
            "afterRuns" => Self::AfterRuns,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for AutomationDisableConditionKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for AutomationDisableConditionKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for AutomationDisableConditionKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.AutomationMisfirePolicy` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AutomationMisfirePolicy {
    RunOnce,
    Skip,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl AutomationMisfirePolicy {
    /// Go `AutomationMisfirePolicyRunOnce`.
    pub const RUN_ONCE: Self = Self::RunOnce;
    /// Go `AutomationMisfirePolicySkip`.
    pub const SKIP: Self = Self::Skip;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::RunOnce => "runOnce",
            Self::Skip => "skip",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "runOnce" => Self::RunOnce,
            "skip" => Self::Skip,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for AutomationMisfirePolicy {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for AutomationMisfirePolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for AutomationMisfirePolicy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.AutomationOperation` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AutomationOperation {
    Remove,
    Run,
    Update,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl AutomationOperation {
    /// Go `AutomationOperationRemove`.
    pub const REMOVE: Self = Self::Remove;
    /// Go `AutomationOperationRun`.
    pub const RUN: Self = Self::Run;
    /// Go `AutomationOperationUpdate`.
    pub const UPDATE: Self = Self::Update;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Remove => "remove",
            Self::Run => "run",
            Self::Update => "update",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "remove" => Self::Remove,
            "run" => Self::Run,
            "update" => Self::Update,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for AutomationOperation {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for AutomationOperation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for AutomationOperation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.AutomationRunOriginKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AutomationRunOriginKind {
    Manual,
    Trigger,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl AutomationRunOriginKind {
    /// Go `AutomationRunOriginKindManual`.
    pub const MANUAL: Self = Self::Manual;
    /// Go `AutomationRunOriginKindTrigger`.
    pub const TRIGGER: Self = Self::Trigger;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Manual => "manual",
            Self::Trigger => "trigger",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "manual" => Self::Manual,
            "trigger" => Self::Trigger,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for AutomationRunOriginKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for AutomationRunOriginKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for AutomationRunOriginKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.AutomationRunStatus` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AutomationRunStatus {
    Cancelled,
    Completed,
    Failed,
    Pending,
    Running,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl AutomationRunStatus {
    /// Go `AutomationRunStatusCancelled`.
    pub const CANCELLED: Self = Self::Cancelled;
    /// Go `AutomationRunStatusCompleted`.
    pub const COMPLETED: Self = Self::Completed;
    /// Go `AutomationRunStatusFailed`.
    pub const FAILED: Self = Self::Failed;
    /// Go `AutomationRunStatusPending`.
    pub const PENDING: Self = Self::Pending;
    /// Go `AutomationRunStatusRunning`.
    pub const RUNNING: Self = Self::Running;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "cancelled" => Self::Cancelled,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "pending" => Self::Pending,
            "running" => Self::Running,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for AutomationRunStatus {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for AutomationRunStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for AutomationRunStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.AutomationTriggerKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AutomationTriggerKind {
    Event,
    Schedule,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl AutomationTriggerKind {
    /// Go `AutomationTriggerKindEvent`.
    pub const EVENT: Self = Self::Event;
    /// Go `AutomationTriggerKindSchedule`.
    pub const SCHEDULE: Self = Self::Schedule;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Event => "event",
            Self::Schedule => "schedule",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "event" => Self::Event,
            "schedule" => Self::Schedule,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for AutomationTriggerKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for AutomationTriggerKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for AutomationTriggerKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.BackgroundWorkKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BackgroundWorkKind {
    Shell,
    Subagent,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl BackgroundWorkKind {
    /// Go `BackgroundWorkKindShell`.
    pub const SHELL: Self = Self::Shell;
    /// Go `BackgroundWorkKindSubagent`.
    pub const SUBAGENT: Self = Self::Subagent;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Shell => "shell",
            Self::Subagent => "subagent",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "shell" => Self::Shell,
            "subagent" => Self::Subagent,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for BackgroundWorkKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for BackgroundWorkKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for BackgroundWorkKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChangesetOperationScope` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChangesetOperationScope {
    Changeset,
    Range,
    Resource,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChangesetOperationScope {
    /// Go `ChangesetOperationScopeChangeset`.
    pub const CHANGESET: Self = Self::Changeset;
    /// Go `ChangesetOperationScopeRange`.
    pub const RANGE: Self = Self::Range;
    /// Go `ChangesetOperationScopeResource`.
    pub const RESOURCE: Self = Self::Resource;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Changeset => "changeset",
            Self::Range => "range",
            Self::Resource => "resource",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "changeset" => Self::Changeset,
            "range" => Self::Range,
            "resource" => Self::Resource,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChangesetOperationScope {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChangesetOperationScope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChangesetOperationScope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChangesetOperationStatus` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChangesetOperationStatus {
    Disabled,
    Error,
    Idle,
    Running,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChangesetOperationStatus {
    /// Go `ChangesetOperationStatusDisabled`.
    pub const DISABLED: Self = Self::Disabled;
    /// Go `ChangesetOperationStatusError`.
    pub const ERROR: Self = Self::Error;
    /// Go `ChangesetOperationStatusIdle`.
    pub const IDLE: Self = Self::Idle;
    /// Go `ChangesetOperationStatusRunning`.
    pub const RUNNING: Self = Self::Running;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Disabled => "disabled",
            Self::Error => "error",
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "disabled" => Self::Disabled,
            "error" => Self::Error,
            "idle" => Self::Idle,
            "running" => Self::Running,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChangesetOperationStatus {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChangesetOperationStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChangesetOperationStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChangesetStatus` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChangesetStatus {
    Computing,
    Error,
    Ready,
    Recomputing,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChangesetStatus {
    /// Go `ChangesetStatusComputing`.
    pub const COMPUTING: Self = Self::Computing;
    /// Go `ChangesetStatusError`.
    pub const ERROR: Self = Self::Error;
    /// Go `ChangesetStatusReady`.
    pub const READY: Self = Self::Ready;
    /// Go `ChangesetStatusRecomputing`.
    pub const RECOMPUTING: Self = Self::Recomputing;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Computing => "computing",
            Self::Error => "error",
            Self::Ready => "ready",
            Self::Recomputing => "recomputing",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "computing" => Self::Computing,
            "error" => Self::Error,
            "ready" => Self::Ready,
            "recomputing" => Self::Recomputing,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChangesetStatus {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChangesetStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChangesetStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChannelRecoveryKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChannelRecoveryKind {
    Live,
    Replay,
    Snapshot,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChannelRecoveryKind {
    /// Go `ChannelRecoveryKindLive`.
    pub const LIVE: Self = Self::Live;
    /// Go `ChannelRecoveryKindReplay`.
    pub const REPLAY: Self = Self::Replay;
    /// Go `ChannelRecoveryKindSnapshot`.
    pub const SNAPSHOT: Self = Self::Snapshot;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Live => "live",
            Self::Replay => "replay",
            Self::Snapshot => "snapshot",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "live" => Self::Live,
            "replay" => Self::Replay,
            "snapshot" => Self::Snapshot,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChannelRecoveryKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChannelRecoveryKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChannelRecoveryKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChatInputAnswerState` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatInputAnswerState {
    Draft,
    Skipped,
    Submitted,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChatInputAnswerState {
    /// Go `ChatInputAnswerStateDraft`.
    pub const DRAFT: Self = Self::Draft;
    /// Go `ChatInputAnswerStateSkipped`.
    pub const SKIPPED: Self = Self::Skipped;
    /// Go `ChatInputAnswerStateSubmitted`.
    pub const SUBMITTED: Self = Self::Submitted;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Draft => "draft",
            Self::Skipped => "skipped",
            Self::Submitted => "submitted",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "draft" => Self::Draft,
            "skipped" => Self::Skipped,
            "submitted" => Self::Submitted,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChatInputAnswerState {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChatInputAnswerState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChatInputAnswerState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChatInputAnswerValueKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatInputAnswerValueKind {
    Boolean,
    Number,
    Selected,
    SelectedMany,
    Text,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChatInputAnswerValueKind {
    /// Go `ChatInputAnswerValueKindBoolean`.
    pub const BOOLEAN: Self = Self::Boolean;
    /// Go `ChatInputAnswerValueKindNumber`.
    pub const NUMBER: Self = Self::Number;
    /// Go `ChatInputAnswerValueKindSelected`.
    pub const SELECTED: Self = Self::Selected;
    /// Go `ChatInputAnswerValueKindSelectedMany`.
    pub const SELECTED_MANY: Self = Self::SelectedMany;
    /// Go `ChatInputAnswerValueKindText`.
    pub const TEXT: Self = Self::Text;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Boolean => "boolean",
            Self::Number => "number",
            Self::Selected => "selected",
            Self::SelectedMany => "selected-many",
            Self::Text => "text",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "boolean" => Self::Boolean,
            "number" => Self::Number,
            "selected" => Self::Selected,
            "selected-many" => Self::SelectedMany,
            "text" => Self::Text,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChatInputAnswerValueKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChatInputAnswerValueKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChatInputAnswerValueKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChatInputQuestionKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatInputQuestionKind {
    Boolean,
    Integer,
    MultiSelect,
    Number,
    SingleSelect,
    Text,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChatInputQuestionKind {
    /// Go `ChatInputQuestionKindBoolean`.
    pub const BOOLEAN: Self = Self::Boolean;
    /// Go `ChatInputQuestionKindInteger`.
    pub const INTEGER: Self = Self::Integer;
    /// Go `ChatInputQuestionKindMultiSelect`.
    pub const MULTI_SELECT: Self = Self::MultiSelect;
    /// Go `ChatInputQuestionKindNumber`.
    pub const NUMBER: Self = Self::Number;
    /// Go `ChatInputQuestionKindSingleSelect`.
    pub const SINGLE_SELECT: Self = Self::SingleSelect;
    /// Go `ChatInputQuestionKindText`.
    pub const TEXT: Self = Self::Text;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Boolean => "boolean",
            Self::Integer => "integer",
            Self::MultiSelect => "multi-select",
            Self::Number => "number",
            Self::SingleSelect => "single-select",
            Self::Text => "text",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "boolean" => Self::Boolean,
            "integer" => Self::Integer,
            "multi-select" => Self::MultiSelect,
            "number" => Self::Number,
            "single-select" => Self::SingleSelect,
            "text" => Self::Text,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChatInputQuestionKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChatInputQuestionKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChatInputQuestionKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChatInputResponseKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatInputResponseKind {
    Accept,
    Cancel,
    Decline,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChatInputResponseKind {
    /// Go `ChatInputResponseKindAccept`.
    pub const ACCEPT: Self = Self::Accept;
    /// Go `ChatInputResponseKindCancel`.
    pub const CANCEL: Self = Self::Cancel;
    /// Go `ChatInputResponseKindDecline`.
    pub const DECLINE: Self = Self::Decline;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Accept => "accept",
            Self::Cancel => "cancel",
            Self::Decline => "decline",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "accept" => Self::Accept,
            "cancel" => Self::Cancel,
            "decline" => Self::Decline,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChatInputResponseKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChatInputResponseKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChatInputResponseKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChatInteractivity` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatInteractivity {
    Full,
    Hidden,
    ReadOnly,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChatInteractivity {
    /// Go `ChatInteractivityFull`.
    pub const FULL: Self = Self::Full;
    /// Go `ChatInteractivityHidden`.
    pub const HIDDEN: Self = Self::Hidden;
    /// Go `ChatInteractivityReadOnly`.
    pub const READ_ONLY: Self = Self::ReadOnly;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Full => "full",
            Self::Hidden => "hidden",
            Self::ReadOnly => "read-only",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "full" => Self::Full,
            "hidden" => Self::Hidden,
            "read-only" => Self::ReadOnly,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChatInteractivity {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChatInteractivity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChatInteractivity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChatOriginKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatOriginKind {
    Fork,
    SideChat,
    Tool,
    User,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChatOriginKind {
    /// Go `ChatOriginKindFork`.
    pub const FORK: Self = Self::Fork;
    /// Go `ChatOriginKindSideChat`.
    pub const SIDE_CHAT: Self = Self::SideChat;
    /// Go `ChatOriginKindTool`.
    pub const TOOL: Self = Self::Tool;
    /// Go `ChatOriginKindUser`.
    pub const USER: Self = Self::User;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Fork => "fork",
            Self::SideChat => "sideChat",
            Self::Tool => "tool",
            Self::User => "user",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "fork" => Self::Fork,
            "sideChat" => Self::SideChat,
            "tool" => Self::Tool,
            "user" => Self::User,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChatOriginKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChatOriginKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChatOriginKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ConfirmationOptionKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConfirmationOptionKind {
    Approve,
    Deny,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ConfirmationOptionKind {
    /// Go `ConfirmationOptionKindApprove`.
    pub const APPROVE: Self = Self::Approve;
    /// Go `ConfirmationOptionKindDeny`.
    pub const DENY: Self = Self::Deny;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Approve => "approve",
            Self::Deny => "deny",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "approve" => Self::Approve,
            "deny" => Self::Deny,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ConfirmationOptionKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ConfirmationOptionKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ConfirmationOptionKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.CustomizationLoadStatus` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CustomizationLoadStatus {
    Degraded,
    Error,
    Loaded,
    Loading,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl CustomizationLoadStatus {
    /// Go `CustomizationLoadStatusDegraded`.
    pub const DEGRADED: Self = Self::Degraded;
    /// Go `CustomizationLoadStatusError`.
    pub const ERROR: Self = Self::Error;
    /// Go `CustomizationLoadStatusLoaded`.
    pub const LOADED: Self = Self::Loaded;
    /// Go `CustomizationLoadStatusLoading`.
    pub const LOADING: Self = Self::Loading;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Degraded => "degraded",
            Self::Error => "error",
            Self::Loaded => "loaded",
            Self::Loading => "loading",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "degraded" => Self::Degraded,
            "error" => Self::Error,
            "loaded" => Self::Loaded,
            "loading" => Self::Loading,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for CustomizationLoadStatus {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for CustomizationLoadStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for CustomizationLoadStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.CustomizationType` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CustomizationType {
    Agent,
    Directory,
    Hook,
    McpServer,
    Plugin,
    Prompt,
    Rule,
    Skill,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl CustomizationType {
    /// Go `CustomizationTypeAgent`.
    pub const AGENT: Self = Self::Agent;
    /// Go `CustomizationTypeDirectory`.
    pub const DIRECTORY: Self = Self::Directory;
    /// Go `CustomizationTypeHook`.
    pub const HOOK: Self = Self::Hook;
    /// Go `CustomizationTypeMcpServer`.
    pub const MCP_SERVER: Self = Self::McpServer;
    /// Go `CustomizationTypePlugin`.
    pub const PLUGIN: Self = Self::Plugin;
    /// Go `CustomizationTypePrompt`.
    pub const PROMPT: Self = Self::Prompt;
    /// Go `CustomizationTypeRule`.
    pub const RULE: Self = Self::Rule;
    /// Go `CustomizationTypeSkill`.
    pub const SKILL: Self = Self::Skill;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Agent => "agent",
            Self::Directory => "directory",
            Self::Hook => "hook",
            Self::McpServer => "mcpServer",
            Self::Plugin => "plugin",
            Self::Prompt => "prompt",
            Self::Rule => "rule",
            Self::Skill => "skill",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "agent" => Self::Agent,
            "directory" => Self::Directory,
            "hook" => Self::Hook,
            "mcpServer" => Self::McpServer,
            "plugin" => Self::Plugin,
            "prompt" => Self::Prompt,
            "rule" => Self::Rule,
            "skill" => Self::Skill,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for CustomizationType {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for CustomizationType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for CustomizationType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.McpAuthRequiredReason` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum McpAuthRequiredReason {
    Expired,
    InsufficientScope,
    Required,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl McpAuthRequiredReason {
    /// Go `McpAuthRequiredReasonExpired`.
    pub const EXPIRED: Self = Self::Expired;
    /// Go `McpAuthRequiredReasonInsufficientScope`.
    pub const INSUFFICIENT_SCOPE: Self = Self::InsufficientScope;
    /// Go `McpAuthRequiredReasonRequired`.
    pub const REQUIRED: Self = Self::Required;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Expired => "expired",
            Self::InsufficientScope => "insufficientScope",
            Self::Required => "required",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "expired" => Self::Expired,
            "insufficientScope" => Self::InsufficientScope,
            "required" => Self::Required,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for McpAuthRequiredReason {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for McpAuthRequiredReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for McpAuthRequiredReason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.McpServerStatus` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum McpServerStatus {
    AuthRequired,
    Error,
    Ready,
    Starting,
    Stopped,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl McpServerStatus {
    /// Go `McpServerStatusAuthRequired`.
    pub const AUTH_REQUIRED: Self = Self::AuthRequired;
    /// Go `McpServerStatusError`.
    pub const ERROR: Self = Self::Error;
    /// Go `McpServerStatusReady`.
    pub const READY: Self = Self::Ready;
    /// Go `McpServerStatusStarting`.
    pub const STARTING: Self = Self::Starting;
    /// Go `McpServerStatusStopped`.
    pub const STOPPED: Self = Self::Stopped;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::AuthRequired => "authRequired",
            Self::Error => "error",
            Self::Ready => "ready",
            Self::Starting => "starting",
            Self::Stopped => "stopped",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "authRequired" => Self::AuthRequired,
            "error" => Self::Error,
            "ready" => Self::Ready,
            "starting" => Self::Starting,
            "stopped" => Self::Stopped,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for McpServerStatus {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for McpServerStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for McpServerStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.MessageAttachmentKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MessageAttachmentKind {
    Annotations,
    Chat,
    EmbeddedResource,
    Resource,
    Simple,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl MessageAttachmentKind {
    /// Go `MessageAttachmentKindAnnotations`.
    pub const ANNOTATIONS: Self = Self::Annotations;
    /// Go `MessageAttachmentKindChat`.
    pub const CHAT: Self = Self::Chat;
    /// Go `MessageAttachmentKindEmbeddedResource`.
    pub const EMBEDDED_RESOURCE: Self = Self::EmbeddedResource;
    /// Go `MessageAttachmentKindResource`.
    pub const RESOURCE: Self = Self::Resource;
    /// Go `MessageAttachmentKindSimple`.
    pub const SIMPLE: Self = Self::Simple;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Annotations => "annotations",
            Self::Chat => "chat",
            Self::EmbeddedResource => "embeddedResource",
            Self::Resource => "resource",
            Self::Simple => "simple",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "annotations" => Self::Annotations,
            "chat" => Self::Chat,
            "embeddedResource" => Self::EmbeddedResource,
            "resource" => Self::Resource,
            "simple" => Self::Simple,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for MessageAttachmentKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for MessageAttachmentKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for MessageAttachmentKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.MessageKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MessageKind {
    Agent,
    Automation,
    SystemNotification,
    Tool,
    User,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl MessageKind {
    /// Go `MessageKindAgent`.
    pub const AGENT: Self = Self::Agent;
    /// Go `MessageKindAutomation`.
    pub const AUTOMATION: Self = Self::Automation;
    /// Go `MessageKindSystemNotification`.
    pub const SYSTEM_NOTIFICATION: Self = Self::SystemNotification;
    /// Go `MessageKindTool`.
    pub const TOOL: Self = Self::Tool;
    /// Go `MessageKindUser`.
    pub const USER: Self = Self::User;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Agent => "agent",
            Self::Automation => "automation",
            Self::SystemNotification => "systemNotification",
            Self::Tool => "tool",
            Self::User => "user",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "agent" => Self::Agent,
            "automation" => Self::Automation,
            "systemNotification" => Self::SystemNotification,
            "tool" => Self::Tool,
            "user" => Self::User,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for MessageKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for MessageKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for MessageKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.PendingMessageKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PendingMessageKind {
    Queued,
    Steering,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl PendingMessageKind {
    /// Go `PendingMessageKindQueued`.
    pub const QUEUED: Self = Self::Queued;
    /// Go `PendingMessageKindSteering`.
    pub const STEERING: Self = Self::Steering;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Queued => "queued",
            Self::Steering => "steering",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "queued" => Self::Queued,
            "steering" => Self::Steering,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for PendingMessageKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for PendingMessageKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for PendingMessageKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.PolicyState` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PolicyState {
    Disabled,
    Enabled,
    Unconfigured,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl PolicyState {
    /// Go `PolicyStateDisabled`.
    pub const DISABLED: Self = Self::Disabled;
    /// Go `PolicyStateEnabled`.
    pub const ENABLED: Self = Self::Enabled;
    /// Go `PolicyStateUnconfigured`.
    pub const UNCONFIGURED: Self = Self::Unconfigured;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Disabled => "disabled",
            Self::Enabled => "enabled",
            Self::Unconfigured => "unconfigured",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "disabled" => Self::Disabled,
            "enabled" => Self::Enabled,
            "unconfigured" => Self::Unconfigured,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for PolicyState {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for PolicyState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for PolicyState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ResourceChangeType` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceChangeType {
    Added,
    Deleted,
    Updated,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ResourceChangeType {
    /// Go `ResourceChangeTypeAdded`.
    pub const ADDED: Self = Self::Added;
    /// Go `ResourceChangeTypeDeleted`.
    pub const DELETED: Self = Self::Deleted;
    /// Go `ResourceChangeTypeUpdated`.
    pub const UPDATED: Self = Self::Updated;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Added => "added",
            Self::Deleted => "deleted",
            Self::Updated => "updated",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "added" => Self::Added,
            "deleted" => Self::Deleted,
            "updated" => Self::Updated,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ResourceChangeType {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ResourceChangeType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ResourceChangeType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ResponsePartKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResponsePartKind {
    ContentRef,
    Error,
    InputRequest,
    Markdown,
    Reasoning,
    SystemNotification,
    ToolCall,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ResponsePartKind {
    /// Go `ResponsePartKindContentRef`.
    pub const CONTENT_REF: Self = Self::ContentRef;
    /// Go `ResponsePartKindError`.
    pub const ERROR: Self = Self::Error;
    /// Go `ResponsePartKindInputRequest`.
    pub const INPUT_REQUEST: Self = Self::InputRequest;
    /// Go `ResponsePartKindMarkdown`.
    pub const MARKDOWN: Self = Self::Markdown;
    /// Go `ResponsePartKindReasoning`.
    pub const REASONING: Self = Self::Reasoning;
    /// Go `ResponsePartKindSystemNotification`.
    pub const SYSTEM_NOTIFICATION: Self = Self::SystemNotification;
    /// Go `ResponsePartKindToolCall`.
    pub const TOOL_CALL: Self = Self::ToolCall;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::ContentRef => "contentRef",
            Self::Error => "error",
            Self::InputRequest => "inputRequest",
            Self::Markdown => "markdown",
            Self::Reasoning => "reasoning",
            Self::SystemNotification => "systemNotification",
            Self::ToolCall => "toolCall",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "contentRef" => Self::ContentRef,
            "error" => Self::Error,
            "inputRequest" => Self::InputRequest,
            "markdown" => Self::Markdown,
            "reasoning" => Self::Reasoning,
            "systemNotification" => Self::SystemNotification,
            "toolCall" => Self::ToolCall,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ResponsePartKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ResponsePartKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ResponsePartKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.SessionInputRequestKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SessionInputRequestKind {
    ChatInput,
    ToolAuthentication,
    ToolClientExecution,
    ToolConfirmation,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl SessionInputRequestKind {
    /// Go `SessionInputRequestKindChatInput`.
    pub const CHAT_INPUT: Self = Self::ChatInput;
    /// Go `SessionInputRequestKindToolAuthentication`.
    pub const TOOL_AUTHENTICATION: Self = Self::ToolAuthentication;
    /// Go `SessionInputRequestKindToolClientExecution`.
    pub const TOOL_CLIENT_EXECUTION: Self = Self::ToolClientExecution;
    /// Go `SessionInputRequestKindToolConfirmation`.
    pub const TOOL_CONFIRMATION: Self = Self::ToolConfirmation;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::ChatInput => "chatInput",
            Self::ToolAuthentication => "toolAuthentication",
            Self::ToolClientExecution => "toolClientExecution",
            Self::ToolConfirmation => "toolConfirmation",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "chatInput" => Self::ChatInput,
            "toolAuthentication" => Self::ToolAuthentication,
            "toolClientExecution" => Self::ToolClientExecution,
            "toolConfirmation" => Self::ToolConfirmation,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for SessionInputRequestKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for SessionInputRequestKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for SessionInputRequestKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.SessionLifecycle` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SessionLifecycle {
    Creating,
    Failed,
    Ready,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl SessionLifecycle {
    /// Go `SessionLifecycleCreating`.
    pub const CREATING: Self = Self::Creating;
    /// Go `SessionLifecycleFailed`.
    pub const FAILED: Self = Self::Failed;
    /// Go `SessionLifecycleReady`.
    pub const READY: Self = Self::Ready;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Creating => "creating",
            Self::Failed => "failed",
            Self::Ready => "ready",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "creating" => Self::Creating,
            "failed" => Self::Failed,
            "ready" => Self::Ready,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for SessionLifecycle {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for SessionLifecycle {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for SessionLifecycle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.SessionOriginKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SessionOriginKind {
    Automation,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl SessionOriginKind {
    /// Go `SessionOriginKindAutomation`.
    pub const AUTOMATION: Self = Self::Automation;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Automation => "automation",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "automation" => Self::Automation,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for SessionOriginKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for SessionOriginKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for SessionOriginKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.TerminalClaimKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TerminalClaimKind {
    Client,
    Session,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl TerminalClaimKind {
    /// Go `TerminalClaimKindClient`.
    pub const CLIENT: Self = Self::Client;
    /// Go `TerminalClaimKindSession`.
    pub const SESSION: Self = Self::Session;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Client => "client",
            Self::Session => "session",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "client" => Self::Client,
            "session" => Self::Session,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for TerminalClaimKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for TerminalClaimKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for TerminalClaimKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.TerminalLifecycleStatus` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TerminalLifecycleStatus {
    Exited,
    Running,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl TerminalLifecycleStatus {
    /// Go `TerminalLifecycleStatusExited`.
    pub const EXITED: Self = Self::Exited;
    /// Go `TerminalLifecycleStatusRunning`.
    pub const RUNNING: Self = Self::Running;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Exited => "exited",
            Self::Running => "running",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "exited" => Self::Exited,
            "running" => Self::Running,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for TerminalLifecycleStatus {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for TerminalLifecycleStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for TerminalLifecycleStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ToolCallCancellationReason` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToolCallCancellationReason {
    Denied,
    ResultDenied,
    Skipped,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ToolCallCancellationReason {
    /// Go `ToolCallCancellationReasonDenied`.
    pub const DENIED: Self = Self::Denied;
    /// Go `ToolCallCancellationReasonResultDenied`.
    pub const RESULT_DENIED: Self = Self::ResultDenied;
    /// Go `ToolCallCancellationReasonSkipped`.
    pub const SKIPPED: Self = Self::Skipped;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Denied => "denied",
            Self::ResultDenied => "result-denied",
            Self::Skipped => "skipped",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "denied" => Self::Denied,
            "result-denied" => Self::ResultDenied,
            "skipped" => Self::Skipped,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ToolCallCancellationReason {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ToolCallCancellationReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ToolCallCancellationReason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ToolCallConfirmationReason` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToolCallConfirmationReason {
    NotNeeded,
    Setting,
    UserAction,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ToolCallConfirmationReason {
    /// Go `ToolCallConfirmationReasonNotNeeded`.
    pub const NOT_NEEDED: Self = Self::NotNeeded;
    /// Go `ToolCallConfirmationReasonSetting`.
    pub const SETTING: Self = Self::Setting;
    /// Go `ToolCallConfirmationReasonUserAction`.
    pub const USER_ACTION: Self = Self::UserAction;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::NotNeeded => "not-needed",
            Self::Setting => "setting",
            Self::UserAction => "user-action",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "not-needed" => Self::NotNeeded,
            "setting" => Self::Setting,
            "user-action" => Self::UserAction,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ToolCallConfirmationReason {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ToolCallConfirmationReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ToolCallConfirmationReason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ToolCallContributorKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToolCallContributorKind {
    Client,
    MCP,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ToolCallContributorKind {
    /// Go `ToolCallContributorKindClient`.
    pub const CLIENT: Self = Self::Client;
    /// Go `ToolCallContributorKindMCP`.
    pub const MCP: Self = Self::MCP;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Client => "client",
            Self::MCP => "mcp",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "client" => Self::Client,
            "mcp" => Self::MCP,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ToolCallContributorKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ToolCallContributorKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ToolCallContributorKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ToolCallRiskAssessmentKind` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToolCallRiskAssessmentKind {
    Judge,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ToolCallRiskAssessmentKind {
    /// Go `ToolCallRiskAssessmentKindJudge`.
    pub const JUDGE: Self = Self::Judge;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Judge => "judge",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "judge" => Self::Judge,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ToolCallRiskAssessmentKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ToolCallRiskAssessmentKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ToolCallRiskAssessmentKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ToolCallRiskAssessmentStatus` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToolCallRiskAssessmentStatus {
    Complete,
    Loading,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ToolCallRiskAssessmentStatus {
    /// Go `ToolCallRiskAssessmentStatusComplete`.
    pub const COMPLETE: Self = Self::Complete;
    /// Go `ToolCallRiskAssessmentStatusLoading`.
    pub const LOADING: Self = Self::Loading;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Complete => "complete",
            Self::Loading => "loading",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "complete" => Self::Complete,
            "loading" => Self::Loading,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ToolCallRiskAssessmentStatus {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ToolCallRiskAssessmentStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ToolCallRiskAssessmentStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ToolCallStatus` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToolCallStatus {
    AuthRequired,
    Cancelled,
    Completed,
    PendingConfirmation,
    PendingResultConfirmation,
    Running,
    Streaming,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ToolCallStatus {
    /// Go `ToolCallStatusAuthRequired`.
    pub const AUTH_REQUIRED: Self = Self::AuthRequired;
    /// Go `ToolCallStatusCancelled`.
    pub const CANCELLED: Self = Self::Cancelled;
    /// Go `ToolCallStatusCompleted`.
    pub const COMPLETED: Self = Self::Completed;
    /// Go `ToolCallStatusPendingConfirmation`.
    pub const PENDING_CONFIRMATION: Self = Self::PendingConfirmation;
    /// Go `ToolCallStatusPendingResultConfirmation`.
    pub const PENDING_RESULT_CONFIRMATION: Self = Self::PendingResultConfirmation;
    /// Go `ToolCallStatusRunning`.
    pub const RUNNING: Self = Self::Running;
    /// Go `ToolCallStatusStreaming`.
    pub const STREAMING: Self = Self::Streaming;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::AuthRequired => "auth-required",
            Self::Cancelled => "cancelled",
            Self::Completed => "completed",
            Self::PendingConfirmation => "pending-confirmation",
            Self::PendingResultConfirmation => "pending-result-confirmation",
            Self::Running => "running",
            Self::Streaming => "streaming",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "auth-required" => Self::AuthRequired,
            "cancelled" => Self::Cancelled,
            "completed" => Self::Completed,
            "pending-confirmation" => Self::PendingConfirmation,
            "pending-result-confirmation" => Self::PendingResultConfirmation,
            "running" => Self::Running,
            "streaming" => Self::Streaming,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ToolCallStatus {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ToolCallStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ToolCallStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ToolResultContentType` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ToolResultContentType {
    EmbeddedResource,
    FileEdit,
    Resource,
    Subagent,
    Terminal,
    Text,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ToolResultContentType {
    /// Go `ToolResultContentTypeEmbeddedResource`.
    pub const EMBEDDED_RESOURCE: Self = Self::EmbeddedResource;
    /// Go `ToolResultContentTypeFileEdit`.
    pub const FILE_EDIT: Self = Self::FileEdit;
    /// Go `ToolResultContentTypeResource`.
    pub const RESOURCE: Self = Self::Resource;
    /// Go `ToolResultContentTypeSubagent`.
    pub const SUBAGENT: Self = Self::Subagent;
    /// Go `ToolResultContentTypeTerminal`.
    pub const TERMINAL: Self = Self::Terminal;
    /// Go `ToolResultContentTypeText`.
    pub const TEXT: Self = Self::Text;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::EmbeddedResource => "embeddedResource",
            Self::FileEdit => "fileEdit",
            Self::Resource => "resource",
            Self::Subagent => "subagent",
            Self::Terminal => "terminal",
            Self::Text => "text",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "embeddedResource" => Self::EmbeddedResource,
            "fileEdit" => Self::FileEdit,
            "resource" => Self::Resource,
            "subagent" => Self::Subagent,
            "terminal" => Self::Terminal,
            "text" => Self::Text,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ToolResultContentType {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ToolResultContentType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ToolResultContentType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.TurnState` (`state.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TurnState {
    Cancelled,
    Complete,
    Error,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl TurnState {
    /// Go `TurnStateCancelled`.
    pub const CANCELLED: Self = Self::Cancelled;
    /// Go `TurnStateComplete`.
    pub const COMPLETE: Self = Self::Complete;
    /// Go `TurnStateError`.
    pub const ERROR: Self = Self::Error;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Complete => "complete",
            Self::Error => "error",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "cancelled" => Self::Cancelled,
            "complete" => Self::Complete,
            "error" => Self::Error,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for TurnState {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for TurnState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for TurnState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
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
    /// Go `SessionStatusError`.
    pub const ERROR: Self = Self(2);
    /// Go `SessionStatusIdle`.
    pub const IDLE: Self = Self(1);
    /// Go `SessionStatusInProgress`.
    pub const IN_PROGRESS: Self = Self(8);
    /// Go `SessionStatusInputNeeded`.
    pub const INPUT_NEEDED: Self = Self(24);
    /// Go `SessionStatusIsArchived`.
    pub const IS_ARCHIVED: Self = Self(64);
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
