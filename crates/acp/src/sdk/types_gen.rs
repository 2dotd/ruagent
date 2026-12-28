// @generated — mechanical port of acp-go-sdk v0.13.5 types_gen.go
// by crates/acp/scripts/gen_types.py. DO NOT EDIT BY HAND.
//
// Regenerate with:
//   python3 crates/acp/scripts/gen_types.py <acp-go-sdk@v0.13.5 path> \
//     --seeds crates/acp/scripts/acp_seeds.txt \
//     --out crates/acp/src/sdk/types_gen.rs
//
// Wire semantics mirror the generated Go: struct tags/omitempty map to
// serde attributes; unions decode discriminator-first then by required-field
// presence; required fields error when missing (Go defers to Validate,
// dispatch maps both to invalid_params).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

// --- serde skip helpers (Go `omitempty` semantics) ---

pub fn skip_if_false(b: &bool) -> bool {
    !*b
}

/// Skip/empty helper for string-kind fields (String, string aliases,
/// newtypes). The `AsRef<str>` bound keeps type inference unambiguous
/// (plain `s.as_ref()` is ambiguous — String has several AsRef impls).
pub fn go_str_empty<T: AsRef<str>>(s: &T) -> bool {
    s.as_ref().is_empty()
}

pub fn skip_if_i64_zero(i: &i64) -> bool {
    *i == 0
}

pub fn skip_if_f64_zero(f: &f64) -> bool {
    *f == 0.0
}

pub fn skip_if_none_or_empty_map(m: &Option<HashMap<String, Value>>) -> bool {
    match m {
        None => true,
        Some(m) => m.is_empty(),
    }
}

// --- constants (acp-go-sdk constants_gen.go) ---

/// Go `ProtocolVersionNumber`.
pub const PROTOCOL_VERSION_NUMBER: i64 = 1;

/// Go `AgentMethodAuthenticate`.
pub const AGENT_METHOD_AUTHENTICATE: &str = "authenticate";
/// Go `AgentMethodDocumentDidChange`.
pub const AGENT_METHOD_DOCUMENT_DID_CHANGE: &str = "document/didChange";
/// Go `AgentMethodDocumentDidClose`.
pub const AGENT_METHOD_DOCUMENT_DID_CLOSE: &str = "document/didClose";
/// Go `AgentMethodDocumentDidFocus`.
pub const AGENT_METHOD_DOCUMENT_DID_FOCUS: &str = "document/didFocus";
/// Go `AgentMethodDocumentDidOpen`.
pub const AGENT_METHOD_DOCUMENT_DID_OPEN: &str = "document/didOpen";
/// Go `AgentMethodDocumentDidSave`.
pub const AGENT_METHOD_DOCUMENT_DID_SAVE: &str = "document/didSave";
/// Go `AgentMethodInitialize`.
pub const AGENT_METHOD_INITIALIZE: &str = "initialize";
/// Go `AgentMethodLogout`.
pub const AGENT_METHOD_LOGOUT: &str = "logout";
/// Go `AgentMethodMcpMessage`.
pub const AGENT_METHOD_MCP_MESSAGE: &str = "mcp/message";
/// Go `AgentMethodNesAccept`.
pub const AGENT_METHOD_NES_ACCEPT: &str = "nes/accept";
/// Go `AgentMethodNesClose`.
pub const AGENT_METHOD_NES_CLOSE: &str = "nes/close";
/// Go `AgentMethodNesReject`.
pub const AGENT_METHOD_NES_REJECT: &str = "nes/reject";
/// Go `AgentMethodNesStart`.
pub const AGENT_METHOD_NES_START: &str = "nes/start";
/// Go `AgentMethodNesSuggest`.
pub const AGENT_METHOD_NES_SUGGEST: &str = "nes/suggest";
/// Go `AgentMethodProvidersDisable`.
pub const AGENT_METHOD_PROVIDERS_DISABLE: &str = "providers/disable";
/// Go `AgentMethodProvidersList`.
pub const AGENT_METHOD_PROVIDERS_LIST: &str = "providers/list";
/// Go `AgentMethodProvidersSet`.
pub const AGENT_METHOD_PROVIDERS_SET: &str = "providers/set";
/// Go `AgentMethodSessionCancel`.
pub const AGENT_METHOD_SESSION_CANCEL: &str = "session/cancel";
/// Go `AgentMethodSessionClose`.
pub const AGENT_METHOD_SESSION_CLOSE: &str = "session/close";
/// Go `AgentMethodSessionDelete`.
pub const AGENT_METHOD_SESSION_DELETE: &str = "session/delete";
/// Go `AgentMethodSessionFork`.
pub const AGENT_METHOD_SESSION_FORK: &str = "session/fork";
/// Go `AgentMethodSessionList`.
pub const AGENT_METHOD_SESSION_LIST: &str = "session/list";
/// Go `AgentMethodSessionLoad`.
pub const AGENT_METHOD_SESSION_LOAD: &str = "session/load";
/// Go `AgentMethodSessionNew`.
pub const AGENT_METHOD_SESSION_NEW: &str = "session/new";
/// Go `AgentMethodSessionPrompt`.
pub const AGENT_METHOD_SESSION_PROMPT: &str = "session/prompt";
/// Go `AgentMethodSessionResume`.
pub const AGENT_METHOD_SESSION_RESUME: &str = "session/resume";
/// Go `AgentMethodSessionSetConfigOption`.
pub const AGENT_METHOD_SESSION_SET_CONFIG_OPTION: &str = "session/set_config_option";
/// Go `AgentMethodSessionSetMode`.
pub const AGENT_METHOD_SESSION_SET_MODE: &str = "session/set_mode";

/// Go `ClientMethodElicitationComplete`.
pub const CLIENT_METHOD_ELICITATION_COMPLETE: &str = "elicitation/complete";
/// Go `ClientMethodElicitationCreate`.
pub const CLIENT_METHOD_ELICITATION_CREATE: &str = "elicitation/create";
/// Go `ClientMethodFsReadTextFile`.
pub const CLIENT_METHOD_FS_READ_TEXT_FILE: &str = "fs/read_text_file";
/// Go `ClientMethodFsWriteTextFile`.
pub const CLIENT_METHOD_FS_WRITE_TEXT_FILE: &str = "fs/write_text_file";
/// Go `ClientMethodMcpConnect`.
pub const CLIENT_METHOD_MCP_CONNECT: &str = "mcp/connect";
/// Go `ClientMethodMcpDisconnect`.
pub const CLIENT_METHOD_MCP_DISCONNECT: &str = "mcp/disconnect";
/// Go `ClientMethodMcpMessage`.
pub const CLIENT_METHOD_MCP_MESSAGE: &str = "mcp/message";
/// Go `ClientMethodSessionRequestPermission`.
pub const CLIENT_METHOD_SESSION_REQUEST_PERMISSION: &str = "session/request_permission";
/// Go `ClientMethodSessionUpdate`.
pub const CLIENT_METHOD_SESSION_UPDATE: &str = "session/update";
/// Go `ClientMethodTerminalCreate`.
pub const CLIENT_METHOD_TERMINAL_CREATE: &str = "terminal/create";
/// Go `ClientMethodTerminalKill`.
pub const CLIENT_METHOD_TERMINAL_KILL: &str = "terminal/kill";
/// Go `ClientMethodTerminalOutput`.
pub const CLIENT_METHOD_TERMINAL_OUTPUT: &str = "terminal/output";
/// Go `ClientMethodTerminalRelease`.
pub const CLIENT_METHOD_TERMINAL_RELEASE: &str = "terminal/release";
/// Go `ClientMethodTerminalWaitForExit`.
pub const CLIENT_METHOD_TERMINAL_WAIT_FOR_EXIT: &str = "terminal/wait_for_exit";

/// Go `type McpServerAcpId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type McpServerAcpId = String;

/// Go `type PermissionOptionId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type PermissionOptionId = String;

/// Go `type PermissionOptionKind string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PermissionOptionKind(pub String);

impl PermissionOptionKind {
    /// Go `PermissionOptionKindAllowOnce`.
    pub fn allow_once() -> Self {
        Self("allow_once".into())
    }
    /// Go `PermissionOptionKindAllowAlways`.
    pub fn allow_always() -> Self {
        Self("allow_always".into())
    }
    /// Go `PermissionOptionKindRejectOnce`.
    pub fn reject_once() -> Self {
        Self("reject_once".into())
    }
    /// Go `PermissionOptionKindRejectAlways`.
    pub fn reject_always() -> Self {
        Self("reject_always".into())
    }
}

impl From<&str> for PermissionOptionKind {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<PermissionOptionKind> for String {
    fn from(v: PermissionOptionKind) -> Self {
        v.0
    }
}

impl AsRef<str> for PermissionOptionKind {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type PlanEntryPriority string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlanEntryPriority(pub String);

impl PlanEntryPriority {
    /// Go `PlanEntryPriorityHigh`.
    pub fn high() -> Self {
        Self("high".into())
    }
    /// Go `PlanEntryPriorityMedium`.
    pub fn medium() -> Self {
        Self("medium".into())
    }
    /// Go `PlanEntryPriorityLow`.
    pub fn low() -> Self {
        Self("low".into())
    }
}

impl From<&str> for PlanEntryPriority {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<PlanEntryPriority> for String {
    fn from(v: PlanEntryPriority) -> Self {
        v.0
    }
}

impl AsRef<str> for PlanEntryPriority {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type PlanEntryStatus string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlanEntryStatus(pub String);

impl PlanEntryStatus {
    /// Go `PlanEntryStatusPending`.
    pub fn pending() -> Self {
        Self("pending".into())
    }
    /// Go `PlanEntryStatusInProgress`.
    pub fn in_progress() -> Self {
        Self("in_progress".into())
    }
    /// Go `PlanEntryStatusCompleted`.
    pub fn completed() -> Self {
        Self("completed".into())
    }
}

impl From<&str> for PlanEntryStatus {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<PlanEntryStatus> for String {
    fn from(v: PlanEntryStatus) -> Self {
        v.0
    }
}

impl AsRef<str> for PlanEntryStatus {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type PlanId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type PlanId = String;

/// Go `type PositionEncodingKind string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PositionEncodingKind(pub String);

impl PositionEncodingKind {
    /// Go `PositionEncodingKindUtf16`.
    pub fn utf16() -> Self {
        Self("utf-16".into())
    }
    /// Go `PositionEncodingKindUtf32`.
    pub fn utf32() -> Self {
        Self("utf-32".into())
    }
    /// Go `PositionEncodingKindUtf8`.
    pub fn utf8() -> Self {
        Self("utf-8".into())
    }
}

impl From<&str> for PositionEncodingKind {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<PositionEncodingKind> for String {
    fn from(v: PositionEncodingKind) -> Self {
        v.0
    }
}

impl AsRef<str> for PositionEncodingKind {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type ProtocolVersion int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ProtocolVersion = i64;

/// Go `type Role string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Role(pub String);

impl Role {
    /// Go `RoleAssistant`.
    pub fn assistant() -> Self {
        Self("assistant".into())
    }
    /// Go `RoleUser`.
    pub fn user() -> Self {
        Self("user".into())
    }
}

impl From<&str> for Role {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<Role> for String {
    fn from(v: Role) -> Self {
        v.0
    }
}

impl AsRef<str> for Role {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type SessionConfigGroupId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type SessionConfigGroupId = String;

/// Go `type SessionConfigId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type SessionConfigId = String;

/// Go `type SessionConfigOptionCategory string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionConfigOptionCategory(pub String);

impl SessionConfigOptionCategory {
    /// Go `SessionConfigOptionCategoryMode`.
    pub fn mode() -> Self {
        Self("mode".into())
    }
    /// Go `SessionConfigOptionCategoryModel`.
    pub fn model() -> Self {
        Self("model".into())
    }
    /// Go `SessionConfigOptionCategoryThoughtLevel`.
    pub fn thought_level() -> Self {
        Self("thought_level".into())
    }
}

impl From<&str> for SessionConfigOptionCategory {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<SessionConfigOptionCategory> for String {
    fn from(v: SessionConfigOptionCategory) -> Self {
        v.0
    }
}

impl AsRef<str> for SessionConfigOptionCategory {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type SessionConfigSelectOptionsGrouped []SessionConfigSelectGroup` (acp-go-sdk v0.13.5 types_gen.go).
pub type SessionConfigSelectOptionsGrouped = Vec<SessionConfigSelectGroup>;

/// Go `type SessionConfigSelectOptionsUngrouped []SessionConfigSelectOption` (acp-go-sdk v0.13.5 types_gen.go).
pub type SessionConfigSelectOptionsUngrouped = Vec<SessionConfigSelectOption>;

/// Go `type SessionConfigValueId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type SessionConfigValueId = String;

/// Go `type SessionId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type SessionId = String;

/// Go `type SessionModeId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type SessionModeId = String;

/// Go `type StopReason string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StopReason(pub String);

impl StopReason {
    /// Go `StopReasonEndTurn`.
    pub fn end_turn() -> Self {
        Self("end_turn".into())
    }
    /// Go `StopReasonMaxTokens`.
    pub fn max_tokens() -> Self {
        Self("max_tokens".into())
    }
    /// Go `StopReasonMaxTurnRequests`.
    pub fn max_turn_requests() -> Self {
        Self("max_turn_requests".into())
    }
    /// Go `StopReasonRefusal`.
    pub fn refusal() -> Self {
        Self("refusal".into())
    }
    /// Go `StopReasonCancelled`.
    pub fn cancelled() -> Self {
        Self("cancelled".into())
    }
}

impl From<&str> for StopReason {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<StopReason> for String {
    fn from(v: StopReason) -> Self {
        v.0
    }
}

impl AsRef<str> for StopReason {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type TextDocumentSyncKind string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TextDocumentSyncKind(pub String);

impl TextDocumentSyncKind {
    /// Go `TextDocumentSyncKindFull`.
    pub fn full() -> Self {
        Self("full".into())
    }
    /// Go `TextDocumentSyncKindIncremental`.
    pub fn incremental() -> Self {
        Self("incremental".into())
    }
}

impl From<&str> for TextDocumentSyncKind {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<TextDocumentSyncKind> for String {
    fn from(v: TextDocumentSyncKind) -> Self {
        v.0
    }
}

impl AsRef<str> for TextDocumentSyncKind {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type ToolCallId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type ToolCallId = String;

/// Go `type ToolCallStatus string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolCallStatus(pub String);

impl ToolCallStatus {
    /// Go `ToolCallStatusPending`.
    pub fn pending() -> Self {
        Self("pending".into())
    }
    /// Go `ToolCallStatusInProgress`.
    pub fn in_progress() -> Self {
        Self("in_progress".into())
    }
    /// Go `ToolCallStatusCompleted`.
    pub fn completed() -> Self {
        Self("completed".into())
    }
    /// Go `ToolCallStatusFailed`.
    pub fn failed() -> Self {
        Self("failed".into())
    }
}

impl From<&str> for ToolCallStatus {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<ToolCallStatus> for String {
    fn from(v: ToolCallStatus) -> Self {
        v.0
    }
}

impl AsRef<str> for ToolCallStatus {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type ToolKind string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolKind(pub String);

impl ToolKind {
    /// Go `ToolKindRead`.
    pub fn read() -> Self {
        Self("read".into())
    }
    /// Go `ToolKindEdit`.
    pub fn edit() -> Self {
        Self("edit".into())
    }
    /// Go `ToolKindDelete`.
    pub fn delete() -> Self {
        Self("delete".into())
    }
    /// Go `ToolKindMove`.
    pub fn r#move() -> Self {
        Self("move".into())
    }
    /// Go `ToolKindSearch`.
    pub fn search() -> Self {
        Self("search".into())
    }
    /// Go `ToolKindExecute`.
    pub fn execute() -> Self {
        Self("execute".into())
    }
    /// Go `ToolKindThink`.
    pub fn think() -> Self {
        Self("think".into())
    }
    /// Go `ToolKindFetch`.
    pub fn fetch() -> Self {
        Self("fetch".into())
    }
    /// Go `ToolKindSwitchMode`.
    pub fn switch_mode() -> Self {
        Self("switch_mode".into())
    }
    /// Go `ToolKindOther`.
    pub fn other() -> Self {
        Self("other".into())
    }
}

impl From<&str> for ToolKind {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<ToolKind> for String {
    fn from(v: ToolKind) -> Self {
        v.0
    }
}

impl AsRef<str> for ToolKind {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type UnstableElicitationId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type UnstableElicitationId = String;

/// Go `type UnstableElicitationSchemaType string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnstableElicitationSchemaType(pub String);

impl UnstableElicitationSchemaType {
    /// Go `UnstableElicitationSchemaTypeObject`.
    pub fn object() -> Self {
        Self("object".into())
    }
}

impl From<&str> for UnstableElicitationSchemaType {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<UnstableElicitationSchemaType> for String {
    fn from(v: UnstableElicitationSchemaType) -> Self {
        v.0
    }
}

impl AsRef<str> for UnstableElicitationSchemaType {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type UnstableLlmProtocol string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnstableLlmProtocol(pub String);

impl UnstableLlmProtocol {
    /// Go `UnstableLlmProtocolAnthropic`.
    pub fn anthropic() -> Self {
        Self("anthropic".into())
    }
    /// Go `UnstableLlmProtocolOpenai`.
    pub fn openai() -> Self {
        Self("openai".into())
    }
    /// Go `UnstableLlmProtocolAzure`.
    pub fn azure() -> Self {
        Self("azure".into())
    }
    /// Go `UnstableLlmProtocolVertex`.
    pub fn vertex() -> Self {
        Self("vertex".into())
    }
    /// Go `UnstableLlmProtocolBedrock`.
    pub fn bedrock() -> Self {
        Self("bedrock".into())
    }
}

impl From<&str> for UnstableLlmProtocol {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<UnstableLlmProtocol> for String {
    fn from(v: UnstableLlmProtocol) -> Self {
        v.0
    }
}

impl AsRef<str> for UnstableLlmProtocol {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type UnstableMcpConnectionId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type UnstableMcpConnectionId = String;

/// Go `type UnstableMcpServerAcpId string` (acp-go-sdk v0.13.5 types_gen.go).
pub type UnstableMcpServerAcpId = String;

/// Go `type UnstableNesDiagnosticSeverity string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnstableNesDiagnosticSeverity(pub String);

impl UnstableNesDiagnosticSeverity {
    /// Go `UnstableNesDiagnosticSeverityError`.
    pub fn error() -> Self {
        Self("error".into())
    }
    /// Go `UnstableNesDiagnosticSeverityWarning`.
    pub fn warning() -> Self {
        Self("warning".into())
    }
    /// Go `UnstableNesDiagnosticSeverityInformation`.
    pub fn information() -> Self {
        Self("information".into())
    }
    /// Go `UnstableNesDiagnosticSeverityHint`.
    pub fn hint() -> Self {
        Self("hint".into())
    }
}

impl From<&str> for UnstableNesDiagnosticSeverity {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<UnstableNesDiagnosticSeverity> for String {
    fn from(v: UnstableNesDiagnosticSeverity) -> Self {
        v.0
    }
}

impl AsRef<str> for UnstableNesDiagnosticSeverity {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type UnstableNesRejectReason string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnstableNesRejectReason(pub String);

impl UnstableNesRejectReason {
    /// Go `UnstableNesRejectReasonRejected`.
    pub fn rejected() -> Self {
        Self("rejected".into())
    }
    /// Go `UnstableNesRejectReasonIgnored`.
    pub fn ignored() -> Self {
        Self("ignored".into())
    }
    /// Go `UnstableNesRejectReasonReplaced`.
    pub fn replaced() -> Self {
        Self("replaced".into())
    }
    /// Go `UnstableNesRejectReasonCancelled`.
    pub fn cancelled() -> Self {
        Self("cancelled".into())
    }
}

impl From<&str> for UnstableNesRejectReason {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<UnstableNesRejectReason> for String {
    fn from(v: UnstableNesRejectReason) -> Self {
        v.0
    }
}

impl AsRef<str> for UnstableNesRejectReason {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type UnstableNesTriggerKind string` with named constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnstableNesTriggerKind(pub String);

impl UnstableNesTriggerKind {
    /// Go `UnstableNesTriggerKindAutomatic`.
    pub fn automatic() -> Self {
        Self("automatic".into())
    }
    /// Go `UnstableNesTriggerKindDiagnostic`.
    pub fn diagnostic() -> Self {
        Self("diagnostic".into())
    }
    /// Go `UnstableNesTriggerKindManual`.
    pub fn manual() -> Self {
        Self("manual".into())
    }
}

impl From<&str> for UnstableNesTriggerKind {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

impl From<UnstableNesTriggerKind> for String {
    fn from(v: UnstableNesTriggerKind) -> Self {
        v.0
    }
}

impl AsRef<str> for UnstableNesTriggerKind {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Go `type ErrorCodeParseError int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ErrorCodeParseError = i64;

/// Go `type ErrorCodeInvalidRequest int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ErrorCodeInvalidRequest = i64;

/// Go `type ErrorCodeMethodNotFound int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ErrorCodeMethodNotFound = i64;

/// Go `type ErrorCodeInvalidParams int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ErrorCodeInvalidParams = i64;

/// Go `type ErrorCodeInternalError int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ErrorCodeInternalError = i64;

/// Go `type ErrorCodeAuthenticationRequired int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ErrorCodeAuthenticationRequired = i64;

/// Go `type ErrorCodeResourceNotFound int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ErrorCodeResourceNotFound = i64;

/// Go `type ErrorCodeOther int` (acp-go-sdk v0.13.5 types_gen.go).
pub type ErrorCodeOther = i64;

/// Go `type RequestIdNumber int` (acp-go-sdk v0.13.5 types_gen.go).
pub type RequestIdNumber = i64;

/// Go `type RequestIdStr string` (acp-go-sdk v0.13.5 types_gen.go).
pub type RequestIdStr = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AgentAuthCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AgentAuthCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logout: Option<LogoutCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AgentCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AgentCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default)]
    pub auth: AgentAuthCapabilities,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub load_session: bool,
    #[serde(default)]
    pub mcp_capabilities: McpCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nes: Option<NesCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_encoding: Option<PositionEncodingKind>,
    #[serde(default)]
    pub prompt_capabilities: PromptCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<ProvidersCapabilities>,
    #[serde(default)]
    pub session_capabilities: SessionCapabilities,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `Annotations` (acp-go-sdk v0.13.5 types_gen.go).
pub struct Annotations {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audience: Vec<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AuthCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AuthCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub terminal: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AuthEnvVar` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AuthEnvVar {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AuthMethodAgent` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AuthMethodAgent {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AuthMethodEnvVarInline` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AuthMethodEnvVarInline {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub name: String,
    pub r#type: String,
    pub vars: Vec<AuthEnvVar>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AuthMethodTerminalInline` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AuthMethodTerminalInline {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "skip_if_none_or_empty_map")]
    pub env: Option<HashMap<String, Value>>,
    pub id: String,
    pub name: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AuthenticateRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AuthenticateRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub method_id: String,
}

impl AuthenticateRequest {
    /// Go `(*AuthenticateRequest).Validate` (types_gen.go:717).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.method_id) {
            return Err("methodId is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AuthenticateResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AuthenticateResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl AuthenticateResponse {
    /// Go `(*AuthenticateResponse).Validate` (types_gen.go:734).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `AvailableCommand` (acp-go-sdk v0.13.5 types_gen.go).
pub struct AvailableCommand {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<AvailableCommandInput>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `BlobResourceContents` (acp-go-sdk v0.13.5 types_gen.go).
pub struct BlobResourceContents {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub blob: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `CancelNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct CancelNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
}

impl CancelNotification {
    /// Go `(*CancelNotification).Validate` (types_gen.go:848).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ClientCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ClientCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default)]
    pub auth: AuthCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elicitation: Option<ElicitationCapabilities>,
    #[serde(default)]
    pub fs: FileSystemCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nes: Option<ClientNesCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_capabilities: Option<PlanCapabilities>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub position_encodings: Vec<PositionEncodingKind>,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub terminal: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ClientNesCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ClientNesCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<NesJumpCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename: Option<NesRenameCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_and_replace: Option<NesSearchAndReplaceCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `CloseSessionRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct CloseSessionRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
}

impl CloseSessionRequest {
    /// Go `(*CloseSessionRequest).Validate` (types_gen.go:1120).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `CloseSessionResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct CloseSessionResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl CloseSessionResponse {
    /// Go `(*CloseSessionResponse).Validate` (types_gen.go:1134).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ContentBlockAudio` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ContentBlockAudio {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    pub data: String,
    pub mime_type: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ContentBlockImage` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ContentBlockImage {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    pub data: String,
    pub mime_type: String,
    pub r#type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ContentBlockResource` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ContentBlockResource {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    pub resource: EmbeddedResourceResource,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ContentBlockResourceLink` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ContentBlockResourceLink {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub r#type: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ContentBlockText` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ContentBlockText {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Annotations>,
    pub text: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `Cost` (acp-go-sdk v0.13.5 types_gen.go).
pub struct Cost {
    pub amount: f64,
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `CreateTerminalRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct CreateTerminalRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<EnvVariable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_byte_limit: Option<i64>,
    pub session_id: SessionId,
}

impl CreateTerminalRequest {
    /// Go `(*CreateTerminalRequest).Validate` (types_gen.go:1671).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.command) {
            return Err("command is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `CreateTerminalResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct CreateTerminalResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub terminal_id: String,
}

impl CreateTerminalResponse {
    /// Go `(*CreateTerminalResponse).Validate` (types_gen.go:1690).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.terminal_id) {
            return Err("terminalId is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ElicitationCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ElicitationCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<ElicitationFormCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<ElicitationUrlCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ElicitationFormCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ElicitationFormCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ElicitationUrlCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ElicitationUrlCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `EnvVariable` (acp-go-sdk v0.13.5 types_gen.go).
pub struct EnvVariable {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `FileSystemCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct FileSystemCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub read_text_file: bool,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub write_text_file: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `HttpHeader` (acp-go-sdk v0.13.5 types_gen.go).
pub struct HttpHeader {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `Implementation` (acp-go-sdk v0.13.5 types_gen.go).
pub struct Implementation {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `InitializeRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct InitializeRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default)]
    pub client_capabilities: ClientCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_info: Option<Implementation>,
    pub protocol_version: ProtocolVersion,
}

impl InitializeRequest {
    /// Go `(*InitializeRequest).Validate` (types_gen.go:2313).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `InitializeResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct InitializeResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default)]
    pub agent_capabilities: AgentCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_info: Option<Implementation>,
    pub auth_methods: Vec<AuthMethod>,
    pub protocol_version: ProtocolVersion,
}

impl InitializeResponse {
    /// Go `(*InitializeResponse).Validate` (types_gen.go:2384).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `KillTerminalRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct KillTerminalRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
    pub terminal_id: String,
}

impl KillTerminalRequest {
    /// Go `(*KillTerminalRequest).Validate` (types_gen.go:2402).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.terminal_id) {
            return Err("terminalId is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `KillTerminalResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct KillTerminalResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl KillTerminalResponse {
    /// Go `(*KillTerminalResponse).Validate` (types_gen.go:2419).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ListSessionsRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ListSessionsRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

impl ListSessionsRequest {
    /// Go `(*ListSessionsRequest).Validate` (types_gen.go:2439).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ListSessionsResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ListSessionsResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub sessions: Vec<SessionInfo>,
}

impl ListSessionsResponse {
    /// Go `(*ListSessionsResponse).Validate` (types_gen.go:2458).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if self.sessions.is_empty() {
            return Err("sessions is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `LoadSessionRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct LoadSessionRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_directories: Vec<String>,
    pub cwd: String,
    /// Go's nil-vs-empty distinction: an absent `mcpServers` fails
    /// validation; `"mcpServers": []` passes. A bare `Vec` conflates them.
    #[serde(default)]
    pub mcp_servers: Option<Vec<McpServer>>,
    pub session_id: SessionId,
}

impl LoadSessionRequest {
    /// Go `(*LoadSessionRequest).Validate` (types_gen.go:2492).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.cwd) {
            return Err("cwd is required".into());
        }
        if self.mcp_servers.is_none() {
            return Err("mcpServers is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `LoadSessionResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct LoadSessionResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_options: Vec<SessionConfigOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes: Option<SessionModeState>,
}

impl LoadSessionResponse {
    /// Go `(*LoadSessionResponse).Validate` (types_gen.go:2518).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `LogoutCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct LogoutCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `LogoutRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct LogoutRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl LogoutRequest {
    /// Go `(*LogoutRequest).Validate` (types_gen.go:2546).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `LogoutResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct LogoutResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl LogoutResponse {
    /// Go `(*LogoutResponse).Validate` (types_gen.go:2560).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `McpCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct McpCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub acp: bool,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub http: bool,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub sse: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `McpServerAcpInline` (acp-go-sdk v0.13.5 types_gen.go).
pub struct McpServerAcpInline {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub id: McpServerAcpId,
    pub name: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `McpServerHttpInline` (acp-go-sdk v0.13.5 types_gen.go).
pub struct McpServerHttpInline {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub headers: Vec<HttpHeader>,
    pub name: String,
    pub r#type: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `McpServerSseInline` (acp-go-sdk v0.13.5 types_gen.go).
pub struct McpServerSseInline {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub headers: Vec<HttpHeader>,
    pub name: String,
    pub r#type: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `McpServerStdio` (acp-go-sdk v0.13.5 types_gen.go).
pub struct McpServerStdio {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub args: Vec<String>,
    pub command: String,
    pub env: Vec<EnvVariable>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<NesContextCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<NesEventCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesContextCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesContextCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<NesDiagnosticsCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_history: Option<NesEditHistoryCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_files: Option<NesOpenFilesCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_files: Option<NesRecentFilesCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_snippets: Option<NesRelatedSnippetsCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_actions: Option<NesUserActionsCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesDiagnosticsCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesDiagnosticsCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesDocumentDidChangeCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesDocumentDidChangeCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub sync_kind: TextDocumentSyncKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesDocumentDidCloseCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesDocumentDidCloseCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesDocumentDidFocusCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesDocumentDidFocusCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesDocumentDidOpenCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesDocumentDidOpenCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesDocumentDidSaveCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesDocumentDidSaveCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesDocumentEventCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesDocumentEventCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub did_change: Option<NesDocumentDidChangeCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub did_close: Option<NesDocumentDidCloseCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub did_focus: Option<NesDocumentDidFocusCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub did_open: Option<NesDocumentDidOpenCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub did_save: Option<NesDocumentDidSaveCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesEditHistoryCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesEditHistoryCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesEventCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesEventCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<NesDocumentEventCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesJumpCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesJumpCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesOpenFilesCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesOpenFilesCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesRecentFilesCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesRecentFilesCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesRelatedSnippetsCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesRelatedSnippetsCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesRenameCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesRenameCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesSearchAndReplaceCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesSearchAndReplaceCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NesUserActionsCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NesUserActionsCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NewSessionRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NewSessionRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_directories: Vec<String>,
    pub cwd: String,
    /// Go's nil-vs-empty distinction: an absent `mcpServers` fails
    /// validation; `"mcpServers": []` passes. A bare `Vec` conflates them.
    #[serde(default)]
    pub mcp_servers: Option<Vec<McpServer>>,
}

impl NewSessionRequest {
    /// Go `(*NewSessionRequest).Validate` (types_gen.go:3255).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.cwd) {
            return Err("cwd is required".into());
        }
        if self.mcp_servers.is_none() {
            return Err("mcpServers is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `NewSessionResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct NewSessionResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_options: Vec<SessionConfigOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes: Option<SessionModeState>,
    pub session_id: SessionId,
}

impl NewSessionResponse {
    /// Go `(*NewSessionResponse).Validate` (types_gen.go:3287).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PermissionOption` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PermissionOption {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub kind: PermissionOptionKind,
    pub name: String,
    pub option_id: PermissionOptionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PlanCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PlanCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PlanEntry` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PlanEntry {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content: String,
    pub priority: PlanEntryPriority,
    pub status: PlanEntryStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PlanUpdateContentFile` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PlanUpdateContentFile {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub id: PlanId,
    pub r#type: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PlanUpdateContentItems` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PlanUpdateContentItems {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub entries: Vec<PlanEntry>,
    pub id: PlanId,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PlanUpdateContentMarkdown` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PlanUpdateContentMarkdown {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content: String,
    pub id: PlanId,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PromptCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PromptCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub audio: bool,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub embedded_context: bool,
    #[serde(default, skip_serializing_if = "skip_if_false")]
    pub image: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PromptRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PromptRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Go's `nil`-vs-empty distinction: an absent `prompt` fails validation,
    /// `"prompt": []` passes it. `Option` preserves that (a bare `Vec` would
    /// conflate the two).
    #[serde(default)]
    pub prompt: Option<Vec<ContentBlock>>,
    pub session_id: SessionId,
}

impl PromptRequest {
    /// Go `(*PromptRequest).Validate` (types_gen.go:3867).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if self.prompt.is_none() {
            return Err("prompt is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `PromptResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct PromptResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub stop_reason: StopReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_message_id: Option<String>,
}

impl PromptResponse {
    /// Go `(*PromptResponse).Validate` (types_gen.go:3904).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ProvidersCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ProvidersCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ReadTextFileRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ReadTextFileRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    pub path: String,
    pub session_id: SessionId,
}

impl ReadTextFileRequest {
    /// Go `(*ReadTextFileRequest).Validate` (types_gen.go:3950).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.path) {
            return Err("path is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ReadTextFileResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ReadTextFileResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content: String,
}

impl ReadTextFileResponse {
    /// Go `(*ReadTextFileResponse).Validate` (types_gen.go:3968).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.content) {
            return Err("content is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ReleaseTerminalRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ReleaseTerminalRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
    pub terminal_id: String,
}

impl ReleaseTerminalRequest {
    /// Go `(*ReleaseTerminalRequest).Validate` (types_gen.go:3989).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.terminal_id) {
            return Err("terminalId is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ReleaseTerminalResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ReleaseTerminalResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl ReleaseTerminalResponse {
    /// Go `(*ReleaseTerminalResponse).Validate` (types_gen.go:4006).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `RequestPermissionOutcomeCancelled` (acp-go-sdk v0.13.5 types_gen.go).
pub struct RequestPermissionOutcomeCancelled {
    pub outcome: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `RequestPermissionOutcomeSelected` (acp-go-sdk v0.13.5 types_gen.go).
pub struct RequestPermissionOutcomeSelected {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub option_id: PermissionOptionId,
    pub outcome: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `RequestPermissionRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct RequestPermissionRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub options: Vec<PermissionOption>,
    pub session_id: SessionId,
    pub tool_call: ToolCallUpdate,
}

impl RequestPermissionRequest {
    /// Go `(*RequestPermissionRequest).Validate` (types_gen.go:4281).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if self.options.is_empty() {
            return Err("options is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `RequestPermissionResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct RequestPermissionResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub outcome: RequestPermissionOutcome,
}

impl RequestPermissionResponse {
    /// Go `(*RequestPermissionResponse).Validate` (types_gen.go:4300).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ResumeSessionRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ResumeSessionRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_directories: Vec<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServer>,
    pub session_id: SessionId,
}

impl ResumeSessionRequest {
    /// Go `(*ResumeSessionRequest).Validate` (types_gen.go:4349).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.cwd) {
            return Err("cwd is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ResumeSessionResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ResumeSessionResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_options: Vec<SessionConfigOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes: Option<SessionModeState>,
}

impl ResumeSessionResponse {
    /// Go `(*ResumeSessionResponse).Validate` (types_gen.go:4372).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionAdditionalDirectoriesCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionAdditionalDirectoriesCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionAvailableCommandsUpdate` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionAvailableCommandsUpdate {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub available_commands: Vec<AvailableCommand>,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_directories: Option<SessionAdditionalDirectoriesCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<SessionCloseCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<SessionDeleteCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<SessionForkCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<SessionListCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<SessionResumeCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionCloseCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionCloseCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionConfigOptionBoolean` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionConfigOptionBoolean {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<SessionConfigOptionCategory>,
    pub current_value: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub id: SessionConfigId,
    pub name: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionConfigOptionSelect` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionConfigOptionSelect {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<SessionConfigOptionCategory>,
    pub current_value: SessionConfigValueId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub id: SessionConfigId,
    pub name: String,
    pub options: SessionConfigSelectOptions,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionConfigOptionUpdate` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionConfigOptionUpdate {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub config_options: Vec<SessionConfigOption>,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionConfigSelectGroup` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionConfigSelectGroup {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub group: SessionConfigGroupId,
    pub name: String,
    pub options: Vec<SessionConfigSelectOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionConfigSelectOption` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionConfigSelectOption {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub name: String,
    pub value: SessionConfigValueId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionCurrentModeUpdate` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionCurrentModeUpdate {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub current_mode_id: SessionModeId,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionDeleteCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionDeleteCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionForkCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionForkCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionInfo` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionInfo {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_directories: Vec<String>,
    pub cwd: String,
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionListCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionListCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionMode` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionMode {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub id: SessionModeId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionModeState` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionModeState {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub available_modes: Vec<SessionMode>,
    pub current_mode_id: SessionModeId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
    pub update: SessionUpdate,
}

impl SessionNotification {
    /// Go `(*SessionNotification).Validate` (types_gen.go:4985).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionPlanUpdate` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionPlanUpdate {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub plan: PlanUpdateContent,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionResumeCapabilities` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionResumeCapabilities {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionSessionInfoUpdate` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionSessionInfoUpdate {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_update: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionToolCallUpdate` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionToolCallUpdate {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolCallContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locations: Vec<ToolCallLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<Value>,
    pub session_update: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolCallStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub tool_call_id: ToolCallId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionUpdateAgentMessageChunk` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionUpdateAgentMessageChunk {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content: ContentBlock,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionUpdateAgentThoughtChunk` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionUpdateAgentThoughtChunk {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content: ContentBlock,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionUpdatePlan` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionUpdatePlan {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub entries: Vec<PlanEntry>,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionUpdatePlanRemoved` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionUpdatePlanRemoved {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub id: PlanId,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionUpdateToolCall` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionUpdateToolCall {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolCallContent>,
    #[serde(default, skip_serializing_if = "go_str_empty")]
    pub kind: ToolKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locations: Vec<ToolCallLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<Value>,
    pub session_update: String,
    #[serde(default, skip_serializing_if = "go_str_empty")]
    pub status: ToolCallStatus,
    pub title: String,
    pub tool_call_id: ToolCallId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionUpdateUserMessageChunk` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionUpdateUserMessageChunk {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content: ContentBlock,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub session_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SessionUsageUpdate` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SessionUsageUpdate {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    pub session_update: String,
    pub size: i64,
    pub used: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SetSessionConfigOptionBoolean` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SetSessionConfigOptionBoolean {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub config_id: SessionConfigId,
    pub session_id: SessionId,
    pub r#type: String,
    pub value: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SetSessionConfigOptionResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SetSessionConfigOptionResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub config_options: Vec<SessionConfigOption>,
}

impl SetSessionConfigOptionResponse {
    /// Go `(*SetSessionConfigOptionResponse).Validate` (types_gen.go:6102).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if self.config_options.is_empty() {
            return Err("configOptions is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SetSessionConfigOptionValueId` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SetSessionConfigOptionValueId {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub config_id: SessionConfigId,
    pub session_id: SessionId,
    pub value: SessionConfigValueId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SetSessionModeRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SetSessionModeRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub mode_id: SessionModeId,
    pub session_id: SessionId,
}

impl SetSessionModeRequest {
    /// Go `(*SetSessionModeRequest).Validate` (types_gen.go:6123).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `SetSessionModeResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct SetSessionModeResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl SetSessionModeResponse {
    /// Go `(*SetSessionModeResponse).Validate` (types_gen.go:6137).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `TerminalExitStatus` (acp-go-sdk v0.13.5 types_gen.go).
pub struct TerminalExitStatus {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `TerminalOutputRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct TerminalOutputRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
    pub terminal_id: String,
}

impl TerminalOutputRequest {
    /// Go `(*TerminalOutputRequest).Validate` (types_gen.go:6197).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.terminal_id) {
            return Err("terminalId is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `TerminalOutputResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct TerminalOutputResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_status: Option<TerminalExitStatus>,
    pub output: String,
    pub truncated: bool,
}

impl TerminalOutputResponse {
    /// Go `(*TerminalOutputResponse).Validate` (types_gen.go:6220).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.output) {
            return Err("output is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `TextResourceContents` (acp-go-sdk v0.13.5 types_gen.go).
pub struct TextResourceContents {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub text: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ToolCallContentContent` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ToolCallContentContent {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content: ContentBlock,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ToolCallContentDiff` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ToolCallContentDiff {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub new_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    pub path: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ToolCallContentTerminal` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ToolCallContentTerminal {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub terminal_id: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ToolCallLocation` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ToolCallLocation {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `ToolCallUpdate` (acp-go-sdk v0.13.5 types_gen.go).
pub struct ToolCallUpdate {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ToolCallContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locations: Vec<ToolCallLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolCallStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub tool_call_id: ToolCallId,
}

impl ToolCallUpdate {
    /// Go `(*ToolCallUpdate).Validate` (types_gen.go:6599).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.tool_call_id) {
            return Err("toolCallId is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableAcceptNesNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableAcceptNesNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub id: String,
    pub session_id: SessionId,
}

impl UnstableAcceptNesNotification {
    /// Go `(*UnstableAcceptNesNotification).Validate` (types_gen.go:6641).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.id) {
            return Err("id is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableCloseNesRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableCloseNesRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
}

impl UnstableCloseNesRequest {
    /// Go `(*UnstableCloseNesRequest).Validate` (types_gen.go:6685).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableCloseNesResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableCloseNesResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl UnstableCloseNesResponse {
    /// Go `(*UnstableCloseNesResponse).Validate` (types_gen.go:6699).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableCompleteElicitationNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableCompleteElicitationNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub elicitation_id: UnstableElicitationId,
}

impl UnstableCompleteElicitationNotification {
    /// Go `(*UnstableCompleteElicitationNotification).Validate` (types_gen.go:6719).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableConnectMcpRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableConnectMcpRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub acp_id: UnstableMcpServerAcpId,
}

impl UnstableConnectMcpRequest {
    /// Go `(*UnstableConnectMcpRequest).Validate` (types_gen.go:6739).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableConnectMcpResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableConnectMcpResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub connection_id: UnstableMcpConnectionId,
}

impl UnstableConnectMcpResponse {
    /// Go `(*UnstableConnectMcpResponse).Validate` (types_gen.go:6759).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableCreateElicitationAccept` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableCreateElicitationAccept {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub action: String,
    #[serde(default, skip_serializing_if = "skip_if_none_or_empty_map")]
    pub content: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableCreateElicitationCancel` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableCreateElicitationCancel {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableCreateElicitationDecline` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableCreateElicitationDecline {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableCreateElicitationForm` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableCreateElicitationForm {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub message: String,
    pub mode: String,
    pub requested_schema: UnstableElicitationSchema,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableCreateElicitationUrl` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableCreateElicitationUrl {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub elicitation_id: UnstableElicitationId,
    pub message: String,
    pub mode: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDeleteSessionRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDeleteSessionRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
}

impl UnstableDeleteSessionRequest {
    /// Go `(*UnstableDeleteSessionRequest).Validate` (types_gen.go:7168).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDeleteSessionResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDeleteSessionResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl UnstableDeleteSessionResponse {
    /// Go `(*UnstableDeleteSessionResponse).Validate` (types_gen.go:7186).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDidChangeDocumentNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDidChangeDocumentNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content_changes: Vec<UnstableTextDocumentContentChangeEvent>,
    pub session_id: SessionId,
    pub uri: String,
    pub version: i64,
}

impl UnstableDidChangeDocumentNotification {
    /// Go `(*UnstableDidChangeDocumentNotification).Validate` (types_gen.go:7208).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if self.content_changes.is_empty() {
            return Err("contentChanges is required".into());
        }
        if go_str_empty(&self.uri) {
            return Err("uri is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDidCloseDocumentNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDidCloseDocumentNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
    pub uri: String,
}

impl UnstableDidCloseDocumentNotification {
    /// Go `(*UnstableDidCloseDocumentNotification).Validate` (types_gen.go:7232).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.uri) {
            return Err("uri is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDidFocusDocumentNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDidFocusDocumentNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub position: UnstablePosition,
    pub session_id: SessionId,
    pub uri: String,
    pub version: i64,
    pub visible_range: UnstableRange,
}

impl UnstableDidFocusDocumentNotification {
    /// Go `(*UnstableDidFocusDocumentNotification).Validate` (types_gen.go:7259).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.uri) {
            return Err("uri is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDidOpenDocumentNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDidOpenDocumentNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub language_id: String,
    pub session_id: SessionId,
    pub text: String,
    pub uri: String,
    pub version: i64,
}

impl UnstableDidOpenDocumentNotification {
    /// Go `(*UnstableDidOpenDocumentNotification).Validate` (types_gen.go:7286).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.language_id) {
            return Err("languageId is required".into());
        }
        if go_str_empty(&self.text) {
            return Err("text is required".into());
        }
        if go_str_empty(&self.uri) {
            return Err("uri is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDidSaveDocumentNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDidSaveDocumentNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
    pub uri: String,
}

impl UnstableDidSaveDocumentNotification {
    /// Go `(*UnstableDidSaveDocumentNotification).Validate` (types_gen.go:7313).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.uri) {
            return Err("uri is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDisableProviderRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDisableProviderRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub id: String,
}

impl UnstableDisableProviderRequest {
    /// Go `(*UnstableDisableProviderRequest).Validate` (types_gen.go:7336).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.id) {
            return Err("id is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDisableProviderResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDisableProviderResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl UnstableDisableProviderResponse {
    /// Go `(*UnstableDisableProviderResponse).Validate` (types_gen.go:7357).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDisconnectMcpRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDisconnectMcpRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub connection_id: UnstableMcpConnectionId,
}

impl UnstableDisconnectMcpRequest {
    /// Go `(*UnstableDisconnectMcpRequest).Validate` (types_gen.go:7377).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableDisconnectMcpResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableDisconnectMcpResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl UnstableDisconnectMcpResponse {
    /// Go `(*UnstableDisconnectMcpResponse).Validate` (types_gen.go:7395).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableElicitationSchema` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableElicitationSchema {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub properties: HashMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "go_str_empty")]
    pub r#type: UnstableElicitationSchemaType,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableForkSessionRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableForkSessionRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_directories: Vec<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<UnstableMcpServer>,
    pub session_id: SessionId,
}

impl UnstableForkSessionRequest {
    /// Go `(*UnstableForkSessionRequest).Validate` (types_gen.go:7726).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.cwd) {
            return Err("cwd is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableForkSessionResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableForkSessionResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_options: Vec<UnstableSessionConfigOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes: Option<SessionModeState>,
    pub session_id: SessionId,
}

impl UnstableForkSessionResponse {
    /// Go `(*UnstableForkSessionResponse).Validate` (types_gen.go:7755).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableListProvidersRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableListProvidersRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl UnstableListProvidersRequest {
    /// Go `(*UnstableListProvidersRequest).Validate` (types_gen.go:7773).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableListProvidersResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableListProvidersResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub providers: Vec<UnstableProviderInfo>,
}

impl UnstableListProvidersResponse {
    /// Go `(*UnstableListProvidersResponse).Validate` (types_gen.go:7793).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if self.providers.is_empty() {
            return Err("providers is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableMcpServerAcpInline` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableMcpServerAcpInline {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub id: UnstableMcpServerAcpId,
    pub name: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableMcpServerHttp` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableMcpServerHttp {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub headers: Vec<HttpHeader>,
    pub name: String,
    pub r#type: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableMcpServerSse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableMcpServerSse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub headers: Vec<HttpHeader>,
    pub name: String,
    pub r#type: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesDiagnostic` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesDiagnostic {
    pub message: String,
    pub range: UnstableRange,
    pub severity: UnstableNesDiagnosticSeverity,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesEditHistoryEntry` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesEditHistoryEntry {
    pub diff: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesExcerpt` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesExcerpt {
    pub end_line: i64,
    pub start_line: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesOpenFile` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesOpenFile {
    pub language_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_focused_ms: Option<i64>,
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_range: Option<UnstableRange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesRecentFile` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesRecentFile {
    pub language_id: String,
    pub text: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesRelatedSnippet` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesRelatedSnippet {
    pub excerpts: Vec<UnstableNesExcerpt>,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesRepository` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesRepository {
    pub name: String,
    pub owner: String,
    pub remote_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesSuggestContext` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesSuggestContext {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<UnstableNesDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edit_history: Vec<UnstableNesEditHistoryEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_files: Vec<UnstableNesOpenFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_files: Vec<UnstableNesRecentFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_snippets: Vec<UnstableNesRelatedSnippet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_actions: Vec<UnstableNesUserAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesSuggestionEdit` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesSuggestionEdit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_position: Option<UnstablePosition>,
    pub edits: Vec<UnstableNesTextEdit>,
    pub id: String,
    pub kind: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesSuggestionJump` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesSuggestionJump {
    pub id: String,
    pub kind: String,
    pub position: UnstablePosition,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesSuggestionRename` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesSuggestionRename {
    pub id: String,
    pub kind: String,
    pub new_name: String,
    pub position: UnstablePosition,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesSuggestionSearchAndReplace` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesSuggestionSearchAndReplace {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_regex: Option<bool>,
    pub kind: String,
    pub replace: String,
    pub search: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesTextEdit` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesTextEdit {
    pub new_text: String,
    pub range: UnstableRange,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableNesUserAction` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableNesUserAction {
    pub action: String,
    pub position: UnstablePosition,
    pub timestamp_ms: i64,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstablePosition` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstablePosition {
    pub character: i64,
    pub line: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableProviderCurrentConfig` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableProviderCurrentConfig {
    pub api_type: UnstableLlmProtocol,
    pub base_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableProviderInfo` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableProviderInfo {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<UnstableProviderCurrentConfig>,
    pub id: String,
    pub required: bool,
    pub supported: Vec<UnstableLlmProtocol>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableRange` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableRange {
    pub end: UnstablePosition,
    pub start: UnstablePosition,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableRejectNesNotification` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableRejectNesNotification {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<UnstableNesRejectReason>,
    pub session_id: SessionId,
}

impl UnstableRejectNesNotification {
    /// Go `(*UnstableRejectNesNotification).Validate` (types_gen.go:8806).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.id) {
            return Err("id is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableSessionConfigOptionBoolean` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableSessionConfigOptionBoolean {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<SessionConfigOptionCategory>,
    pub current_value: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub id: SessionConfigId,
    pub name: String,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableSessionConfigOptionSelect` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableSessionConfigOptionSelect {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<SessionConfigOptionCategory>,
    pub current_value: SessionConfigValueId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub id: SessionConfigId,
    pub name: String,
    pub options: SessionConfigSelectOptions,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableSetProviderRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableSetProviderRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub api_type: UnstableLlmProtocol,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "skip_if_none_or_empty_map")]
    pub headers: Option<HashMap<String, Value>>,
    pub id: String,
}

impl UnstableSetProviderRequest {
    /// Go `(*UnstableSetProviderRequest).Validate` (types_gen.go:9036).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.base_url) {
            return Err("baseUrl is required".into());
        }
        if go_str_empty(&self.id) {
            return Err("id is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableSetProviderResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableSetProviderResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl UnstableSetProviderResponse {
    /// Go `(*UnstableSetProviderResponse).Validate` (types_gen.go:9060).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableStartNesRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableStartNesRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<UnstableNesRepository>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_folders: Vec<UnstableWorkspaceFolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_uri: Option<String>,
}

impl UnstableStartNesRequest {
    /// Go `(*UnstableStartNesRequest).Validate` (types_gen.go:9080).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableStartNesResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableStartNesResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
}

impl UnstableStartNesResponse {
    /// Go `(*UnstableStartNesResponse).Validate` (types_gen.go:9096).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableSuggestNesRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableSuggestNesRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<UnstableNesSuggestContext>,
    pub position: UnstablePosition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<UnstableRange>,
    pub session_id: SessionId,
    pub trigger_kind: UnstableNesTriggerKind,
    pub uri: String,
    pub version: i64,
}

impl UnstableSuggestNesRequest {
    /// Go `(*UnstableSuggestNesRequest).Validate` (types_gen.go:9124).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.uri) {
            return Err("uri is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableSuggestNesResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableSuggestNesResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub suggestions: Vec<UnstableNesSuggestion>,
}

impl UnstableSuggestNesResponse {
    /// Go `(*UnstableSuggestNesResponse).Validate` (types_gen.go:9143).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if self.suggestions.is_empty() {
            return Err("suggestions is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableTextDocumentContentChangeEvent` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableTextDocumentContentChangeEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<UnstableRange>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstableWorkspaceFolder` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstableWorkspaceFolder {
    pub name: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `UnstructuredCommandInput` (acp-go-sdk v0.13.5 types_gen.go).
pub struct UnstructuredCommandInput {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `Usage` (acp-go-sdk v0.13.5 types_gen.go).
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_read_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_write_tokens: Option<i64>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_tokens: Option<i64>,
    pub total_tokens: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `WaitForTerminalExitRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct WaitForTerminalExitRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub session_id: SessionId,
    pub terminal_id: String,
}

impl WaitForTerminalExitRequest {
    /// Go `(*WaitForTerminalExitRequest).Validate` (types_gen.go:9235).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.terminal_id) {
            return Err("terminalId is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `WaitForTerminalExitResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct WaitForTerminalExitResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
}

impl WaitForTerminalExitResponse {
    /// Go `(*WaitForTerminalExitResponse).Validate` (types_gen.go:9256).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `WriteTextFileRequest` (acp-go-sdk v0.13.5 types_gen.go).
pub struct WriteTextFileRequest {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
    pub content: String,
    pub path: String,
    pub session_id: SessionId,
}

impl WriteTextFileRequest {
    /// Go `(*WriteTextFileRequest).Validate` (types_gen.go:9278).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        if go_str_empty(&self.content) {
            return Err("content is required".into());
        }
        if go_str_empty(&self.path) {
            return Err("path is required".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
/// Go `WriteTextFileResponse` (acp-go-sdk v0.13.5 types_gen.go).
pub struct WriteTextFileResponse {
    #[serde(
        rename = "_meta",
        default,
        skip_serializing_if = "skip_if_none_or_empty_map"
    )]
    pub meta: Option<HashMap<String, Value>>,
}

impl WriteTextFileResponse {
    /// Go `(*WriteTextFileResponse).Validate` (types_gen.go:9298).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Go `AuthMethod` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum AuthMethod {
    EnvVar(AuthMethodEnvVarInline),
    Terminal(AuthMethodTerminalInline),
    Agent(AuthMethodAgent),
}

impl Default for AuthMethod {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::EnvVar(Default::default())
    }
}

impl serde::Serialize for AuthMethod {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::EnvVar(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("env_var".into()));
                }
                val.serialize(s)
            }
            Self::Terminal(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("terminal".into()));
                }
                val.serialize(s)
            }
            Self::Agent(v) => v.serialize(s),
        }
    }
}

impl<'de> serde::Deserialize<'de> for AuthMethod {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl AuthMethod {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "env_var" {
                    let parsed: AuthMethodEnvVarInline = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::EnvVar(parsed));
                }
                if disc == "terminal" {
                    let parsed: AuthMethodTerminalInline = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Terminal(parsed));
                }
            }
        }
        if m.contains_key("type")
            && m.contains_key("id")
            && m.contains_key("name")
            && m.contains_key("vars")
        {
            let parsed: AuthMethodEnvVarInline = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::EnvVar(parsed));
        }
        if m.contains_key("type") && m.contains_key("id") && m.contains_key("name") {
            let parsed: AuthMethodTerminalInline = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Terminal(parsed));
        }
        if m.contains_key("id") && m.contains_key("name") {
            let parsed: AuthMethodAgent = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Agent(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<AuthMethodEnvVarInline>(v.clone()) {
            return Ok(Self::EnvVar(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<AuthMethodTerminalInline>(v.clone()) {
            return Ok(Self::Terminal(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<AuthMethodAgent>(v.clone()) {
            return Ok(Self::Agent(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `AvailableCommandInput` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: matched by required-field presence, mirroring the
/// generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum AvailableCommandInput {
    Unstructured(UnstructuredCommandInput),
}

impl Default for AvailableCommandInput {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Unstructured(Default::default())
    }
}

impl serde::Serialize for AvailableCommandInput {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Unstructured(v) => v.serialize(s),
        }
    }
}

impl<'de> serde::Deserialize<'de> for AvailableCommandInput {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl AvailableCommandInput {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if m.contains_key("hint") {
            let parsed: UnstructuredCommandInput = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Unstructured(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstructuredCommandInput>(v.clone()) {
            return Ok(Self::Unstructured(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `ContentBlock` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ContentBlock {
    Text(ContentBlockText),
    Image(ContentBlockImage),
    Audio(ContentBlockAudio),
    ResourceLink(ContentBlockResourceLink),
    Resource(ContentBlockResource),
}

impl Default for ContentBlock {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Text(Default::default())
    }
}

impl ContentBlock {
    /// Go `(*ContentBlock).Validate` (types_gen.go:1585).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for ContentBlock {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("text".into()));
                }
                val.serialize(s)
            }
            Self::Image(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("image".into()));
                }
                val.serialize(s)
            }
            Self::Audio(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("audio".into()));
                }
                val.serialize(s)
            }
            Self::ResourceLink(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("resource_link".into()));
                }
                val.serialize(s)
            }
            Self::Resource(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("resource".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for ContentBlock {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl ContentBlock {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "text" {
                    let parsed: ContentBlockText = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Text(parsed));
                }
                if disc == "image" {
                    let parsed: ContentBlockImage = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Image(parsed));
                }
                if disc == "audio" {
                    let parsed: ContentBlockAudio = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Audio(parsed));
                }
                if disc == "resource_link" {
                    let parsed: ContentBlockResourceLink = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::ResourceLink(parsed));
                }
                if disc == "resource" {
                    let parsed: ContentBlockResource = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Resource(parsed));
                }
            }
        }
        if m.contains_key("type") && m.contains_key("text") {
            let parsed: ContentBlockText = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Text(parsed));
        }
        if m.contains_key("type") && m.contains_key("data") && m.contains_key("mimeType") {
            let parsed: ContentBlockImage = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Image(parsed));
        }
        if m.contains_key("type") && m.contains_key("data") && m.contains_key("mimeType") {
            let parsed: ContentBlockAudio = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Audio(parsed));
        }
        if m.contains_key("type") && m.contains_key("name") && m.contains_key("uri") {
            let parsed: ContentBlockResourceLink = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::ResourceLink(parsed));
        }
        if m.contains_key("type") && m.contains_key("resource") {
            let parsed: ContentBlockResource = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Resource(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<ContentBlockText>(v.clone()) {
            return Ok(Self::Text(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<ContentBlockImage>(v.clone()) {
            return Ok(Self::Image(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<ContentBlockAudio>(v.clone()) {
            return Ok(Self::Audio(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<ContentBlockResourceLink>(v.clone()) {
            return Ok(Self::ResourceLink(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<ContentBlockResource>(v.clone()) {
            return Ok(Self::Resource(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `EmbeddedResourceResource` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: matched by required-field presence, mirroring the
/// generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum EmbeddedResourceResource {
    TextResourceContents(TextResourceContents),
    BlobResourceContents(BlobResourceContents),
}

impl Default for EmbeddedResourceResource {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::TextResourceContents(Default::default())
    }
}

impl serde::Serialize for EmbeddedResourceResource {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::TextResourceContents(v) => v.serialize(s),
            Self::BlobResourceContents(v) => v.serialize(s),
        }
    }
}

impl<'de> serde::Deserialize<'de> for EmbeddedResourceResource {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl EmbeddedResourceResource {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if m.contains_key("text") && m.contains_key("uri") {
            let parsed: TextResourceContents = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::TextResourceContents(parsed));
        }
        if m.contains_key("blob") && m.contains_key("uri") {
            let parsed: BlobResourceContents = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::BlobResourceContents(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<TextResourceContents>(v.clone()) {
            return Ok(Self::TextResourceContents(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<BlobResourceContents>(v.clone()) {
            return Ok(Self::BlobResourceContents(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `McpServer` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum McpServer {
    Http(McpServerHttpInline),
    Sse(McpServerSseInline),
    Acp(McpServerAcpInline),
    Stdio(McpServerStdio),
}

impl Default for McpServer {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Http(Default::default())
    }
}

impl serde::Serialize for McpServer {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Http(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("http".into()));
                }
                val.serialize(s)
            }
            Self::Sse(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("sse".into()));
                }
                val.serialize(s)
            }
            Self::Acp(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("acp".into()));
                }
                val.serialize(s)
            }
            Self::Stdio(v) => v.serialize(s),
        }
    }
}

impl<'de> serde::Deserialize<'de> for McpServer {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl McpServer {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "http" {
                    let parsed: McpServerHttpInline = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Http(parsed));
                }
                if disc == "sse" {
                    let parsed: McpServerSseInline = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Sse(parsed));
                }
                if disc == "acp" {
                    let parsed: McpServerAcpInline = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Acp(parsed));
                }
            }
        }
        if m.contains_key("type")
            && m.contains_key("name")
            && m.contains_key("url")
            && m.contains_key("headers")
        {
            let parsed: McpServerHttpInline = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Http(parsed));
        }
        if m.contains_key("type")
            && m.contains_key("name")
            && m.contains_key("url")
            && m.contains_key("headers")
        {
            let parsed: McpServerSseInline = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Sse(parsed));
        }
        if m.contains_key("type") && m.contains_key("name") && m.contains_key("id") {
            let parsed: McpServerAcpInline = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Acp(parsed));
        }
        if m.contains_key("name")
            && m.contains_key("command")
            && m.contains_key("args")
            && m.contains_key("env")
        {
            let parsed: McpServerStdio = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Stdio(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<McpServerHttpInline>(v.clone()) {
            return Ok(Self::Http(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<McpServerSseInline>(v.clone()) {
            return Ok(Self::Sse(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<McpServerAcpInline>(v.clone()) {
            return Ok(Self::Acp(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<McpServerStdio>(v.clone()) {
            return Ok(Self::Stdio(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `PlanUpdateContent` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum PlanUpdateContent {
    Items(PlanUpdateContentItems),
    File(PlanUpdateContentFile),
    Markdown(PlanUpdateContentMarkdown),
}

impl Default for PlanUpdateContent {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Items(Default::default())
    }
}

impl PlanUpdateContent {
    /// Go `(*PlanUpdateContent).Validate` (types_gen.go:3724).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for PlanUpdateContent {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Items(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("items".into()));
                }
                val.serialize(s)
            }
            Self::File(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("file".into()));
                }
                val.serialize(s)
            }
            Self::Markdown(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("markdown".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for PlanUpdateContent {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl PlanUpdateContent {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "items" {
                    let parsed: PlanUpdateContentItems = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Items(parsed));
                }
                if disc == "file" {
                    let parsed: PlanUpdateContentFile = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::File(parsed));
                }
                if disc == "markdown" {
                    let parsed: PlanUpdateContentMarkdown = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Markdown(parsed));
                }
            }
        }
        if m.contains_key("type") && m.contains_key("id") && m.contains_key("entries") {
            let parsed: PlanUpdateContentItems = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Items(parsed));
        }
        if m.contains_key("type") && m.contains_key("id") && m.contains_key("uri") {
            let parsed: PlanUpdateContentFile = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::File(parsed));
        }
        if m.contains_key("type") && m.contains_key("id") && m.contains_key("content") {
            let parsed: PlanUpdateContentMarkdown = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Markdown(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<PlanUpdateContentItems>(v.clone()) {
            return Ok(Self::Items(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<PlanUpdateContentFile>(v.clone()) {
            return Ok(Self::File(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<PlanUpdateContentMarkdown>(v.clone()) {
            return Ok(Self::Markdown(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `RequestPermissionOutcome` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `outcome`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum RequestPermissionOutcome {
    Cancelled(RequestPermissionOutcomeCancelled),
    Selected(RequestPermissionOutcomeSelected),
}

impl Default for RequestPermissionOutcome {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Cancelled(Default::default())
    }
}

impl RequestPermissionOutcome {
    /// Go `(*RequestPermissionOutcome).Validate` (types_gen.go:4247).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for RequestPermissionOutcome {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Cancelled(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("outcome".into(), Value::String("cancelled".into()));
                }
                val.serialize(s)
            }
            Self::Selected(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("outcome".into(), Value::String("selected".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for RequestPermissionOutcome {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl RequestPermissionOutcome {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("outcome") {
            if let Some(disc) = dv.as_str() {
                if disc == "cancelled" {
                    let parsed: RequestPermissionOutcomeCancelled =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Cancelled(parsed));
                }
                if disc == "selected" {
                    let parsed: RequestPermissionOutcomeSelected =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Selected(parsed));
                }
            }
        }
        if m.contains_key("outcome") {
            let parsed: RequestPermissionOutcomeCancelled = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Cancelled(parsed));
        }
        if m.contains_key("outcome") && m.contains_key("optionId") {
            let parsed: RequestPermissionOutcomeSelected = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Selected(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<RequestPermissionOutcomeCancelled>(v.clone()) {
            return Ok(Self::Cancelled(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<RequestPermissionOutcomeSelected>(v.clone()) {
            return Ok(Self::Selected(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `SessionConfigOption` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum SessionConfigOption {
    Select(SessionConfigOptionSelect),
    Boolean(SessionConfigOptionBoolean),
}

impl Default for SessionConfigOption {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Select(Default::default())
    }
}

impl SessionConfigOption {
    /// Go `(*SessionConfigOption).Validate` (types_gen.go:4658).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for SessionConfigOption {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Select(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("select".into()));
                }
                val.serialize(s)
            }
            Self::Boolean(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("boolean".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for SessionConfigOption {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl SessionConfigOption {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "select" {
                    let parsed: SessionConfigOptionSelect = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Select(parsed));
                }
                if disc == "boolean" {
                    let parsed: SessionConfigOptionBoolean = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Boolean(parsed));
                }
            }
        }
        if m.contains_key("type") && m.contains_key("currentValue") && m.contains_key("options") {
            let parsed: SessionConfigOptionSelect = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Select(parsed));
        }
        if m.contains_key("type") && m.contains_key("currentValue") {
            let parsed: SessionConfigOptionBoolean = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Boolean(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionConfigOptionSelect>(v.clone()) {
            return Ok(Self::Select(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionConfigOptionBoolean>(v.clone()) {
            return Ok(Self::Boolean(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `SessionConfigSelectOptions` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: matched by required-field presence, mirroring the
/// generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum SessionConfigSelectOptions {
    Ungrouped(SessionConfigSelectOptionsUngrouped),
    Grouped(SessionConfigSelectOptionsGrouped),
}

impl Default for SessionConfigSelectOptions {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Ungrouped(Default::default())
    }
}

impl serde::Serialize for SessionConfigSelectOptions {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Ungrouped(v) => v.serialize(s),
            Self::Grouped(v) => v.serialize(s),
        }
    }
}

impl<'de> serde::Deserialize<'de> for SessionConfigSelectOptions {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl SessionConfigSelectOptions {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        if let Value::Array(arr) = &v {
            if arr
                .iter()
                .all(|e| e.get("name").is_some() && e.get("value").is_some())
            {
                let parsed: SessionConfigSelectOptionsUngrouped = serde_json::from_value(v.clone())
                    .map_err(|_| "invalid variant payload".to_string())?;
                return Ok(Self::Ungrouped(parsed));
            }
        }
        if let Value::Array(arr) = &v {
            if arr.iter().all(|e| {
                e.get("group").is_some() && e.get("name").is_some() && e.get("options").is_some()
            }) {
                let parsed: SessionConfigSelectOptionsGrouped =
                    serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                return Ok(Self::Grouped(parsed));
            }
        }
        if let Ok(parsed) = serde_json::from_value::<SessionConfigSelectOptionsUngrouped>(v.clone())
        {
            return Ok(Self::Ungrouped(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionConfigSelectOptionsGrouped>(v.clone()) {
            return Ok(Self::Grouped(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `SessionUpdate` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `sessionUpdate`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum SessionUpdate {
    UserMessageChunk(SessionUpdateUserMessageChunk),
    AgentMessageChunk(SessionUpdateAgentMessageChunk),
    AgentThoughtChunk(SessionUpdateAgentThoughtChunk),
    ToolCall(SessionUpdateToolCall),
    ToolCallUpdate(SessionToolCallUpdate),
    Plan(SessionUpdatePlan),
    PlanUpdate(SessionPlanUpdate),
    PlanRemoved(SessionUpdatePlanRemoved),
    AvailableCommandsUpdate(SessionAvailableCommandsUpdate),
    CurrentModeUpdate(SessionCurrentModeUpdate),
    ConfigOptionUpdate(SessionConfigOptionUpdate),
    SessionInfoUpdate(SessionSessionInfoUpdate),
    UsageUpdate(SessionUsageUpdate),
}

impl Default for SessionUpdate {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::UserMessageChunk(Default::default())
    }
}

impl SessionUpdate {
    /// Go `(*SessionUpdate).Validate` (types_gen.go:5890).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for SessionUpdate {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::UserMessageChunk(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "sessionUpdate".into(),
                        Value::String("user_message_chunk".into()),
                    );
                }
                val.serialize(s)
            }
            Self::AgentMessageChunk(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "sessionUpdate".into(),
                        Value::String("agent_message_chunk".into()),
                    );
                }
                val.serialize(s)
            }
            Self::AgentThoughtChunk(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "sessionUpdate".into(),
                        Value::String("agent_thought_chunk".into()),
                    );
                }
                val.serialize(s)
            }
            Self::ToolCall(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("sessionUpdate".into(), Value::String("tool_call".into()));
                }
                val.serialize(s)
            }
            Self::ToolCallUpdate(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "sessionUpdate".into(),
                        Value::String("tool_call_update".into()),
                    );
                }
                val.serialize(s)
            }
            Self::Plan(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("sessionUpdate".into(), Value::String("plan".into()));
                }
                val.serialize(s)
            }
            Self::PlanUpdate(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("sessionUpdate".into(), Value::String("plan_update".into()));
                }
                val.serialize(s)
            }
            Self::PlanRemoved(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("sessionUpdate".into(), Value::String("plan_removed".into()));
                }
                val.serialize(s)
            }
            Self::AvailableCommandsUpdate(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "sessionUpdate".into(),
                        Value::String("available_commands_update".into()),
                    );
                }
                val.serialize(s)
            }
            Self::CurrentModeUpdate(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "sessionUpdate".into(),
                        Value::String("current_mode_update".into()),
                    );
                }
                val.serialize(s)
            }
            Self::ConfigOptionUpdate(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "sessionUpdate".into(),
                        Value::String("config_option_update".into()),
                    );
                }
                val.serialize(s)
            }
            Self::SessionInfoUpdate(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "sessionUpdate".into(),
                        Value::String("session_info_update".into()),
                    );
                }
                val.serialize(s)
            }
            Self::UsageUpdate(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("sessionUpdate".into(), Value::String("usage_update".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for SessionUpdate {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl SessionUpdate {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("sessionUpdate") {
            if let Some(disc) = dv.as_str() {
                if disc == "user_message_chunk" {
                    let parsed: SessionUpdateUserMessageChunk =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::UserMessageChunk(parsed));
                }
                if disc == "agent_message_chunk" {
                    let parsed: SessionUpdateAgentMessageChunk = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::AgentMessageChunk(parsed));
                }
                if disc == "agent_thought_chunk" {
                    let parsed: SessionUpdateAgentThoughtChunk = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::AgentThoughtChunk(parsed));
                }
                if disc == "tool_call" {
                    let parsed: SessionUpdateToolCall = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::ToolCall(parsed));
                }
                if disc == "tool_call_update" {
                    let parsed: SessionToolCallUpdate = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::ToolCallUpdate(parsed));
                }
                if disc == "plan" {
                    let parsed: SessionUpdatePlan = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Plan(parsed));
                }
                if disc == "plan_update" {
                    let parsed: SessionPlanUpdate = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::PlanUpdate(parsed));
                }
                if disc == "plan_removed" {
                    let parsed: SessionUpdatePlanRemoved = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::PlanRemoved(parsed));
                }
                if disc == "available_commands_update" {
                    let parsed: SessionAvailableCommandsUpdate = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::AvailableCommandsUpdate(parsed));
                }
                if disc == "current_mode_update" {
                    let parsed: SessionCurrentModeUpdate = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::CurrentModeUpdate(parsed));
                }
                if disc == "config_option_update" {
                    let parsed: SessionConfigOptionUpdate = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::ConfigOptionUpdate(parsed));
                }
                if disc == "session_info_update" {
                    let parsed: SessionSessionInfoUpdate = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::SessionInfoUpdate(parsed));
                }
                if disc == "usage_update" {
                    let parsed: SessionUsageUpdate = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::UsageUpdate(parsed));
                }
            }
        }
        if m.contains_key("sessionUpdate") && m.contains_key("content") {
            let parsed: SessionUpdateUserMessageChunk = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::UserMessageChunk(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("content") {
            let parsed: SessionUpdateAgentMessageChunk = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::AgentMessageChunk(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("content") {
            let parsed: SessionUpdateAgentThoughtChunk = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::AgentThoughtChunk(parsed));
        }
        if m.contains_key("sessionUpdate")
            && m.contains_key("toolCallId")
            && m.contains_key("title")
        {
            let parsed: SessionUpdateToolCall = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::ToolCall(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("toolCallId") {
            let parsed: SessionToolCallUpdate = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::ToolCallUpdate(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("entries") {
            let parsed: SessionUpdatePlan = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Plan(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("plan") {
            let parsed: SessionPlanUpdate = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::PlanUpdate(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("id") {
            let parsed: SessionUpdatePlanRemoved = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::PlanRemoved(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("availableCommands") {
            let parsed: SessionAvailableCommandsUpdate = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::AvailableCommandsUpdate(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("currentModeId") {
            let parsed: SessionCurrentModeUpdate = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::CurrentModeUpdate(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("configOptions") {
            let parsed: SessionConfigOptionUpdate = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::ConfigOptionUpdate(parsed));
        }
        if m.contains_key("sessionUpdate") {
            let parsed: SessionSessionInfoUpdate = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::SessionInfoUpdate(parsed));
        }
        if m.contains_key("sessionUpdate") && m.contains_key("used") && m.contains_key("size") {
            let parsed: SessionUsageUpdate = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::UsageUpdate(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionUpdateUserMessageChunk>(v.clone()) {
            return Ok(Self::UserMessageChunk(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionUpdateAgentMessageChunk>(v.clone()) {
            return Ok(Self::AgentMessageChunk(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionUpdateAgentThoughtChunk>(v.clone()) {
            return Ok(Self::AgentThoughtChunk(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionUpdateToolCall>(v.clone()) {
            return Ok(Self::ToolCall(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionToolCallUpdate>(v.clone()) {
            return Ok(Self::ToolCallUpdate(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionUpdatePlan>(v.clone()) {
            return Ok(Self::Plan(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionPlanUpdate>(v.clone()) {
            return Ok(Self::PlanUpdate(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionUpdatePlanRemoved>(v.clone()) {
            return Ok(Self::PlanRemoved(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionAvailableCommandsUpdate>(v.clone()) {
            return Ok(Self::AvailableCommandsUpdate(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionCurrentModeUpdate>(v.clone()) {
            return Ok(Self::CurrentModeUpdate(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionConfigOptionUpdate>(v.clone()) {
            return Ok(Self::ConfigOptionUpdate(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionSessionInfoUpdate>(v.clone()) {
            return Ok(Self::SessionInfoUpdate(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SessionUsageUpdate>(v.clone()) {
            return Ok(Self::UsageUpdate(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `SetSessionConfigOptionRequest` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum SetSessionConfigOptionRequest {
    Boolean(SetSessionConfigOptionBoolean),
    ValueId(SetSessionConfigOptionValueId),
}

impl Default for SetSessionConfigOptionRequest {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Boolean(Default::default())
    }
}

impl SetSessionConfigOptionRequest {
    /// Go `(*SetSessionConfigOptionRequest).Validate` (types_gen.go:6086).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

impl serde::Serialize for SetSessionConfigOptionRequest {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Boolean(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("boolean".into()));
                }
                val.serialize(s)
            }
            Self::ValueId(v) => v.serialize(s),
        }
    }
}

impl<'de> serde::Deserialize<'de> for SetSessionConfigOptionRequest {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl SetSessionConfigOptionRequest {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "boolean" {
                    let parsed: SetSessionConfigOptionBoolean =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Boolean(parsed));
                }
            }
        }
        if m.contains_key("type") && m.contains_key("value") {
            let parsed: SetSessionConfigOptionBoolean = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Boolean(parsed));
        }
        if m.contains_key("value") {
            let parsed: SetSessionConfigOptionValueId = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::ValueId(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SetSessionConfigOptionBoolean>(v.clone()) {
            return Ok(Self::Boolean(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<SetSessionConfigOptionValueId>(v.clone()) {
            return Ok(Self::ValueId(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `ToolCallContent` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ToolCallContent {
    Content(ToolCallContentContent),
    Diff(ToolCallContentDiff),
    Terminal(ToolCallContentTerminal),
}

impl Default for ToolCallContent {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Content(Default::default())
    }
}

impl ToolCallContent {
    /// Go `(*ToolCallContent).Validate` (types_gen.go:6515).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for ToolCallContent {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Content(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("content".into()));
                }
                val.serialize(s)
            }
            Self::Diff(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("diff".into()));
                }
                val.serialize(s)
            }
            Self::Terminal(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("terminal".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for ToolCallContent {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl ToolCallContent {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "content" {
                    let parsed: ToolCallContentContent = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Content(parsed));
                }
                if disc == "diff" {
                    let parsed: ToolCallContentDiff = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Diff(parsed));
                }
                if disc == "terminal" {
                    let parsed: ToolCallContentTerminal = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Terminal(parsed));
                }
            }
        }
        if m.contains_key("type") && m.contains_key("content") {
            let parsed: ToolCallContentContent = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Content(parsed));
        }
        if m.contains_key("type") && m.contains_key("path") && m.contains_key("newText") {
            let parsed: ToolCallContentDiff = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Diff(parsed));
        }
        if m.contains_key("type") && m.contains_key("terminalId") {
            let parsed: ToolCallContentTerminal = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Terminal(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<ToolCallContentContent>(v.clone()) {
            return Ok(Self::Content(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<ToolCallContentDiff>(v.clone()) {
            return Ok(Self::Diff(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<ToolCallContentTerminal>(v.clone()) {
            return Ok(Self::Terminal(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `UnstableCreateElicitationRequest` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `mode`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum UnstableCreateElicitationRequest {
    Form(UnstableCreateElicitationForm),
    Url(UnstableCreateElicitationUrl),
}

impl Default for UnstableCreateElicitationRequest {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Form(Default::default())
    }
}

impl UnstableCreateElicitationRequest {
    /// Go `(*UnstableCreateElicitationRequest).Validate` (types_gen.go:6925).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for UnstableCreateElicitationRequest {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Form(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("mode".into(), Value::String("form".into()));
                }
                val.serialize(s)
            }
            Self::Url(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("mode".into(), Value::String("url".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for UnstableCreateElicitationRequest {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl UnstableCreateElicitationRequest {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("mode") {
            if let Some(disc) = dv.as_str() {
                if disc == "form" {
                    let parsed: UnstableCreateElicitationForm =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Form(parsed));
                }
                if disc == "url" {
                    let parsed: UnstableCreateElicitationUrl = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Url(parsed));
                }
            }
        }
        if m.contains_key("mode") && m.contains_key("requestedSchema") {
            let parsed: UnstableCreateElicitationForm = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Form(parsed));
        }
        if m.contains_key("mode") && m.contains_key("elicitationId") && m.contains_key("url") {
            let parsed: UnstableCreateElicitationUrl = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Url(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableCreateElicitationForm>(v.clone()) {
            return Ok(Self::Form(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableCreateElicitationUrl>(v.clone()) {
            return Ok(Self::Url(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `UnstableCreateElicitationResponse` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `action`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum UnstableCreateElicitationResponse {
    Accept(UnstableCreateElicitationAccept),
    Decline(UnstableCreateElicitationDecline),
    Cancel(UnstableCreateElicitationCancel),
}

impl Default for UnstableCreateElicitationResponse {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Accept(Default::default())
    }
}

impl UnstableCreateElicitationResponse {
    /// Go `(*UnstableCreateElicitationResponse).Validate` (types_gen.go:7133).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for UnstableCreateElicitationResponse {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Accept(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("action".into(), Value::String("accept".into()));
                }
                val.serialize(s)
            }
            Self::Decline(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("action".into(), Value::String("decline".into()));
                }
                val.serialize(s)
            }
            Self::Cancel(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("action".into(), Value::String("cancel".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for UnstableCreateElicitationResponse {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl UnstableCreateElicitationResponse {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("action") {
            if let Some(disc) = dv.as_str() {
                if disc == "accept" {
                    let parsed: UnstableCreateElicitationAccept = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Accept(parsed));
                }
                if disc == "decline" {
                    let parsed: UnstableCreateElicitationDecline =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Decline(parsed));
                }
                if disc == "cancel" {
                    let parsed: UnstableCreateElicitationCancel = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Cancel(parsed));
                }
            }
        }
        if m.contains_key("action") {
            let parsed: UnstableCreateElicitationAccept = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Accept(parsed));
        }
        if m.contains_key("action") {
            let parsed: UnstableCreateElicitationDecline = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Decline(parsed));
        }
        if m.contains_key("action") {
            let parsed: UnstableCreateElicitationCancel = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Cancel(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableCreateElicitationAccept>(v.clone()) {
            return Ok(Self::Accept(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableCreateElicitationDecline>(v.clone()) {
            return Ok(Self::Decline(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableCreateElicitationCancel>(v.clone()) {
            return Ok(Self::Cancel(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `UnstableMcpServer` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum UnstableMcpServer {
    Http(UnstableMcpServerHttp),
    Sse(UnstableMcpServerSse),
    Acp(UnstableMcpServerAcpInline),
    Stdio(McpServerStdio),
}

impl Default for UnstableMcpServer {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Http(Default::default())
    }
}

impl serde::Serialize for UnstableMcpServer {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Http(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("http".into()));
                }
                val.serialize(s)
            }
            Self::Sse(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("sse".into()));
                }
                val.serialize(s)
            }
            Self::Acp(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("acp".into()));
                }
                val.serialize(s)
            }
            Self::Stdio(v) => v.serialize(s),
        }
    }
}

impl<'de> serde::Deserialize<'de> for UnstableMcpServer {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl UnstableMcpServer {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "http" {
                    let parsed: UnstableMcpServerHttp = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Http(parsed));
                }
                if disc == "sse" {
                    let parsed: UnstableMcpServerSse = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Sse(parsed));
                }
                if disc == "acp" {
                    let parsed: UnstableMcpServerAcpInline = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Acp(parsed));
                }
            }
        }
        if m.contains_key("type")
            && m.contains_key("name")
            && m.contains_key("url")
            && m.contains_key("headers")
        {
            let parsed: UnstableMcpServerHttp = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Http(parsed));
        }
        if m.contains_key("type")
            && m.contains_key("name")
            && m.contains_key("url")
            && m.contains_key("headers")
        {
            let parsed: UnstableMcpServerSse = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Sse(parsed));
        }
        if m.contains_key("type") && m.contains_key("name") && m.contains_key("id") {
            let parsed: UnstableMcpServerAcpInline = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Acp(parsed));
        }
        if m.contains_key("name")
            && m.contains_key("command")
            && m.contains_key("args")
            && m.contains_key("env")
        {
            let parsed: McpServerStdio = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Stdio(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableMcpServerHttp>(v.clone()) {
            return Ok(Self::Http(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableMcpServerSse>(v.clone()) {
            return Ok(Self::Sse(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableMcpServerAcpInline>(v.clone()) {
            return Ok(Self::Acp(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<McpServerStdio>(v.clone()) {
            return Ok(Self::Stdio(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `UnstableNesSuggestion` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `kind`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum UnstableNesSuggestion {
    Edit(UnstableNesSuggestionEdit),
    Jump(UnstableNesSuggestionJump),
    Rename(UnstableNesSuggestionRename),
    SearchAndReplace(UnstableNesSuggestionSearchAndReplace),
}

impl Default for UnstableNesSuggestion {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Edit(Default::default())
    }
}

impl UnstableNesSuggestion {
    /// Go `(*UnstableNesSuggestion).Validate` (types_gen.go:8687).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for UnstableNesSuggestion {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Edit(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("kind".into(), Value::String("edit".into()));
                }
                val.serialize(s)
            }
            Self::Jump(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("kind".into(), Value::String("jump".into()));
                }
                val.serialize(s)
            }
            Self::Rename(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("kind".into(), Value::String("rename".into()));
                }
                val.serialize(s)
            }
            Self::SearchAndReplace(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("kind".into(), Value::String("searchAndReplace".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for UnstableNesSuggestion {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl UnstableNesSuggestion {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("kind") {
            if let Some(disc) = dv.as_str() {
                if disc == "edit" {
                    let parsed: UnstableNesSuggestionEdit = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Edit(parsed));
                }
                if disc == "jump" {
                    let parsed: UnstableNesSuggestionJump = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Jump(parsed));
                }
                if disc == "rename" {
                    let parsed: UnstableNesSuggestionRename = serde_json::from_value(v.clone())
                        .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Rename(parsed));
                }
                if disc == "searchAndReplace" {
                    let parsed: UnstableNesSuggestionSearchAndReplace =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::SearchAndReplace(parsed));
                }
            }
        }
        if m.contains_key("kind")
            && m.contains_key("id")
            && m.contains_key("uri")
            && m.contains_key("edits")
        {
            let parsed: UnstableNesSuggestionEdit = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Edit(parsed));
        }
        if m.contains_key("kind")
            && m.contains_key("id")
            && m.contains_key("uri")
            && m.contains_key("position")
        {
            let parsed: UnstableNesSuggestionJump = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Jump(parsed));
        }
        if m.contains_key("kind")
            && m.contains_key("id")
            && m.contains_key("uri")
            && m.contains_key("position")
            && m.contains_key("newName")
        {
            let parsed: UnstableNesSuggestionRename = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Rename(parsed));
        }
        if m.contains_key("kind")
            && m.contains_key("id")
            && m.contains_key("uri")
            && m.contains_key("search")
            && m.contains_key("replace")
        {
            let parsed: UnstableNesSuggestionSearchAndReplace =
                serde_json::from_value(v.clone())
                    .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::SearchAndReplace(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableNesSuggestionEdit>(v.clone()) {
            return Ok(Self::Edit(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableNesSuggestionJump>(v.clone()) {
            return Ok(Self::Jump(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableNesSuggestionRename>(v.clone()) {
            return Ok(Self::Rename(parsed));
        }
        if let Ok(parsed) =
            serde_json::from_value::<UnstableNesSuggestionSearchAndReplace>(v.clone())
        {
            return Ok(Self::SearchAndReplace(parsed));
        }
        Err("no matching variant for union".into())
    }
}

/// Go `UnstableSessionConfigOption` union (acp-go-sdk v0.13.5 types_gen.go).
///
/// Wire shape: discriminated by `type`; decode tries the
/// discriminator first, then falls back to required-field presence,
/// mirroring the generated Go `UnmarshalJSON`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum UnstableSessionConfigOption {
    Select(UnstableSessionConfigOptionSelect),
    Boolean(UnstableSessionConfigOptionBoolean),
}

impl Default for UnstableSessionConfigOption {
    /// Go zero value ≈ first declared variant (see deviation note above the enum).
    fn default() -> Self {
        Self::Select(Default::default())
    }
}

impl UnstableSessionConfigOption {
    /// Go `(*UnstableSessionConfigOption).Validate` (types_gen.go:8997).
    ///
    /// Dispatch maps a failure to `invalid_params`, matching the Go SDK.
    pub fn validate(&self) -> Result<(), String> {
        // Go validates that exactly one union variant is set;
        // the Rust enum enforces that structurally.
        Ok(())
    }
}

impl serde::Serialize for UnstableSessionConfigOption {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Select(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("select".into()));
                }
                val.serialize(s)
            }
            Self::Boolean(v) => {
                let mut val = serde_json::to_value(v).map_err(serde::ser::Error::custom)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("type".into(), Value::String("boolean".into()));
                }
                val.serialize(s)
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for UnstableSessionConfigOption {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Self::from_value(v).map_err(serde::de::Error::custom)
    }
}

impl UnstableSessionConfigOption {
    /// Mirror of the generated Go `UnmarshalJSON` dispatch.
    pub fn from_value(v: Value) -> Result<Self, String> {
        let m = match &v {
            Value::Object(m) => m,
            _ => return Err("no matching variant for union".into()),
        };
        if let Some(dv) = m.get("type") {
            if let Some(disc) = dv.as_str() {
                if disc == "select" {
                    let parsed: UnstableSessionConfigOptionSelect =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Select(parsed));
                }
                if disc == "boolean" {
                    let parsed: UnstableSessionConfigOptionBoolean =
                        serde_json::from_value(v.clone())
                            .map_err(|_| "invalid variant payload".to_string())?;
                    return Ok(Self::Boolean(parsed));
                }
            }
        }
        if m.contains_key("type") && m.contains_key("currentValue") && m.contains_key("options") {
            let parsed: UnstableSessionConfigOptionSelect = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Select(parsed));
        }
        if m.contains_key("type") && m.contains_key("currentValue") {
            let parsed: UnstableSessionConfigOptionBoolean = serde_json::from_value(v.clone())
                .map_err(|_| "invalid variant payload".to_string())?;
            return Ok(Self::Boolean(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableSessionConfigOptionSelect>(v.clone()) {
            return Ok(Self::Select(parsed));
        }
        if let Ok(parsed) = serde_json::from_value::<UnstableSessionConfigOptionBoolean>(v.clone())
        {
            return Ok(Self::Boolean(parsed));
        }
        Err("no matching variant for union".into())
    }
}
