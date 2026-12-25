// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use std::collections::BTreeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.ReconnectParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconnectParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "clientId")]
    pub client_id: String,
    #[serde(rename = "lastSeenServerSeq")]
    pub last_seen_server_seq: i64,
    pub subscriptions: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<ChannelDeliveryResumeOptions>,
}

/// Port of `ahptypes.HostEnvironment` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostEnvironment {
    #[serde(rename = "pathStyle", default, skip_serializing_if = "Option::is_none")]
    pub path_style: Option<PathStyle>,
}

/// Port of `ahptypes.AutomationCapabilities` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<AutomationCreateCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedules: Option<AutomationScheduleCapabilities>,
    #[serde(rename = "runCancellation", default, skip_serializing_if = "Option::is_none")]
    pub run_cancellation: Option<AutomationRunCancellationCapability>,
    #[serde(rename = "runHistoryLimit", default, skip_serializing_if = "Option::is_none")]
    pub run_history_limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customizations: Option<AutomationCustomizationsCapability>,
}

/// Port of `ahptypes.SideChatSource` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SideChatSource {
    pub kind: ChatSourceKind,
    pub chat: URI,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SideChatSelection>,
}

/// Port of `ahptypes.ResourceListResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceListResult {
    pub entries: Vec<DirectoryEntry>,
}

/// Port of `ahptypes.ClientCapabilities` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientCapabilities {
    #[serde(rename = "mcpApps", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_apps: BTreeMap<String, serde_json::Value>,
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

/// Port of `ahptypes.InitializeResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeResult {
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
    #[serde(rename = "serverSeq")]
    pub server_seq: i64,
    #[serde(rename = "serverInfo", default, skip_serializing_if = "Option::is_none")]
    pub server_info: Option<Implementation>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub snapshots: Vec<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<HostEnvironment>,
    #[serde(rename = "defaultDirectory", default, skip_serializing_if = "Option::is_none")]
    pub default_directory: Option<URI>,
    #[serde(rename = "completionTriggerCharacters", default, skip_serializing_if = "Vec::is_empty")]
    pub completion_trigger_characters: Vec<String>,
    #[serde(rename = "terminalCommandPrefix", default, skip_serializing_if = "Option::is_none")]
    pub terminal_command_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<TelemetryCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automations: Option<AutomationCapabilities>,
    #[serde(rename = "tcpConnections", default, skip_serializing_if = "Option::is_none")]
    pub tcp_connections: Option<TcpConnectionsCapability>,
    #[serde(rename = "multipleChatProviders", default, skip_serializing_if = "Option::is_none")]
    pub multiple_chat_providers: Option<MultipleChatProvidersCapability>,
}

/// Port of `ahptypes.FetchTurnsParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchTurnsParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Port of `ahptypes.McpServerAuthenticateTarget` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerAuthenticateTarget {
    pub kind: AuthenticateTargetKind,
    pub session: URI,
    #[serde(rename = "customizationId")]
    pub customization_id: String,
}

/// Port of `ahptypes.ChannelDeliveryResumeResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelDeliveryResumeResult {
    pub items: Vec<ResumedChannelSubscription>,
}

/// Port of `ahptypes.ResourceResolveResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceResolveResult {
    pub uri: URI,
    pub r#type: ResourceType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctime: Option<String>,
    #[serde(rename = "contentType", default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
}

/// Port of `ahptypes.CompletionsParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionsParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub kind: CompletionItemKind,
    pub text: String,
    pub offset: i64,
}

/// Port of `ahptypes.SubscriptionDeliveryOptions` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionDeliveryOptions {
    #[serde(rename = "maxLatencyMs", default, skip_serializing_if = "Option::is_none")]
    pub max_latency_ms: Option<i64>,
}

/// Port of `ahptypes.ResourceWriteParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceWriteParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: URI,
    pub data: String,
    pub encoding: ContentEncoding,
    #[serde(rename = "contentType", default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(rename = "createOnly", default, skip_serializing_if = "Option::is_none")]
    pub create_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ResourceWriteMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i64>,
    #[serde(rename = "ifMatch", default, skip_serializing_if = "Option::is_none")]
    pub if_match: Option<String>,
}

/// Port of `ahptypes.ChatMoveToSessionDestination` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMoveToSessionDestination {
    pub kind: ChatMoveDestinationKind,
    pub session: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<URI>,
}

/// Port of `ahptypes.ResourceDeleteParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceDeleteParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recursive: Option<bool>,
}

/// Port of `ahptypes.AutomationRunCancellationCapability` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunCancellationCapability {
}

/// Port of `ahptypes.SubscribeView` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscribeView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<i64>,
}

/// Port of `ahptypes.CreateTerminalParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateTerminalParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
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

/// Port of `ahptypes.ForkChatSource` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForkChatSource {
    pub kind: ChatSourceKind,
    pub chat: URI,
    #[serde(rename = "turnId")]
    pub turn_id: String,
}

/// Port of `ahptypes.ResolveSessionConfigParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolveSessionConfigParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(rename = "workingDirectory", default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<URI>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ReconnectSnapshotResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconnectSnapshotResult {
    pub snapshots: Vec<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<ChannelDeliveryResumeResult>,
}

/// Port of `ahptypes.SubscribeParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscribeParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<SubscriptionDeliveryOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<SubscribeView>,
    #[serde(rename = "flowControl", default, skip_serializing_if = "Option::is_none")]
    pub flow_control: Option<SubscriptionFlowControlOptions>,
}

/// Port of `ahptypes.DispatchActionParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DispatchActionParams {
    pub channel: URI,
    #[serde(rename = "clientSeq")]
    pub client_seq: i64,
    pub action: StateAction,
}

/// Port of `ahptypes.ResourceResolveParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceResolveParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: URI,
    #[serde(rename = "followSymlinks", default, skip_serializing_if = "Option::is_none")]
    pub follow_symlinks: Option<bool>,
}

/// Port of `ahptypes.DisposeChatParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisposeChatParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ResourceReadResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceReadResult {
    pub data: String,
    pub encoding: ContentEncoding,
    #[serde(rename = "contentType", default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
}

/// Port of `ahptypes.DisposeTerminalParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisposeTerminalParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ResourceRequestParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceRequestParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<bool>,
}

/// Port of `ahptypes.CreateChatParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateChatParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub chat: URI,
    #[serde(rename = "initialMessage", default, skip_serializing_if = "Option::is_none")]
    pub initial_message: Option<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ChatSource>,
    #[serde(rename = "workingDirectories", default, skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// Port of `ahptypes.SessionConfigCompletionsParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigCompletionsParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(rename = "workingDirectory", default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<URI>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    pub property: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

/// Port of `ahptypes.DisposeSessionParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisposeSessionParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.CreateSessionParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateSessionParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(rename = "workingDirectories", default, skip_serializing_if = "Vec::is_empty")]
    pub working_directories: Vec<URI>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "activeClient", default, skip_serializing_if = "Option::is_none")]
    pub active_client: Option<SessionActiveClient>,
    #[serde(rename = "progressToken", default, skip_serializing_if = "Option::is_none")]
    pub progress_token: Option<String>,
}

/// Port of `ahptypes.ResolveSessionConfigResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolveSessionConfigResult {
    pub schema: SessionConfigSchema,
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.MoveChatResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveChatResult {
    pub session: URI,
}

/// Port of `ahptypes.AutomationCreateCapability` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationCreateCapability {
}

/// Port of `ahptypes.CompletionItem` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionItem {
    #[serde(rename = "insertText")]
    pub insert_text: String,
    #[serde(rename = "rangeStart", default, skip_serializing_if = "Option::is_none")]
    pub range_start: Option<i64>,
    #[serde(rename = "rangeEnd", default, skip_serializing_if = "Option::is_none")]
    pub range_end: Option<i64>,
    pub attachment: MessageAttachment,
}

/// Port of `ahptypes.ResourceReadParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceReadParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<ContentEncoding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<i64>,
}

/// Port of `ahptypes.ResourceCopyParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceCopyParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub source: URI,
    pub destination: URI,
    #[serde(rename = "failIfExists", default, skip_serializing_if = "Option::is_none")]
    pub fail_if_exists: Option<bool>,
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
        }
    }
}

impl<'de> Deserialize<'de> for ReconnectResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.AutomationCustomizationsCapability` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationCustomizationsCapability {
}

/// Port of `ahptypes.SessionConfigValueItem` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigValueItem {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Port of `ahptypes.MultipleChatProvidersCapability` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultipleChatProvidersCapability {
}

/// Port of `ahptypes.SubscribeResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscribeResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
    #[serde(rename = "flowControl", default, skip_serializing_if = "Option::is_none")]
    pub flow_control: Option<ChannelFlowControl>,
}

/// Port of `ahptypes.SubscriptionFlowControlOptions` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionFlowControlOptions {
    pub receive: ChannelReceiveLimits,
}

/// Port of `ahptypes.CompletionsResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionsResult {
    pub items: Vec<CompletionItem>,
}

/// Port of `ahptypes.ReconnectReplayResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconnectReplayResult {
    pub actions: Vec<ActionEnvelope>,
    pub missing: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<ChannelDeliveryResumeResult>,
}

/// Port of `ahptypes.SessionConfigCompletionsResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigCompletionsResult {
    pub items: Vec<SessionConfigValueItem>,
}

/// Port of `ahptypes.ListSessionsResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListSessionsResult {
    #[serde(rename = "nextCursor", default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub items: Vec<SessionSummary>,
}

/// Port of `ahptypes.MoveChatParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveChatParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub destination: ChatMoveDestination,
}

/// Port of `ahptypes.ChannelDeliveryResumeOptions` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelDeliveryResumeOptions {
    pub items: Vec<ChannelDeliveryResumeParams>,
}

/// Port of `ahptypes.CreateResourceWatchParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateResourceWatchParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recursive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excludes: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub includes: Option<serde_json::Value>,
}

/// Port of `ahptypes.AutomationScheduleCapabilities` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationScheduleCapabilities {
    #[serde(rename = "minIntervalMinutes", default, skip_serializing_if = "Option::is_none")]
    pub min_interval_minutes: Option<i64>,
}

/// Port of `ahptypes.ChatMoveToNewSessionDestination` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMoveToNewSessionDestination {
    pub kind: ChatMoveDestinationKind,
}

/// Port of `ahptypes.UnsubscribeParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnsubscribeParams {
    pub channel: URI,
}

/// Port of `ahptypes.ChannelDeliveryResumeParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelDeliveryResumeParams {
    pub channel: URI,
    #[serde(rename = "flowControl")]
    pub flow_control: SubscriptionFlowControlOptions,
    #[serde(rename = "lastAppliedServerSeq", default, skip_serializing_if = "Option::is_none")]
    pub last_applied_server_seq: Option<i64>,
}

/// Port of `ahptypes.ResourceMkdirParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceMkdirParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: URI,
}

/// Port of `ahptypes.AuthenticateParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthenticateParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub resource: String,
    pub token: String,
    #[serde(rename = "expiresIn", default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<AuthenticateTarget>,
    #[serde(rename = "accountId", default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

/// Port of `ahptypes.CreateResourceWatchResult` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateResourceWatchResult {
    pub channel: URI,
}

/// Port of `ahptypes.ResourceListParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceListParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub uri: URI,
}

/// Port of `ahptypes.Implementation` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Implementation {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Port of `ahptypes.ListSessionsParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListSessionsParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Port of `ahptypes.ResourceMoveParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceMoveParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub source: URI,
    pub destination: URI,
    #[serde(rename = "failIfExists", default, skip_serializing_if = "Option::is_none")]
    pub fail_if_exists: Option<bool>,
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

/// Port of `ahptypes.DirectoryEntry` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub r#type: String,
}

/// Port of `ahptypes.InitializeParams` (`commands.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeParams {
    pub channel: URI,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "protocolVersions")]
    pub protocol_versions: Vec<String>,
    #[serde(rename = "clientId")]
    pub client_id: String,
    #[serde(rename = "clientInfo", default, skip_serializing_if = "Option::is_none")]
    pub client_info: Option<Implementation>,
    #[serde(rename = "initialSubscriptions", default, skip_serializing_if = "Vec::is_empty")]
    pub initial_subscriptions: Vec<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ClientCapabilities>,
}

/// Port of `ahptypes.ChatSourceKind` (`commands.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatSourceKind {
    #[serde(rename = "fork")]
    Fork,
    #[serde(rename = "sideChat")]
    SideChat,
}

impl ChatSourceKind {
    /// Go `ChatSourceKindFork`.
    pub const FORK: Self = Self::Fork;
    /// Go `ChatSourceKindSideChat`.
    pub const SIDE_CHAT: Self = Self::SideChat;
}

/// Port of `ahptypes.AuthenticateTargetKind` (`commands.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthenticateTargetKind {
    #[serde(rename = "mcpServer")]
    McpServer,
}

impl AuthenticateTargetKind {
    /// Go `AuthenticateTargetKindMcpServer`.
    pub const MCP_SERVER: Self = Self::McpServer;
}

/// Port of `ahptypes.ContentEncoding` (`commands.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContentEncoding {
    #[serde(rename = "base64")]
    Base64,
    #[serde(rename = "utf-8")]
    Utf8,
}

impl ContentEncoding {
    /// Go `ContentEncodingBase64`.
    pub const BASE64: Self = Self::Base64;
    /// Go `ContentEncodingUtf8`.
    pub const UTF8: Self = Self::Utf8;
}

/// Port of `ahptypes.ResourceWriteMode` (`commands.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResourceWriteMode {
    #[serde(rename = "truncate")]
    Truncate,
    #[serde(rename = "insert")]
    Insert,
    #[serde(rename = "append")]
    Append,
}

impl ResourceWriteMode {
    /// Go `ResourceWriteModeTruncate`.
    pub const TRUNCATE: Self = Self::Truncate;
    /// Go `ResourceWriteModeInsert`.
    pub const INSERT: Self = Self::Insert;
    /// Go `ResourceWriteModeAppend`.
    pub const APPEND: Self = Self::Append;
}

/// Port of `ahptypes.ResourceType` (`commands.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResourceType {
    #[serde(rename = "file")]
    File,
    #[serde(rename = "directory")]
    Directory,
    #[serde(rename = "symlink")]
    Symlink,
}

impl ResourceType {
    /// Go `ResourceTypeFile`.
    pub const FILE: Self = Self::File;
    /// Go `ResourceTypeDirectory`.
    pub const DIRECTORY: Self = Self::Directory;
    /// Go `ResourceTypeSymlink`.
    pub const SYMLINK: Self = Self::Symlink;
}

/// Port of `ahptypes.ChatMoveDestinationKind` (`commands.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatMoveDestinationKind {
    #[serde(rename = "newSession")]
    NewSession,
    #[serde(rename = "session")]
    Session,
}

impl ChatMoveDestinationKind {
    /// Go `ChatMoveDestinationKindNewSession`.
    pub const NEW_SESSION: Self = Self::NewSession;
    /// Go `ChatMoveDestinationKindSession`.
    pub const SESSION: Self = Self::Session;
}

/// Port of `ahptypes.CompletionItemKind` (`commands.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CompletionItemKind {
    #[serde(rename = "userMessage")]
    UserMessage,
}

impl CompletionItemKind {
    /// Go `CompletionItemKindUserMessage`.
    pub const USER_MESSAGE: Self = Self::UserMessage;
}

/// Port of `ahptypes.PathStyle` (`commands.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PathStyle {
    #[serde(rename = "posix")]
    Posix,
    #[serde(rename = "windows")]
    Windows,
}

impl PathStyle {
    /// Go `PathStylePosix`.
    pub const POSIX: Self = Self::Posix;
    /// Go `PathStyleWindows`.
    pub const WINDOWS: Self = Self::Windows;
}
