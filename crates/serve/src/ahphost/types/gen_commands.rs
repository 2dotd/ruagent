// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use std::collections::BTreeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.AuthenticateParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AuthenticateParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub resource: String,
    #[serde(default)]
    pub token: String,
    #[serde(default, rename = "expiresIn", skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<AuthenticateTarget>,
    #[serde(default, rename = "accountId", skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

/// Port of `ahptypes.AuthenticateTarget` (`commands.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum AuthenticateTarget {
    McpServer(McpServerAuthenticateTarget),
    /// A variant this build does not know (Go `AuthenticateTargetUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl AuthenticateTarget {
    /// Go `AuthenticateTarget.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "mcpServer" => Ok(Self::McpServer(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for AuthenticateTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::McpServer(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AuthenticateTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for AuthenticateTarget {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.AutomationCapabilities` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<AutomationCreateCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedules: Option<AutomationScheduleCapabilities>,
    #[serde(default, rename = "runCancellation", skip_serializing_if = "Option::is_none")]
    pub run_cancellation: Option<AutomationRunCancellationCapability>,
    #[serde(default, rename = "runHistoryLimit", skip_serializing_if = "Option::is_none")]
    pub run_history_limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customizations: Option<AutomationCustomizationsCapability>,
}

/// Port of `ahptypes.AutomationCreateCapability` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationCreateCapability {
}

/// Port of `ahptypes.AutomationCustomizationsCapability` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationCustomizationsCapability {
}

/// Port of `ahptypes.AutomationRunCancellationCapability` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunCancellationCapability {
}

/// Port of `ahptypes.AutomationScheduleCapabilities` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationScheduleCapabilities {
    #[serde(default, rename = "minIntervalMinutes", skip_serializing_if = "Option::is_none")]
    pub min_interval_minutes: Option<i64>,
}

/// Port of `ahptypes.ChangesetOperationRangeTarget` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetOperationRangeTarget {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub resource: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    #[serde(default)]
    pub range: TextRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

/// Port of `ahptypes.ChangesetOperationResourceTarget` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetOperationResourceTarget {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub resource: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

/// Port of `ahptypes.ChangesetOperationTarget` (`commands.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ChangesetOperationTarget {
    Resource(ChangesetOperationResourceTarget),
    Range(ChangesetOperationRangeTarget),
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
}

impl ChangesetOperationTarget {
    /// Go `ChangesetOperationTarget.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "resource" => Ok(Self::Resource(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "range" => Ok(Self::Range(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("ChangesetOperationTarget: missing \"kind\" discriminator".into()),
            other => Err(format!("ChangesetOperationTarget: unknown kind {other:?}")),
        }
    }
}

impl Serialize for ChangesetOperationTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Resource(v) => v.serialize(serializer),
            Self::Range(v) => v.serialize(serializer),
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for ChangesetOperationTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for ChangesetOperationTarget {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.ChannelDeliveryResumeOptions` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChannelDeliveryResumeOptions {
    #[serde(default)]
    pub items: Vec<ChannelDeliveryResumeParams>,
}

/// Port of `ahptypes.ChannelDeliveryResumeParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChannelDeliveryResumeParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "flowControl")]
    pub flow_control: SubscriptionFlowControlOptions,
    #[serde(default, rename = "lastAppliedServerSeq", skip_serializing_if = "Option::is_none")]
    pub last_applied_server_seq: Option<i64>,
}

/// Port of `ahptypes.ChannelDeliveryResumeResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChannelDeliveryResumeResult {
    #[serde(default)]
    pub items: Vec<ResumedChannelSubscription>,
}

/// Port of `ahptypes.ChatMoveDestination` (`commands.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ChatMoveDestination {
    Session(ChatMoveToSessionDestination),
    NewSession(ChatMoveToNewSessionDestination),
    /// A variant this build does not know (Go `ChatMoveDestinationUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ChatMoveDestination {
    /// Go `ChatMoveDestination.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "session" => Ok(Self::Session(serde_json::from_value(value)?)),
            "newSession" => Ok(Self::NewSession(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ChatMoveDestination {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Session(v) => v.serialize(serializer),
            Self::NewSession(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChatMoveDestination {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for ChatMoveDestination {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ChatMoveToNewSessionDestination` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ChatMoveToNewSessionDestination {
    #[serde(default)]
    pub kind: ChatMoveDestinationKind,
}

/// Internal mirror for the forcing marshal (Go `type wire ChatMoveToNewSessionDestination`).
#[derive(Serialize)]
struct ChatMoveToNewSessionDestinationWire {
    #[serde(default)]
    pub kind: ChatMoveDestinationKind,
}

impl Serialize for ChatMoveToNewSessionDestination {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut obj = serde_json::to_value(ChatMoveToNewSessionDestinationWire { kind: self.kind.clone() })
            .map_err(serde::ser::Error::custom)?;
        obj["kind"] = serde_json::Value::String("newSession".to_string());
        obj.serialize(serializer)
    }
}

/// Port of `ahptypes.ChatMoveToSessionDestination` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ChatMoveToSessionDestination {
    #[serde(default)]
    pub kind: ChatMoveDestinationKind,
    #[serde(default)]
    pub session: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<URI>,
}

/// Internal mirror for the forcing marshal (Go `type wire ChatMoveToSessionDestination`).
#[derive(Serialize)]
struct ChatMoveToSessionDestinationWire {
    #[serde(default)]
    pub kind: ChatMoveDestinationKind,
    #[serde(default)]
    pub session: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<URI>,
}

impl Serialize for ChatMoveToSessionDestination {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut obj = serde_json::to_value(ChatMoveToSessionDestinationWire { kind: self.kind.clone(), session: self.session.clone(), after: self.after.clone() })
            .map_err(serde::ser::Error::custom)?;
        obj["kind"] = serde_json::Value::String("session".to_string());
        obj.serialize(serializer)
    }
}

/// Port of `ahptypes.ChatSource` (`commands.generated.go`): discriminated union on the
/// `"kind"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ChatSource {
    Fork(ForkChatSource),
    SideChat(SideChatSource),
    /// A variant this build does not know (Go `ChatSourceUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl ChatSource {
    /// Go `ChatSource.UnmarshalJSON`: dispatch on `kind`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "fork" => Ok(Self::Fork(serde_json::from_value(value)?)),
            "sideChat" => Ok(Self::SideChat(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for ChatSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Fork(v) => v.serialize(serializer),
            Self::SideChat(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChatSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for ChatSource {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.ClientCapabilities` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ClientCapabilities {
    #[serde(default, rename = "mcpApps", skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_apps: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CompletionItem` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CompletionItem {
    #[serde(default, rename = "insertText")]
    pub insert_text: String,
    #[serde(default, rename = "rangeStart", skip_serializing_if = "Option::is_none")]
    pub range_start: Option<i64>,
    #[serde(default, rename = "rangeEnd", skip_serializing_if = "Option::is_none")]
    pub range_end: Option<i64>,
    #[serde(default)]
    pub attachment: MessageAttachment,
}

/// Port of `ahptypes.CompletionsParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CompletionsParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub kind: CompletionItemKind,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub offset: i64,
}

/// Port of `ahptypes.CompletionsResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CompletionsResult {
    #[serde(default)]
    pub items: Vec<CompletionItem>,
}

/// Port of `ahptypes.CreateChatParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CreateChatParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "initialMessage", skip_serializing_if = "Option::is_none")]
    pub initial_message: Option<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ChatSource>,
    #[serde(default, rename = "workingDirectories", skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// Port of `ahptypes.CreateResourceWatchParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CreateResourceWatchParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recursive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excludes: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub includes: Option<serde_json::Value>,
}

/// Port of `ahptypes.CreateResourceWatchResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CreateResourceWatchResult {
    #[serde(default)]
    pub channel: URI,
}

/// Port of `ahptypes.CreateSessionParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CreateSessionParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, rename = "workingDirectories", skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "activeClient", skip_serializing_if = "Option::is_none")]
    pub active_client: Option<SessionActiveClient>,
    #[serde(default, rename = "progressToken", skip_serializing_if = "Option::is_none")]
    pub progress_token: Option<String>,
}

/// Port of `ahptypes.CreateTcpConnectionParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CreateTcpConnectionParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: i64,
}

/// Port of `ahptypes.CreateTerminalParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CreateTerminalParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub claim: TerminalClaim,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<i64>,
}

/// Port of `ahptypes.DirectoryEntry` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DirectoryEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub r#type: String,
}

/// Port of `ahptypes.DispatchActionParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DispatchActionParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "clientSeq")]
    pub client_seq: i64,
    #[serde(default)]
    pub action: StateAction,
}

/// Port of `ahptypes.DisposeChatParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DisposeChatParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.DisposeSessionParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DisposeSessionParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.DisposeTerminalParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DisposeTerminalParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.FetchTurnsParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FetchTurnsParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Port of `ahptypes.ForkChatSource` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ForkChatSource {
    #[serde(default)]
    pub kind: ChatSourceKind,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
}

/// Internal mirror for the forcing marshal (Go `type wire ForkChatSource`).
#[derive(Serialize)]
struct ForkChatSourceWire {
    #[serde(default)]
    pub kind: ChatSourceKind,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
}

impl Serialize for ForkChatSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut obj = serde_json::to_value(ForkChatSourceWire { kind: self.kind.clone(), chat: self.chat.clone(), turn_id: self.turn_id.clone() })
            .map_err(serde::ser::Error::custom)?;
        obj["kind"] = serde_json::Value::String("fork".to_string());
        obj.serialize(serializer)
    }
}

/// Port of `ahptypes.HostEnvironment` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HostEnvironment {
    #[serde(default, rename = "pathStyle", skip_serializing_if = "Option::is_none")]
    pub path_style: Option<PathStyle>,
}

/// Port of `ahptypes.Implementation` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Implementation {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Port of `ahptypes.InitializeParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct InitializeParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "protocolVersions")]
    pub protocol_versions: Vec<String>,
    #[serde(default, rename = "clientId")]
    pub client_id: String,
    #[serde(default, rename = "clientInfo", skip_serializing_if = "Option::is_none")]
    pub client_info: Option<Implementation>,
    #[serde(default, rename = "initialSubscriptions", skip_serializing_if = "Vec::is_empty")]
    pub initial_subscriptions: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ClientCapabilities>,
}

/// Port of `ahptypes.InitializeResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct InitializeResult {
    #[serde(default, rename = "protocolVersion")]
    pub protocol_version: String,
    #[serde(default, rename = "serverSeq")]
    pub server_seq: i64,
    #[serde(default, rename = "serverInfo", skip_serializing_if = "Option::is_none")]
    pub server_info: Option<Implementation>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub snapshots: Vec<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<HostEnvironment>,
    #[serde(default, rename = "defaultDirectory", skip_serializing_if = "Option::is_none")]
    pub default_directory: Option<URI>,
    #[serde(default, rename = "completionTriggerCharacters", skip_serializing_if = "Vec::is_empty")]
    pub completion_trigger_characters: Vec<String>,
    #[serde(default, rename = "terminalCommandPrefix", skip_serializing_if = "Option::is_none")]
    pub terminal_command_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<TelemetryCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automations: Option<AutomationCapabilities>,
    #[serde(default, rename = "tcpConnections", skip_serializing_if = "Option::is_none")]
    pub tcp_connections: Option<TcpConnectionsCapability>,
    #[serde(default, rename = "multipleChatProviders", skip_serializing_if = "Option::is_none")]
    pub multiple_chat_providers: Option<MultipleChatProvidersCapability>,
}

/// Port of `ahptypes.ListSessionsParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ListSessionsParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Port of `ahptypes.ListSessionsResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ListSessionsResult {
    #[serde(default, rename = "nextCursor", skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub items: Vec<SessionSummary>,
}

/// Port of `ahptypes.McpServerAuthenticateTarget` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpServerAuthenticateTarget {
    #[serde(default)]
    pub kind: AuthenticateTargetKind,
    #[serde(default)]
    pub session: URI,
    #[serde(default, rename = "customizationId")]
    pub customization_id: String,
}

/// Port of `ahptypes.MoveChatParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MoveChatParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub destination: ChatMoveDestination,
}

/// Port of `ahptypes.MoveChatResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MoveChatResult {
    #[serde(default)]
    pub session: URI,
}

/// Port of `ahptypes.MultipleChatProvidersCapability` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MultipleChatProvidersCapability {
}

/// Port of `ahptypes.ReconnectParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReconnectParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, rename = "clientId")]
    pub client_id: String,
    #[serde(default, rename = "lastSeenServerSeq")]
    pub last_seen_server_seq: i64,
    #[serde(default)]
    pub subscriptions: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<ChannelDeliveryResumeOptions>,
}

/// Port of `ahptypes.ReconnectReplayResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReconnectReplayResult {
    #[serde(default)]
    pub actions: Vec<ActionEnvelope>,
    #[serde(default)]
    pub missing: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<ChannelDeliveryResumeResult>,
}

/// Port of `ahptypes.ReconnectResult` (`commands.generated.go`): discriminated union on the
/// `"type"` member; unknown discriminators are errors
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ReconnectResult {
    Replay(ReconnectReplayResult),
    Snapshot(ReconnectSnapshotResult),
    /// Go's nil interface state: the zero value marshals as `null`.
    /// Not constructible from any wire input — decoding `null` errors,
    /// matching Go's `missingDiscriminatorError`.
    Null,
}

impl ReconnectResult {
    /// Go `ReconnectResult.UnmarshalJSON`: dispatch on `type`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        let disc = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "replay" => Ok(Self::Replay(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "snapshot" => Ok(Self::Snapshot(serde_json::from_value(value).map_err(|e| e.to_string())?)),
            "" => Err("ReconnectResult: missing \"type\" discriminator".into()),
            other => Err(format!("ReconnectResult: unknown type {other:?}")),
        }
    }
}

impl Serialize for ReconnectResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Replay(v) => {
                let mut obj = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                obj["type"] = serde_json::Value::String("replay".to_string());
                obj.serialize(serializer)
            }
            Self::Snapshot(v) => {
                let mut obj = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                obj["type"] = serde_json::Value::String("snapshot".to_string());
                obj.serialize(serializer)
            }
            Self::Null => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for ReconnectResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

impl Default for ReconnectResult {
    /// Go zero value: the nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Null
    }
}

/// Port of `ahptypes.ReconnectSnapshotResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReconnectSnapshotResult {
    #[serde(default)]
    pub snapshots: Vec<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<ChannelDeliveryResumeResult>,
}

/// Port of `ahptypes.ResolveSessionConfigParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResolveSessionConfigParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, rename = "workingDirectory", skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<URI>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ResolveSessionConfigResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResolveSessionConfigResult {
    #[serde(default)]
    pub schema: SessionConfigSchema,
    #[serde(default)]
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ResourceCopyParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceCopyParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub source: URI,
    #[serde(default)]
    pub destination: URI,
    #[serde(default, rename = "failIfExists", skip_serializing_if = "Option::is_none")]
    pub fail_if_exists: Option<bool>,
}

/// Port of `ahptypes.ResourceDeleteParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceDeleteParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recursive: Option<bool>,
}

/// Port of `ahptypes.ResourceListParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceListParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: URI,
}

/// Port of `ahptypes.ResourceListResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceListResult {
    #[serde(default)]
    pub entries: Vec<DirectoryEntry>,
}

/// Port of `ahptypes.ResourceMkdirParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceMkdirParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: URI,
}

/// Port of `ahptypes.ResourceMoveParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceMoveParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub source: URI,
    #[serde(default)]
    pub destination: URI,
    #[serde(default, rename = "failIfExists", skip_serializing_if = "Option::is_none")]
    pub fail_if_exists: Option<bool>,
}

/// Port of `ahptypes.ResourceReadParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceReadParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<ContentEncoding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<i64>,
}

/// Port of `ahptypes.ResourceReadResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceReadResult {
    #[serde(default)]
    pub data: String,
    #[serde(default)]
    pub encoding: ContentEncoding,
    #[serde(default, rename = "contentType", skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
}

/// Port of `ahptypes.ResourceRequestParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceRequestParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<bool>,
}

/// Port of `ahptypes.ResourceResolveParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceResolveParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: URI,
    #[serde(default, rename = "followSymlinks", skip_serializing_if = "Option::is_none")]
    pub follow_symlinks: Option<bool>,
}

/// Port of `ahptypes.ResourceResolveResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceResolveResult {
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub r#type: ResourceType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctime: Option<String>,
    #[serde(default, rename = "contentType", skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
}

/// Port of `ahptypes.ResourceWriteParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceWriteParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub uri: URI,
    #[serde(default)]
    pub data: String,
    #[serde(default)]
    pub encoding: ContentEncoding,
    #[serde(default, rename = "contentType", skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, rename = "createOnly", skip_serializing_if = "Option::is_none")]
    pub create_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ResourceWriteMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i64>,
    #[serde(default, rename = "ifMatch", skip_serializing_if = "Option::is_none")]
    pub if_match: Option<String>,
}

/// Port of `ahptypes.SessionConfigCompletionsParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionConfigCompletionsParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, rename = "workingDirectory", skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<URI>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub property: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

/// Port of `ahptypes.SessionConfigCompletionsResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionConfigCompletionsResult {
    #[serde(default)]
    pub items: Vec<SessionConfigValueItem>,
}

/// Port of `ahptypes.SessionConfigValueItem` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionConfigValueItem {
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Port of `ahptypes.SideChatSource` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct SideChatSource {
    #[serde(default)]
    pub kind: ChatSourceKind,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SideChatSelection>,
}

/// Internal mirror for the forcing marshal (Go `type wire SideChatSource`).
#[derive(Serialize)]
struct SideChatSourceWire {
    #[serde(default)]
    pub kind: ChatSourceKind,
    #[serde(default)]
    pub chat: URI,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SideChatSelection>,
}

impl Serialize for SideChatSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut obj = serde_json::to_value(SideChatSourceWire { kind: self.kind.clone(), chat: self.chat.clone(), turn_id: self.turn_id.clone(), selection: self.selection.clone() })
            .map_err(serde::ser::Error::custom)?;
        obj["kind"] = serde_json::Value::String("sideChat".to_string());
        obj.serialize(serializer)
    }
}

/// Port of `ahptypes.SubscribeParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SubscribeParams {
    #[serde(default)]
    pub channel: URI,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<SubscriptionDeliveryOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<SubscribeView>,
    #[serde(default, rename = "flowControl", skip_serializing_if = "Option::is_none")]
    pub flow_control: Option<SubscriptionFlowControlOptions>,
}

/// Port of `ahptypes.SubscribeResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SubscribeResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
    #[serde(default, rename = "flowControl", skip_serializing_if = "Option::is_none")]
    pub flow_control: Option<ChannelFlowControl>,
}

/// Port of `ahptypes.SubscribeView` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SubscribeView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<i64>,
}

/// Port of `ahptypes.SubscriptionDeliveryOptions` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SubscriptionDeliveryOptions {
    #[serde(default, rename = "maxLatencyMs", skip_serializing_if = "Option::is_none")]
    pub max_latency_ms: Option<i64>,
}

/// Port of `ahptypes.SubscriptionFlowControlOptions` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SubscriptionFlowControlOptions {
    #[serde(default)]
    pub receive: ChannelReceiveLimits,
}

/// Port of `ahptypes.UnsubscribeParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UnsubscribeParams {
    #[serde(default)]
    pub channel: URI,
}

/// Port of `ahptypes.AuthenticateTargetKind` (`commands.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AuthenticateTargetKind {
    McpServer,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl AuthenticateTargetKind {
    /// Go `AuthenticateTargetKindMcpServer`.
    pub const MCP_SERVER: Self = Self::McpServer;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::McpServer => "mcpServer",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "mcpServer" => Self::McpServer,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for AuthenticateTargetKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for AuthenticateTargetKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for AuthenticateTargetKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChatMoveDestinationKind` (`commands.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatMoveDestinationKind {
    NewSession,
    Session,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChatMoveDestinationKind {
    /// Go `ChatMoveDestinationKindNewSession`.
    pub const NEW_SESSION: Self = Self::NewSession;
    /// Go `ChatMoveDestinationKindSession`.
    pub const SESSION: Self = Self::Session;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::NewSession => "newSession",
            Self::Session => "session",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "newSession" => Self::NewSession,
            "session" => Self::Session,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChatMoveDestinationKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChatMoveDestinationKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChatMoveDestinationKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ChatSourceKind` (`commands.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatSourceKind {
    Fork,
    SideChat,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ChatSourceKind {
    /// Go `ChatSourceKindFork`.
    pub const FORK: Self = Self::Fork;
    /// Go `ChatSourceKindSideChat`.
    pub const SIDE_CHAT: Self = Self::SideChat;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Fork => "fork",
            Self::SideChat => "sideChat",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "fork" => Self::Fork,
            "sideChat" => Self::SideChat,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ChatSourceKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ChatSourceKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ChatSourceKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.CompletionItemKind` (`commands.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CompletionItemKind {
    UserMessage,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl CompletionItemKind {
    /// Go `CompletionItemKindUserMessage`.
    pub const USER_MESSAGE: Self = Self::UserMessage;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::UserMessage => "userMessage",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "userMessage" => Self::UserMessage,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for CompletionItemKind {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for CompletionItemKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for CompletionItemKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ContentEncoding` (`commands.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ContentEncoding {
    Base64,
    Utf8,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ContentEncoding {
    /// Go `ContentEncodingBase64`.
    pub const BASE64: Self = Self::Base64;
    /// Go `ContentEncodingUtf8`.
    pub const UTF8: Self = Self::Utf8;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Base64 => "base64",
            Self::Utf8 => "utf-8",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "base64" => Self::Base64,
            "utf-8" => Self::Utf8,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ContentEncoding {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ContentEncoding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ContentEncoding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.PathStyle` (`commands.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PathStyle {
    Posix,
    Windows,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl PathStyle {
    /// Go `PathStylePosix`.
    pub const POSIX: Self = Self::Posix;
    /// Go `PathStyleWindows`.
    pub const WINDOWS: Self = Self::Windows;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Posix => "posix",
            Self::Windows => "windows",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "posix" => Self::Posix,
            "windows" => Self::Windows,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for PathStyle {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for PathStyle {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for PathStyle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ResourceType` (`commands.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceType {
    Directory,
    File,
    Symlink,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ResourceType {
    /// Go `ResourceTypeDirectory`.
    pub const DIRECTORY: Self = Self::Directory;
    /// Go `ResourceTypeFile`.
    pub const FILE: Self = Self::File;
    /// Go `ResourceTypeSymlink`.
    pub const SYMLINK: Self = Self::Symlink;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Directory => "directory",
            Self::File => "file",
            Self::Symlink => "symlink",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "directory" => Self::Directory,
            "file" => Self::File,
            "symlink" => Self::Symlink,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ResourceType {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ResourceType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ResourceType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Port of `ahptypes.ResourceWriteMode` (`commands.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceWriteMode {
    Append,
    Insert,
    Truncate,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ResourceWriteMode {
    /// Go `ResourceWriteModeAppend`.
    pub const APPEND: Self = Self::Append;
    /// Go `ResourceWriteModeInsert`.
    pub const INSERT: Self = Self::Insert;
    /// Go `ResourceWriteModeTruncate`.
    pub const TRUNCATE: Self = Self::Truncate;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::Append => "append",
            Self::Insert => "insert",
            Self::Truncate => "truncate",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "append" => Self::Append,
            "insert" => Self::Insert,
            "truncate" => Self::Truncate,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ResourceWriteMode {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ResourceWriteMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ResourceWriteMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}
