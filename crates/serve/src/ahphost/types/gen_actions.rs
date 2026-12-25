// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use std::collections::BTreeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.TerminalInputAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalInputAction {
    pub r#type: ActionType,
    pub data: String,
}

/// Port of `ahptypes.SessionCustomizationUpdatedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCustomizationUpdatedAction {
    pub r#type: ActionType,
    pub customization: Customization,
}

/// Port of `ahptypes.ChatToolCallResultConfirmedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallResultConfirmedAction {
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: ActionType,
    pub approved: bool,
}

/// Port of `ahptypes.TerminalTitleChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalTitleChangedAction {
    pub r#type: ActionType,
    pub title: String,
}

/// Port of `ahptypes.RootAgentsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootAgentsChangedAction {
    pub r#type: ActionType,
    pub agents: Vec<AgentInfo>,
}

/// Port of `ahptypes.SessionDefaultChatChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionDefaultChatChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "defaultChat", default, skip_serializing_if = "Option::is_none")]
    pub default_chat: Option<URI>,
}

/// Port of `ahptypes.AnnotationsSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationsSetAction {
    pub r#type: ActionType,
    pub annotation: Annotation,
}

/// Port of `ahptypes.SessionMetaChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMetaChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SessionInputNeededSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInputNeededSetAction {
    pub r#type: ActionType,
    pub request: SessionInputRequest,
}

/// Port of `ahptypes.ChatToolCallDeltaAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallDeltaAction {
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(rename = "invocationMessage", default, skip_serializing_if = "Option::is_none")]
    pub invocation_message: Option<StringOrMarkdown>,
}

/// Port of `ahptypes.ChangesetFileRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetFileRemovedAction {
    pub r#type: ActionType,
    #[serde(rename = "fileId")]
    pub file_id: String,
}

/// Port of `ahptypes.SessionInputNeededRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInputNeededRemovedAction {
    pub r#type: ActionType,
    pub id: String,
}

/// Port of `ahptypes.SessionCustomizationToggledAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCustomizationToggledAction {
    pub r#type: ActionType,
    pub id: String,
    pub enablement: Vec<CustomizationEnablement>,
}

/// Port of `ahptypes.AutomationRunLifecycleChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunLifecycleChangedAction {
    pub r#type: ActionType,
    pub lifecycle: AutomationRunLifecycle,
}

/// Port of `ahptypes.ChangesetOperationsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetOperationsChangedAction {
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<ChangesetOperation>,
}

/// Port of `ahptypes.CanvasStateChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasStateChangedAction {
    pub r#type: ActionType,
    pub canvas: CanvasState,
}

/// Port of `ahptypes.SessionWorkingDirectoryRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionWorkingDirectoryRemovedAction {
    pub r#type: ActionType,
    pub directory: URI,
}

/// Port of `ahptypes.ChangesetClearedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetClearedAction {
    pub r#type: ActionType,
}

/// Port of `ahptypes.TerminalExitedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalExitedAction {
    pub r#type: ActionType,
    #[serde(rename = "exitCode", default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// Port of `ahptypes.SessionIsArchivedChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionIsArchivedChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "isArchived")]
    pub is_archived: bool,
}

/// Port of `ahptypes.AutomationUpdateRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationUpdateRequestedAction {
    pub r#type: ActionType,
    pub resource: URI,
    pub changes: AutomationDefinitionPatch,
}

/// Port of `ahptypes.SessionChatsReorderedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionChatsReorderedAction {
    pub r#type: ActionType,
    pub chats: Vec<URI>,
}

/// Port of `ahptypes.SessionCustomizationRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCustomizationRemovedAction {
    pub r#type: ActionType,
    pub id: String,
}

/// Port of `ahptypes.ChatWorkingDirectorySetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatWorkingDirectorySetAction {
    pub r#type: ActionType,
    pub directory: URI,
}

/// Port of `ahptypes.ChatConfigChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatConfigChangedAction {
    pub r#type: ActionType,
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<bool>,
}

/// Port of `ahptypes.ChatBackgroundWorkSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatBackgroundWorkSetAction {
    pub r#type: ActionType,
    pub work: BackgroundWork,
}

/// Port of `ahptypes.ChatActivityChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatActivityChangedAction {
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
}

/// Port of `ahptypes.SessionChatAddedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionChatAddedAction {
    pub r#type: ActionType,
    pub summary: ChatSummary,
}

/// Port of `ahptypes.SessionWorkingDirectoryReplacedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionWorkingDirectoryReplacedAction {
    pub r#type: ActionType,
    pub directory: URI,
    pub replacement: URI,
}

/// Port of `ahptypes.TerminalCommandFinishedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalCommandFinishedAction {
    pub r#type: ActionType,
    #[serde(rename = "commandId")]
    pub command_id: String,
    #[serde(rename = "exitCode", default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(rename = "durationMs", default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
}

/// Port of `ahptypes.ActionEnvelope` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionEnvelope {
    pub channel: URI,
    pub action: StateAction,
    #[serde(rename = "serverSeq")]
    pub server_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ActionOrigin>,
    #[serde(rename = "rejectionReason", default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
}

/// Port of `ahptypes.ChatToolCallStartAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallStartAction {
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: ActionType,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
}

/// Port of `ahptypes.ChatToolCallConfirmedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallConfirmedAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub approved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<ToolCallConfirmationReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ToolCallCancellationReason>,
    #[serde(rename = "editedToolInput", default, skip_serializing_if = "Option::is_none")]
    pub edited_tool_input: Option<String>,
    #[serde(rename = "userSuggestion", default, skip_serializing_if = "Option::is_none")]
    pub user_suggestion: Option<Message>,
    #[serde(rename = "reasonMessage", default, skip_serializing_if = "Option::is_none")]
    pub reason_message: Option<StringOrMarkdown>,
    #[serde(rename = "selectedOptionId", default, skip_serializing_if = "Option::is_none")]
    pub selected_option_id: Option<String>,
}

/// Port of `ahptypes.ChatChangesetsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatChangesetsChangedAction {
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<Changeset>,
}

/// Port of `ahptypes.RootConfigChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootConfigChangedAction {
    pub r#type: ActionType,
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<bool>,
}

/// Port of `ahptypes.TerminalCommandDetectionAvailableAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalCommandDetectionAvailableAction {
    pub r#type: ActionType,
}

/// Port of `ahptypes.ChatWorkingDirectoryRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatWorkingDirectoryRemovedAction {
    pub r#type: ActionType,
    pub directory: URI,
}

/// Port of `ahptypes.ChatInputCompletedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputCompletedAction {
    pub r#type: ActionType,
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub response: ChatInputResponseKind,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, ChatInputAnswer>,
}

/// Port of `ahptypes.ChatToolCallAuthRequiredAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallAuthRequiredAction {
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: ActionType,
    pub auth: McpAuthRequirement,
}

/// Port of `ahptypes.SessionMcpServerStartRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMcpServerStartRequestedAction {
    pub r#type: ActionType,
    pub id: String,
}

/// Port of `ahptypes.ChangesetContentChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetContentChangedAction {
    pub r#type: ActionType,
    pub files: Vec<ChangesetFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<ChangesetOperation>,
}

/// Port of `ahptypes.ChatInputAnswerChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputAnswerChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "requestId")]
    pub request_id: String,
    #[serde(rename = "questionId")]
    pub question_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<ChatInputAnswer>,
}

/// Port of `ahptypes.ChatReasoningAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatReasoningAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "partId")]
    pub part_id: String,
    pub content: String,
    #[serde(rename = "startedAt", default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatTurnCompleteAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatTurnCompleteAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    pub duration: i64,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatIsArchivedChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatIsArchivedChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "isArchived")]
    pub is_archived: bool,
}

/// Port of `ahptypes.SessionMcpServerBackgroundRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMcpServerBackgroundRequestedAction {
    pub r#type: ActionType,
    pub id: String,
}

/// Port of `ahptypes.ChangesetStatusChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetStatusChangedAction {
    pub r#type: ActionType,
    pub status: ChangesetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

/// Port of `ahptypes.TerminalDataAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalDataAction {
    pub r#type: ActionType,
    pub data: String,
}

/// Port of `ahptypes.SessionWorkingDirectorySetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionWorkingDirectorySetAction {
    pub r#type: ActionType,
    pub directory: URI,
}

/// Port of `ahptypes.RootTerminalsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootTerminalsChangedAction {
    pub r#type: ActionType,
    pub terminals: Vec<TerminalInfo>,
}

/// Port of `ahptypes.ChatBackgroundWorkRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatBackgroundWorkRemovedAction {
    pub r#type: ActionType,
    pub id: String,
}

/// Port of `ahptypes.SessionCustomizationsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCustomizationsChangedAction {
    pub r#type: ActionType,
    pub customizations: Vec<Customization>,
}

/// Port of `ahptypes.ChatToolCallContentChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallContentChangedAction {
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: ActionType,
    pub content: Vec<ToolResultContent>,
}

/// Port of `ahptypes.SessionActivityChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionActivityChangedAction {
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
}

/// Port of `ahptypes.TerminalCommandExecutedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalCommandExecutedAction {
    pub r#type: ActionType,
    #[serde(rename = "commandId")]
    pub command_id: String,
    #[serde(rename = "commandLine")]
    pub command_line: String,
    pub timestamp: i64,
}

/// Port of `ahptypes.ChatInputRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatInputRequestedAction {
    pub r#type: ActionType,
    pub request: ChatInputRequest,
}

/// Port of `ahptypes.ChatTurnsLoadedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatTurnsLoadedAction {
    pub r#type: ActionType,
    pub turns: Vec<Turn>,
    #[serde(rename = "turnsNextCursor", default, skip_serializing_if = "Option::is_none")]
    pub turns_next_cursor: Option<String>,
}

/// Port of `ahptypes.SessionTitleChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionTitleChangedAction {
    pub r#type: ActionType,
    pub title: String,
}

/// Port of `ahptypes.ChangesetFileSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetFileSetAction {
    pub r#type: ActionType,
    pub file: ChangesetFile,
}

/// Port of `ahptypes.ChatPendingMessageRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatPendingMessageRemovedAction {
    pub r#type: ActionType,
    pub kind: PendingMessageKind,
    pub id: String,
}

/// Port of `ahptypes.SessionActiveClientSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionActiveClientSetAction {
    pub r#type: ActionType,
    #[serde(rename = "activeClient")]
    pub active_client: SessionActiveClient,
}

/// Port of `ahptypes.ChatPendingMessageSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatPendingMessageSetAction {
    pub r#type: ActionType,
    pub kind: PendingMessageKind,
    pub id: String,
    pub message: Message,
}

/// Port of `ahptypes.SessionActiveClientRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionActiveClientRemovedAction {
    pub r#type: ActionType,
    #[serde(rename = "clientId")]
    pub client_id: String,
}

/// Port of `ahptypes.ChatErrorAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatErrorAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    pub duration: i64,
    pub part: ErrorResponsePart,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.AutomationSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationSetAction {
    pub r#type: ActionType,
    pub automation: AutomationEntry,
}

/// Port of `ahptypes.TerminalResizedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalResizedAction {
    pub r#type: ActionType,
    pub cols: i64,
    pub rows: i64,
}

/// Port of `ahptypes.ChatDraftChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatDraftChangedAction {
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Message>,
}

/// Port of `ahptypes.ChatToolCallReadyAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallReadyAction {
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(rename = "toolInput", default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    #[serde(rename = "confirmationTitle", default, skip_serializing_if = "Option::is_none")]
    pub confirmation_title: Option<StringOrMarkdown>,
    #[serde(rename = "riskAssessment", default, skip_serializing_if = "Option::is_none")]
    pub risk_assessment: Option<ToolCallRiskAssessment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<FileEditCollection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<ToolCallConfirmationReason>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ConfirmationOption>,
}

/// Port of `ahptypes.ChatToolCallCompleteAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallCompleteAction {
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: ActionType,
    pub result: ToolCallResult,
    #[serde(rename = "requiresResultConfirmation", default, skip_serializing_if = "Option::is_none")]
    pub requires_result_confirmation: Option<bool>,
}

/// Port of `ahptypes.TerminalCwdChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalCwdChangedAction {
    pub r#type: ActionType,
    pub cwd: URI,
}

/// Port of `ahptypes.ChatTruncatedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatTruncatedAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId", default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

/// Port of `ahptypes.SessionChatRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionChatRemovedAction {
    pub r#type: ActionType,
    pub chat: URI,
}

/// Port of `ahptypes.ActionOrigin` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionOrigin {
    #[serde(rename = "clientId")]
    pub client_id: String,
    #[serde(rename = "clientSeq")]
    pub client_seq: i64,
}

/// Port of `ahptypes.AutomationRunSessionSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunSessionSetAction {
    pub r#type: ActionType,
    pub session: URI,
}

/// Port of `ahptypes.SessionConfigChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionConfigChangedAction {
    pub r#type: ActionType,
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<bool>,
}

/// Port of `ahptypes.AutomationCreateRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationCreateRequestedAction {
    pub r#type: ActionType,
    pub resource: URI,
    pub definition: AutomationDefinition,
}

/// Port of `ahptypes.SessionMcpServerStateChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMcpServerStateChangedAction {
    pub r#type: ActionType,
    pub id: String,
    pub state: McpServerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<URI>,
}

/// Port of `ahptypes.ChatIsReadChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatIsReadChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "isRead")]
    pub is_read: bool,
}

/// Port of `ahptypes.SessionChatUpdatedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionChatUpdatedAction {
    pub r#type: ActionType,
    pub chat: URI,
    pub changes: PartialChatSummary,
}

/// Port of `ahptypes.ChatMovableChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMovableChangedAction {
    pub r#type: ActionType,
    pub movable: bool,
}

/// Port of `ahptypes.AutomationRunPrimarySessionChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunPrimarySessionChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "primarySession", default, skip_serializing_if = "Option::is_none")]
    pub primary_session: Option<URI>,
}

/// Port of `ahptypes.SessionServerToolsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionServerToolsChangedAction {
    pub r#type: ActionType,
    pub tools: Vec<ToolDefinition>,
}

/// Port of `ahptypes.ChatDeltaAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatDeltaAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "partId")]
    pub part_id: String,
    pub content: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatResponsePartAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponsePartAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    pub part: ResponsePart,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatToolCallAuthResolvedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatToolCallAuthResolvedAction {
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub r#type: ActionType,
}

/// Port of `ahptypes.ChatCanvasesChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatCanvasesChangedAction {
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvases: Vec<CanvasReference>,
}

/// Port of `ahptypes.AutomationRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRemovedAction {
    pub r#type: ActionType,
    pub resource: URI,
}

/// Port of `ahptypes.SessionMcpServerStopRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMcpServerStopRequestedAction {
    pub r#type: ActionType,
    pub id: String,
}

/// Port of `ahptypes.SessionCreationFailedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreationFailedAction {
    pub r#type: ActionType,
    pub error: ErrorInfo,
}

/// Port of `ahptypes.RootActiveSessionsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootActiveSessionsChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "activeSessions")]
    pub active_sessions: i64,
}

/// Port of `ahptypes.AnnotationsUpdatedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationsUpdatedAction {
    pub r#type: ActionType,
    #[serde(rename = "annotationId")]
    pub annotation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<AnnotationOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<URI>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TextRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<bool>,
}

/// Port of `ahptypes.ChatTurnStartedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatTurnStartedAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "startedAt")]
    pub started_at: String,
    pub message: Message,
    #[serde(rename = "queuedMessageId", default, skip_serializing_if = "Option::is_none")]
    pub queued_message_id: Option<String>,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChangesetFilesReviewChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetFilesReviewChangedAction {
    pub r#type: ActionType,
    pub files: Vec<String>,
    pub reviewed: bool,
}

/// Port of `ahptypes.TerminalClaimedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalClaimedAction {
    pub r#type: ActionType,
    pub claim: TerminalClaim,
}

/// Port of `ahptypes.AutomationRunSessionRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunSessionRemovedAction {
    pub r#type: ActionType,
    pub session: URI,
}

/// Port of `ahptypes.ChatUsageAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatUsageAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    pub usage: UsageInfo,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChangesetOperationStatusChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangesetOperationStatusChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "operationId")]
    pub operation_id: String,
    pub status: ChangesetOperationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

/// Port of `ahptypes.StateAction` (`actions.generated.go`): discriminated union on the
/// `"type"` member; unknown discriminators are kept as raw JSON (Go `XUnknown`)
//
// Wire unions mirror the Go interface variants, whose sizes vary widely by
// protocol message; boxing payloads is deferred to a perf pass. Allowed here
// so the -D warnings gate stays green (see docs/port/serve-ahphost.md).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum StateAction {
    RootAgentsChanged(RootAgentsChangedAction),
    RootActiveSessionsChanged(RootActiveSessionsChangedAction),
    RootConfigChanged(RootConfigChangedAction),
    SessionReady(SessionReadyAction),
    SessionCreationFailed(SessionCreationFailedAction),
    SessionChatAdded(SessionChatAddedAction),
    SessionChatRemoved(SessionChatRemovedAction),
    SessionChatUpdated(SessionChatUpdatedAction),
    SessionChatsReordered(SessionChatsReorderedAction),
    SessionDefaultChatChanged(SessionDefaultChatChangedAction),
    ChatTurnStarted(ChatTurnStartedAction),
    ChatDelta(ChatDeltaAction),
    ChatResponsePart(ChatResponsePartAction),
    ChatToolCallStart(ChatToolCallStartAction),
    ChatToolCallDelta(ChatToolCallDeltaAction),
    ChatToolCallReady(ChatToolCallReadyAction),
    ChatToolCallConfirmed(ChatToolCallConfirmedAction),
    ChatToolCallComplete(ChatToolCallCompleteAction),
    ChatToolCallResultConfirmed(ChatToolCallResultConfirmedAction),
    ChatToolCallContentChanged(ChatToolCallContentChangedAction),
    ChatToolCallAuthRequired(ChatToolCallAuthRequiredAction),
    ChatToolCallAuthResolved(ChatToolCallAuthResolvedAction),
    ChatTurnComplete(ChatTurnCompleteAction),
    ChatTurnCancelled(ChatTurnCancelledAction),
    ChatError(ChatErrorAction),
    ChatTurnResume(ChatTurnResumeAction),
    ChatActivityChanged(ChatActivityChangedAction),
    ChatBackgroundWorkSet(ChatBackgroundWorkSetAction),
    ChatBackgroundWorkRemoved(ChatBackgroundWorkRemovedAction),
    ChatMovableChanged(ChatMovableChangedAction),
    ChatChangesetsChanged(ChatChangesetsChangedAction),
    ChatCanvasesChanged(ChatCanvasesChangedAction),
    CanvasStateChanged(CanvasStateChangedAction),
    SessionTitleChanged(SessionTitleChangedAction),
    ChatUsage(ChatUsageAction),
    ChatReasoning(ChatReasoningAction),
    ChatPendingMessageSet(ChatPendingMessageSetAction),
    ChatPendingMessageRemoved(ChatPendingMessageRemovedAction),
    ChatQueuedMessagesReordered(ChatQueuedMessagesReorderedAction),
    ChatDraftChanged(ChatDraftChangedAction),
    ChatIsReadChanged(ChatIsReadChangedAction),
    ChatIsArchivedChanged(ChatIsArchivedChangedAction),
    ChatConfigChanged(ChatConfigChangedAction),
    ChatMoved(ChatMovedAction),
    ChatInputRequested(ChatInputRequestedAction),
    ChatInputAnswerChanged(ChatInputAnswerChangedAction),
    ChatInputCompleted(ChatInputCompletedAction),
    ChatTruncated(ChatTruncatedAction),
    ChatTurnsLoaded(ChatTurnsLoadedAction),
    SessionIsReadChanged(SessionIsReadChangedAction),
    SessionIsArchivedChanged(SessionIsArchivedChangedAction),
    SessionActivityChanged(SessionActivityChangedAction),
    SessionChangesetsChanged(SessionChangesetsChangedAction),
    SessionServerToolsChanged(SessionServerToolsChangedAction),
    SessionActiveClientSet(SessionActiveClientSetAction),
    SessionActiveClientRemoved(SessionActiveClientRemovedAction),
    SessionWorkingDirectorySet(SessionWorkingDirectorySetAction),
    SessionWorkingDirectoryRemoved(SessionWorkingDirectoryRemovedAction),
    SessionWorkingDirectoryReplaced(SessionWorkingDirectoryReplacedAction),
    ChatWorkingDirectorySet(ChatWorkingDirectorySetAction),
    ChatWorkingDirectoryRemoved(ChatWorkingDirectoryRemovedAction),
    SessionInputNeededSet(SessionInputNeededSetAction),
    SessionInputNeededRemoved(SessionInputNeededRemovedAction),
    SessionCustomizationsChanged(SessionCustomizationsChangedAction),
    SessionCustomizationToggled(SessionCustomizationToggledAction),
    SessionCustomizationUpdated(SessionCustomizationUpdatedAction),
    SessionCustomizationRemoved(SessionCustomizationRemovedAction),
    SessionMcpServerStateChanged(SessionMcpServerStateChangedAction),
    SessionMcpServerStartRequested(SessionMcpServerStartRequestedAction),
    SessionMcpServerStopRequested(SessionMcpServerStopRequestedAction),
    SessionMcpServerBackgroundRequested(SessionMcpServerBackgroundRequestedAction),
    SessionConfigChanged(SessionConfigChangedAction),
    SessionMetaChanged(SessionMetaChangedAction),
    ChangesetStatusChanged(ChangesetStatusChangedAction),
    ChangesetFileSet(ChangesetFileSetAction),
    ChangesetFileRemoved(ChangesetFileRemovedAction),
    ChangesetFilesReviewChanged(ChangesetFilesReviewChangedAction),
    ChangesetContentChanged(ChangesetContentChangedAction),
    ChangesetOperationsChanged(ChangesetOperationsChangedAction),
    ChangesetOperationStatusChanged(ChangesetOperationStatusChangedAction),
    ChangesetCleared(ChangesetClearedAction),
    AnnotationsSet(AnnotationsSetAction),
    AnnotationsUpdated(AnnotationsUpdatedAction),
    AnnotationsRemoved(AnnotationsRemovedAction),
    AnnotationsEntrySet(AnnotationsEntrySetAction),
    AnnotationsEntryRemoved(AnnotationsEntryRemovedAction),
    RootTerminalsChanged(RootTerminalsChangedAction),
    TerminalData(TerminalDataAction),
    TerminalInput(TerminalInputAction),
    TerminalResized(TerminalResizedAction),
    TerminalClaimed(TerminalClaimedAction),
    TerminalTitleChanged(TerminalTitleChangedAction),
    TerminalCwdChanged(TerminalCwdChangedAction),
    TerminalExited(TerminalExitedAction),
    TerminalCleared(TerminalClearedAction),
    TerminalCommandDetectionAvailable(TerminalCommandDetectionAvailableAction),
    TerminalCommandExecuted(TerminalCommandExecutedAction),
    TerminalCommandFinished(TerminalCommandFinishedAction),
    ResourceWatchChanged(ResourceWatchChangedAction),
    AutomationCreateRequested(AutomationCreateRequestedAction),
    AutomationUpdateRequested(AutomationUpdateRequestedAction),
    AutomationSet(AutomationSetAction),
    AutomationRemoved(AutomationRemovedAction),
    AutomationRunLifecycleChanged(AutomationRunLifecycleChangedAction),
    AutomationRunSessionSet(AutomationRunSessionSetAction),
    AutomationRunSessionRemoved(AutomationRunSessionRemovedAction),
    AutomationRunPrimarySessionChanged(AutomationRunPrimarySessionChangedAction),
    AutomationRunCancelRequested(AutomationRunCancelRequestedAction),
    /// A variant this build does not know (Go `StateActionUnknown`): raw JSON.
    Unknown(serde_json::Value),
}

impl StateAction {
    /// Go `StateAction.UnmarshalJSON`: dispatch on `type`.
    pub fn from_value(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let disc = value.get("type").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
        match disc.as_str() {
            "root/agentsChanged" => Ok(Self::RootAgentsChanged(serde_json::from_value(value)?)),
            "root/activeSessionsChanged" => Ok(Self::RootActiveSessionsChanged(serde_json::from_value(value)?)),
            "root/configChanged" => Ok(Self::RootConfigChanged(serde_json::from_value(value)?)),
            "session/ready" => Ok(Self::SessionReady(serde_json::from_value(value)?)),
            "session/creationFailed" => Ok(Self::SessionCreationFailed(serde_json::from_value(value)?)),
            "session/chatAdded" => Ok(Self::SessionChatAdded(serde_json::from_value(value)?)),
            "session/chatRemoved" => Ok(Self::SessionChatRemoved(serde_json::from_value(value)?)),
            "session/chatUpdated" => Ok(Self::SessionChatUpdated(serde_json::from_value(value)?)),
            "session/chatsReordered" => Ok(Self::SessionChatsReordered(serde_json::from_value(value)?)),
            "session/defaultChatChanged" => Ok(Self::SessionDefaultChatChanged(serde_json::from_value(value)?)),
            "chat/turnStarted" => Ok(Self::ChatTurnStarted(serde_json::from_value(value)?)),
            "chat/delta" => Ok(Self::ChatDelta(serde_json::from_value(value)?)),
            "chat/responsePart" => Ok(Self::ChatResponsePart(serde_json::from_value(value)?)),
            "chat/toolCallStart" => Ok(Self::ChatToolCallStart(serde_json::from_value(value)?)),
            "chat/toolCallDelta" => Ok(Self::ChatToolCallDelta(serde_json::from_value(value)?)),
            "chat/toolCallReady" => Ok(Self::ChatToolCallReady(serde_json::from_value(value)?)),
            "chat/toolCallConfirmed" => Ok(Self::ChatToolCallConfirmed(serde_json::from_value(value)?)),
            "chat/toolCallComplete" => Ok(Self::ChatToolCallComplete(serde_json::from_value(value)?)),
            "chat/toolCallResultConfirmed" => Ok(Self::ChatToolCallResultConfirmed(serde_json::from_value(value)?)),
            "chat/toolCallContentChanged" => Ok(Self::ChatToolCallContentChanged(serde_json::from_value(value)?)),
            "chat/toolCallAuthRequired" => Ok(Self::ChatToolCallAuthRequired(serde_json::from_value(value)?)),
            "chat/toolCallAuthResolved" => Ok(Self::ChatToolCallAuthResolved(serde_json::from_value(value)?)),
            "chat/turnComplete" => Ok(Self::ChatTurnComplete(serde_json::from_value(value)?)),
            "chat/turnCancelled" => Ok(Self::ChatTurnCancelled(serde_json::from_value(value)?)),
            "chat/error" => Ok(Self::ChatError(serde_json::from_value(value)?)),
            "chat/turnResume" => Ok(Self::ChatTurnResume(serde_json::from_value(value)?)),
            "chat/activityChanged" => Ok(Self::ChatActivityChanged(serde_json::from_value(value)?)),
            "chat/backgroundWorkSet" => Ok(Self::ChatBackgroundWorkSet(serde_json::from_value(value)?)),
            "chat/backgroundWorkRemoved" => Ok(Self::ChatBackgroundWorkRemoved(serde_json::from_value(value)?)),
            "chat/movableChanged" => Ok(Self::ChatMovableChanged(serde_json::from_value(value)?)),
            "chat/changesetsChanged" => Ok(Self::ChatChangesetsChanged(serde_json::from_value(value)?)),
            "chat/canvasesChanged" => Ok(Self::ChatCanvasesChanged(serde_json::from_value(value)?)),
            "canvas/stateChanged" => Ok(Self::CanvasStateChanged(serde_json::from_value(value)?)),
            "session/titleChanged" => Ok(Self::SessionTitleChanged(serde_json::from_value(value)?)),
            "chat/usage" => Ok(Self::ChatUsage(serde_json::from_value(value)?)),
            "chat/reasoning" => Ok(Self::ChatReasoning(serde_json::from_value(value)?)),
            "chat/pendingMessageSet" => Ok(Self::ChatPendingMessageSet(serde_json::from_value(value)?)),
            "chat/pendingMessageRemoved" => Ok(Self::ChatPendingMessageRemoved(serde_json::from_value(value)?)),
            "chat/queuedMessagesReordered" => Ok(Self::ChatQueuedMessagesReordered(serde_json::from_value(value)?)),
            "chat/draftChanged" => Ok(Self::ChatDraftChanged(serde_json::from_value(value)?)),
            "chat/isReadChanged" => Ok(Self::ChatIsReadChanged(serde_json::from_value(value)?)),
            "chat/isArchivedChanged" => Ok(Self::ChatIsArchivedChanged(serde_json::from_value(value)?)),
            "chat/configChanged" => Ok(Self::ChatConfigChanged(serde_json::from_value(value)?)),
            "chat/moved" => Ok(Self::ChatMoved(serde_json::from_value(value)?)),
            "chat/inputRequested" => Ok(Self::ChatInputRequested(serde_json::from_value(value)?)),
            "chat/inputAnswerChanged" => Ok(Self::ChatInputAnswerChanged(serde_json::from_value(value)?)),
            "chat/inputCompleted" => Ok(Self::ChatInputCompleted(serde_json::from_value(value)?)),
            "chat/truncated" => Ok(Self::ChatTruncated(serde_json::from_value(value)?)),
            "chat/turnsLoaded" => Ok(Self::ChatTurnsLoaded(serde_json::from_value(value)?)),
            "session/isReadChanged" => Ok(Self::SessionIsReadChanged(serde_json::from_value(value)?)),
            "session/isArchivedChanged" => Ok(Self::SessionIsArchivedChanged(serde_json::from_value(value)?)),
            "session/activityChanged" => Ok(Self::SessionActivityChanged(serde_json::from_value(value)?)),
            "session/changesetsChanged" => Ok(Self::SessionChangesetsChanged(serde_json::from_value(value)?)),
            "session/serverToolsChanged" => Ok(Self::SessionServerToolsChanged(serde_json::from_value(value)?)),
            "session/activeClientSet" => Ok(Self::SessionActiveClientSet(serde_json::from_value(value)?)),
            "session/activeClientRemoved" => Ok(Self::SessionActiveClientRemoved(serde_json::from_value(value)?)),
            "session/workingDirectorySet" => Ok(Self::SessionWorkingDirectorySet(serde_json::from_value(value)?)),
            "session/workingDirectoryRemoved" => Ok(Self::SessionWorkingDirectoryRemoved(serde_json::from_value(value)?)),
            "session/workingDirectoryReplaced" => Ok(Self::SessionWorkingDirectoryReplaced(serde_json::from_value(value)?)),
            "chat/workingDirectorySet" => Ok(Self::ChatWorkingDirectorySet(serde_json::from_value(value)?)),
            "chat/workingDirectoryRemoved" => Ok(Self::ChatWorkingDirectoryRemoved(serde_json::from_value(value)?)),
            "session/inputNeededSet" => Ok(Self::SessionInputNeededSet(serde_json::from_value(value)?)),
            "session/inputNeededRemoved" => Ok(Self::SessionInputNeededRemoved(serde_json::from_value(value)?)),
            "session/customizationsChanged" => Ok(Self::SessionCustomizationsChanged(serde_json::from_value(value)?)),
            "session/customizationToggled" => Ok(Self::SessionCustomizationToggled(serde_json::from_value(value)?)),
            "session/customizationUpdated" => Ok(Self::SessionCustomizationUpdated(serde_json::from_value(value)?)),
            "session/customizationRemoved" => Ok(Self::SessionCustomizationRemoved(serde_json::from_value(value)?)),
            "session/mcpServerStateChanged" => Ok(Self::SessionMcpServerStateChanged(serde_json::from_value(value)?)),
            "session/mcpServerStartRequested" => Ok(Self::SessionMcpServerStartRequested(serde_json::from_value(value)?)),
            "session/mcpServerStopRequested" => Ok(Self::SessionMcpServerStopRequested(serde_json::from_value(value)?)),
            "session/mcpServerBackgroundRequested" => Ok(Self::SessionMcpServerBackgroundRequested(serde_json::from_value(value)?)),
            "session/configChanged" => Ok(Self::SessionConfigChanged(serde_json::from_value(value)?)),
            "session/metaChanged" => Ok(Self::SessionMetaChanged(serde_json::from_value(value)?)),
            "changeset/statusChanged" => Ok(Self::ChangesetStatusChanged(serde_json::from_value(value)?)),
            "changeset/fileSet" => Ok(Self::ChangesetFileSet(serde_json::from_value(value)?)),
            "changeset/fileRemoved" => Ok(Self::ChangesetFileRemoved(serde_json::from_value(value)?)),
            "changeset/filesReviewChanged" => Ok(Self::ChangesetFilesReviewChanged(serde_json::from_value(value)?)),
            "changeset/contentChanged" => Ok(Self::ChangesetContentChanged(serde_json::from_value(value)?)),
            "changeset/operationsChanged" => Ok(Self::ChangesetOperationsChanged(serde_json::from_value(value)?)),
            "changeset/operationStatusChanged" => Ok(Self::ChangesetOperationStatusChanged(serde_json::from_value(value)?)),
            "changeset/cleared" => Ok(Self::ChangesetCleared(serde_json::from_value(value)?)),
            "annotations/set" => Ok(Self::AnnotationsSet(serde_json::from_value(value)?)),
            "annotations/updated" => Ok(Self::AnnotationsUpdated(serde_json::from_value(value)?)),
            "annotations/removed" => Ok(Self::AnnotationsRemoved(serde_json::from_value(value)?)),
            "annotations/entrySet" => Ok(Self::AnnotationsEntrySet(serde_json::from_value(value)?)),
            "annotations/entryRemoved" => Ok(Self::AnnotationsEntryRemoved(serde_json::from_value(value)?)),
            "root/terminalsChanged" => Ok(Self::RootTerminalsChanged(serde_json::from_value(value)?)),
            "terminal/data" => Ok(Self::TerminalData(serde_json::from_value(value)?)),
            "terminal/input" => Ok(Self::TerminalInput(serde_json::from_value(value)?)),
            "terminal/resized" => Ok(Self::TerminalResized(serde_json::from_value(value)?)),
            "terminal/claimed" => Ok(Self::TerminalClaimed(serde_json::from_value(value)?)),
            "terminal/titleChanged" => Ok(Self::TerminalTitleChanged(serde_json::from_value(value)?)),
            "terminal/cwdChanged" => Ok(Self::TerminalCwdChanged(serde_json::from_value(value)?)),
            "terminal/exited" => Ok(Self::TerminalExited(serde_json::from_value(value)?)),
            "terminal/cleared" => Ok(Self::TerminalCleared(serde_json::from_value(value)?)),
            "terminal/commandDetectionAvailable" => Ok(Self::TerminalCommandDetectionAvailable(serde_json::from_value(value)?)),
            "terminal/commandExecuted" => Ok(Self::TerminalCommandExecuted(serde_json::from_value(value)?)),
            "terminal/commandFinished" => Ok(Self::TerminalCommandFinished(serde_json::from_value(value)?)),
            "resourceWatch/changed" => Ok(Self::ResourceWatchChanged(serde_json::from_value(value)?)),
            "automation/createRequested" => Ok(Self::AutomationCreateRequested(serde_json::from_value(value)?)),
            "automation/updateRequested" => Ok(Self::AutomationUpdateRequested(serde_json::from_value(value)?)),
            "automation/set" => Ok(Self::AutomationSet(serde_json::from_value(value)?)),
            "automation/removed" => Ok(Self::AutomationRemoved(serde_json::from_value(value)?)),
            "automationRun/lifecycleChanged" => Ok(Self::AutomationRunLifecycleChanged(serde_json::from_value(value)?)),
            "automationRun/sessionSet" => Ok(Self::AutomationRunSessionSet(serde_json::from_value(value)?)),
            "automationRun/sessionRemoved" => Ok(Self::AutomationRunSessionRemoved(serde_json::from_value(value)?)),
            "automationRun/primarySessionChanged" => Ok(Self::AutomationRunPrimarySessionChanged(serde_json::from_value(value)?)),
            "automationRun/cancelRequested" => Ok(Self::AutomationRunCancelRequested(serde_json::from_value(value)?)),
            _ => Ok(Self::Unknown(value)),
        }
    }
}

impl Serialize for StateAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::RootAgentsChanged(v) => v.serialize(serializer),
            Self::RootActiveSessionsChanged(v) => v.serialize(serializer),
            Self::RootConfigChanged(v) => v.serialize(serializer),
            Self::SessionReady(v) => v.serialize(serializer),
            Self::SessionCreationFailed(v) => v.serialize(serializer),
            Self::SessionChatAdded(v) => v.serialize(serializer),
            Self::SessionChatRemoved(v) => v.serialize(serializer),
            Self::SessionChatUpdated(v) => v.serialize(serializer),
            Self::SessionChatsReordered(v) => v.serialize(serializer),
            Self::SessionDefaultChatChanged(v) => v.serialize(serializer),
            Self::ChatTurnStarted(v) => v.serialize(serializer),
            Self::ChatDelta(v) => v.serialize(serializer),
            Self::ChatResponsePart(v) => v.serialize(serializer),
            Self::ChatToolCallStart(v) => v.serialize(serializer),
            Self::ChatToolCallDelta(v) => v.serialize(serializer),
            Self::ChatToolCallReady(v) => v.serialize(serializer),
            Self::ChatToolCallConfirmed(v) => v.serialize(serializer),
            Self::ChatToolCallComplete(v) => v.serialize(serializer),
            Self::ChatToolCallResultConfirmed(v) => v.serialize(serializer),
            Self::ChatToolCallContentChanged(v) => v.serialize(serializer),
            Self::ChatToolCallAuthRequired(v) => v.serialize(serializer),
            Self::ChatToolCallAuthResolved(v) => v.serialize(serializer),
            Self::ChatTurnComplete(v) => v.serialize(serializer),
            Self::ChatTurnCancelled(v) => v.serialize(serializer),
            Self::ChatError(v) => v.serialize(serializer),
            Self::ChatTurnResume(v) => v.serialize(serializer),
            Self::ChatActivityChanged(v) => v.serialize(serializer),
            Self::ChatBackgroundWorkSet(v) => v.serialize(serializer),
            Self::ChatBackgroundWorkRemoved(v) => v.serialize(serializer),
            Self::ChatMovableChanged(v) => v.serialize(serializer),
            Self::ChatChangesetsChanged(v) => v.serialize(serializer),
            Self::ChatCanvasesChanged(v) => v.serialize(serializer),
            Self::CanvasStateChanged(v) => v.serialize(serializer),
            Self::SessionTitleChanged(v) => v.serialize(serializer),
            Self::ChatUsage(v) => v.serialize(serializer),
            Self::ChatReasoning(v) => v.serialize(serializer),
            Self::ChatPendingMessageSet(v) => v.serialize(serializer),
            Self::ChatPendingMessageRemoved(v) => v.serialize(serializer),
            Self::ChatQueuedMessagesReordered(v) => v.serialize(serializer),
            Self::ChatDraftChanged(v) => v.serialize(serializer),
            Self::ChatIsReadChanged(v) => v.serialize(serializer),
            Self::ChatIsArchivedChanged(v) => v.serialize(serializer),
            Self::ChatConfigChanged(v) => v.serialize(serializer),
            Self::ChatMoved(v) => v.serialize(serializer),
            Self::ChatInputRequested(v) => v.serialize(serializer),
            Self::ChatInputAnswerChanged(v) => v.serialize(serializer),
            Self::ChatInputCompleted(v) => v.serialize(serializer),
            Self::ChatTruncated(v) => v.serialize(serializer),
            Self::ChatTurnsLoaded(v) => v.serialize(serializer),
            Self::SessionIsReadChanged(v) => v.serialize(serializer),
            Self::SessionIsArchivedChanged(v) => v.serialize(serializer),
            Self::SessionActivityChanged(v) => v.serialize(serializer),
            Self::SessionChangesetsChanged(v) => v.serialize(serializer),
            Self::SessionServerToolsChanged(v) => v.serialize(serializer),
            Self::SessionActiveClientSet(v) => v.serialize(serializer),
            Self::SessionActiveClientRemoved(v) => v.serialize(serializer),
            Self::SessionWorkingDirectorySet(v) => v.serialize(serializer),
            Self::SessionWorkingDirectoryRemoved(v) => v.serialize(serializer),
            Self::SessionWorkingDirectoryReplaced(v) => v.serialize(serializer),
            Self::ChatWorkingDirectorySet(v) => v.serialize(serializer),
            Self::ChatWorkingDirectoryRemoved(v) => v.serialize(serializer),
            Self::SessionInputNeededSet(v) => v.serialize(serializer),
            Self::SessionInputNeededRemoved(v) => v.serialize(serializer),
            Self::SessionCustomizationsChanged(v) => v.serialize(serializer),
            Self::SessionCustomizationToggled(v) => v.serialize(serializer),
            Self::SessionCustomizationUpdated(v) => v.serialize(serializer),
            Self::SessionCustomizationRemoved(v) => v.serialize(serializer),
            Self::SessionMcpServerStateChanged(v) => v.serialize(serializer),
            Self::SessionMcpServerStartRequested(v) => v.serialize(serializer),
            Self::SessionMcpServerStopRequested(v) => v.serialize(serializer),
            Self::SessionMcpServerBackgroundRequested(v) => v.serialize(serializer),
            Self::SessionConfigChanged(v) => v.serialize(serializer),
            Self::SessionMetaChanged(v) => v.serialize(serializer),
            Self::ChangesetStatusChanged(v) => v.serialize(serializer),
            Self::ChangesetFileSet(v) => v.serialize(serializer),
            Self::ChangesetFileRemoved(v) => v.serialize(serializer),
            Self::ChangesetFilesReviewChanged(v) => v.serialize(serializer),
            Self::ChangesetContentChanged(v) => v.serialize(serializer),
            Self::ChangesetOperationsChanged(v) => v.serialize(serializer),
            Self::ChangesetOperationStatusChanged(v) => v.serialize(serializer),
            Self::ChangesetCleared(v) => v.serialize(serializer),
            Self::AnnotationsSet(v) => v.serialize(serializer),
            Self::AnnotationsUpdated(v) => v.serialize(serializer),
            Self::AnnotationsRemoved(v) => v.serialize(serializer),
            Self::AnnotationsEntrySet(v) => v.serialize(serializer),
            Self::AnnotationsEntryRemoved(v) => v.serialize(serializer),
            Self::RootTerminalsChanged(v) => v.serialize(serializer),
            Self::TerminalData(v) => v.serialize(serializer),
            Self::TerminalInput(v) => v.serialize(serializer),
            Self::TerminalResized(v) => v.serialize(serializer),
            Self::TerminalClaimed(v) => v.serialize(serializer),
            Self::TerminalTitleChanged(v) => v.serialize(serializer),
            Self::TerminalCwdChanged(v) => v.serialize(serializer),
            Self::TerminalExited(v) => v.serialize(serializer),
            Self::TerminalCleared(v) => v.serialize(serializer),
            Self::TerminalCommandDetectionAvailable(v) => v.serialize(serializer),
            Self::TerminalCommandExecuted(v) => v.serialize(serializer),
            Self::TerminalCommandFinished(v) => v.serialize(serializer),
            Self::ResourceWatchChanged(v) => v.serialize(serializer),
            Self::AutomationCreateRequested(v) => v.serialize(serializer),
            Self::AutomationUpdateRequested(v) => v.serialize(serializer),
            Self::AutomationSet(v) => v.serialize(serializer),
            Self::AutomationRemoved(v) => v.serialize(serializer),
            Self::AutomationRunLifecycleChanged(v) => v.serialize(serializer),
            Self::AutomationRunSessionSet(v) => v.serialize(serializer),
            Self::AutomationRunSessionRemoved(v) => v.serialize(serializer),
            Self::AutomationRunPrimarySessionChanged(v) => v.serialize(serializer),
            Self::AutomationRunCancelRequested(v) => v.serialize(serializer),
            Self::Unknown(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for StateAction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(de::Error::custom)
    }
}

/// Port of `ahptypes.ChatTurnResumeAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatTurnResumeAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
}

/// Port of `ahptypes.ChatQueuedMessagesReorderedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatQueuedMessagesReorderedAction {
    pub r#type: ActionType,
    pub order: Vec<String>,
}

/// Port of `ahptypes.AnnotationsRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationsRemovedAction {
    pub r#type: ActionType,
    #[serde(rename = "annotationId")]
    pub annotation_id: String,
}

/// Port of `ahptypes.SessionChangesetsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionChangesetsChangedAction {
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<Changeset>,
}

/// Port of `ahptypes.AutomationRunCancelRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunCancelRequestedAction {
    pub r#type: ActionType,
}

/// Port of `ahptypes.ResourceWatchChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceWatchChangedAction {
    pub r#type: ActionType,
    pub changes: serde_json::Value,
}

/// Port of `ahptypes.AnnotationsEntrySetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationsEntrySetAction {
    pub r#type: ActionType,
    #[serde(rename = "annotationId")]
    pub annotation_id: String,
    pub entry: AnnotationEntry,
}

/// Port of `ahptypes.ChatTurnCancelledAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatTurnCancelledAction {
    pub r#type: ActionType,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    pub duration: i64,
    #[serde(rename = "_meta", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SessionIsReadChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionIsReadChangedAction {
    pub r#type: ActionType,
    #[serde(rename = "isRead")]
    pub is_read: bool,
}

/// Port of `ahptypes.TerminalClearedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalClearedAction {
    pub r#type: ActionType,
}

/// Port of `ahptypes.SessionReadyAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionReadyAction {
    pub r#type: ActionType,
}

/// Port of `ahptypes.ChatMovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMovedAction {
    pub r#type: ActionType,
    pub session: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<SessionConfigSchema>,
}

/// Port of `ahptypes.AnnotationsEntryRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationsEntryRemovedAction {
    pub r#type: ActionType,
    #[serde(rename = "annotationId")]
    pub annotation_id: String,
    #[serde(rename = "entryId")]
    pub entry_id: String,
}

/// Port of `ahptypes.ActionType` (`actions.generated.go`): wire string enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActionType {
    #[serde(rename = "changeset/operationStatusChanged")]
    ChangesetOperationStatusChanged,
    #[serde(rename = "automationRun/lifecycleChanged")]
    AutomationRunLifecycleChanged,
    #[serde(rename = "terminal/commandFinished")]
    TerminalCommandFinished,
    #[serde(rename = "chat/backgroundWorkRemoved")]
    ChatBackgroundWorkRemoved,
    #[serde(rename = "chat/workingDirectoryRemoved")]
    ChatWorkingDirectoryRemoved,
    #[serde(rename = "chat/toolCallAuthResolved")]
    ChatToolCallAuthResolved,
    #[serde(rename = "root/agentsChanged")]
    RootAgentsChanged,
    #[serde(rename = "automationRun/cancelRequested")]
    AutomationRunCancelRequested,
    #[serde(rename = "session/serverToolsChanged")]
    SessionServerToolsChanged,
    #[serde(rename = "terminal/data")]
    TerminalData,
    #[serde(rename = "session/isArchivedChanged")]
    SessionIsArchivedChanged,
    #[serde(rename = "changeset/statusChanged")]
    ChangesetStatusChanged,
    #[serde(rename = "chat/inputAnswerChanged")]
    ChatInputAnswerChanged,
    #[serde(rename = "session/activityChanged")]
    SessionActivityChanged,
    #[serde(rename = "changeset/operationsChanged")]
    ChangesetOperationsChanged,
    #[serde(rename = "session/mcpServerBackgroundRequested")]
    SessionMcpServerBackgroundRequested,
    #[serde(rename = "chat/isReadChanged")]
    ChatIsReadChanged,
    #[serde(rename = "session/mcpServerStopRequested")]
    SessionMcpServerStopRequested,
    #[serde(rename = "session/configChanged")]
    SessionConfigChanged,
    #[serde(rename = "chat/configChanged")]
    ChatConfigChanged,
    #[serde(rename = "terminal/cwdChanged")]
    TerminalCwdChanged,
    #[serde(rename = "chat/workingDirectorySet")]
    ChatWorkingDirectorySet,
    #[serde(rename = "session/creationFailed")]
    SessionCreationFailed,
    #[serde(rename = "chat/draftChanged")]
    ChatDraftChanged,
    #[serde(rename = "automation/removed")]
    AutomationRemoved,
    #[serde(rename = "session/chatsReordered")]
    SessionChatsReordered,
    #[serde(rename = "automationRun/sessionSet")]
    AutomationRunSessionSet,
    #[serde(rename = "terminal/resized")]
    TerminalResized,
    #[serde(rename = "session/workingDirectoryRemoved")]
    SessionWorkingDirectoryRemoved,
    #[serde(rename = "automation/createRequested")]
    AutomationCreateRequested,
    #[serde(rename = "chat/turnComplete")]
    ChatTurnComplete,
    #[serde(rename = "changeset/fileRemoved")]
    ChangesetFileRemoved,
    #[serde(rename = "chat/delta")]
    ChatDelta,
    #[serde(rename = "chat/inputCompleted")]
    ChatInputCompleted,
    #[serde(rename = "annotations/entryRemoved")]
    AnnotationsEntryRemoved,
    #[serde(rename = "session/customizationUpdated")]
    SessionCustomizationUpdated,
    #[serde(rename = "terminal/claimed")]
    TerminalClaimed,
    #[serde(rename = "chat/toolCallReady")]
    ChatToolCallReady,
    #[serde(rename = "session/isReadChanged")]
    SessionIsReadChanged,
    #[serde(rename = "session/workingDirectoryReplaced")]
    SessionWorkingDirectoryReplaced,
    #[serde(rename = "chat/backgroundWorkSet")]
    ChatBackgroundWorkSet,
    #[serde(rename = "chat/truncated")]
    ChatTruncated,
    #[serde(rename = "session/mcpServerStateChanged")]
    SessionMcpServerStateChanged,
    #[serde(rename = "chat/changesetsChanged")]
    ChatChangesetsChanged,
    #[serde(rename = "session/chatRemoved")]
    SessionChatRemoved,
    #[serde(rename = "chat/moved")]
    ChatMoved,
    #[serde(rename = "terminal/commandDetectionAvailable")]
    TerminalCommandDetectionAvailable,
    #[serde(rename = "chat/reasoning")]
    ChatReasoning,
    #[serde(rename = "chat/toolCallStart")]
    ChatToolCallStart,
    #[serde(rename = "session/activeClientRemoved")]
    SessionActiveClientRemoved,
    #[serde(rename = "chat/pendingMessageRemoved")]
    ChatPendingMessageRemoved,
    #[serde(rename = "chat/activityChanged")]
    ChatActivityChanged,
    #[serde(rename = "chat/turnStarted")]
    ChatTurnStarted,
    #[serde(rename = "chat/toolCallDelta")]
    ChatToolCallDelta,
    #[serde(rename = "changeset/filesReviewChanged")]
    ChangesetFilesReviewChanged,
    #[serde(rename = "session/chatAdded")]
    SessionChatAdded,
    #[serde(rename = "chat/turnResume")]
    ChatTurnResume,
    #[serde(rename = "canvas/stateChanged")]
    CanvasStateChanged,
    #[serde(rename = "chat/toolCallComplete")]
    ChatToolCallComplete,
    #[serde(rename = "session/customizationToggled")]
    SessionCustomizationToggled,
    #[serde(rename = "chat/isArchivedChanged")]
    ChatIsArchivedChanged,
    #[serde(rename = "session/chatUpdated")]
    SessionChatUpdated,
    #[serde(rename = "annotations/removed")]
    AnnotationsRemoved,
    #[serde(rename = "chat/toolCallConfirmed")]
    ChatToolCallConfirmed,
    #[serde(rename = "chat/responsePart")]
    ChatResponsePart,
    #[serde(rename = "chat/movableChanged")]
    ChatMovableChanged,
    #[serde(rename = "chat/turnCancelled")]
    ChatTurnCancelled,
    #[serde(rename = "resourceWatch/changed")]
    ResourceWatchChanged,
    #[serde(rename = "changeset/cleared")]
    ChangesetCleared,
    #[serde(rename = "session/defaultChatChanged")]
    SessionDefaultChatChanged,
    #[serde(rename = "terminal/commandExecuted")]
    TerminalCommandExecuted,
    #[serde(rename = "annotations/set")]
    AnnotationsSet,
    #[serde(rename = "session/customizationRemoved")]
    SessionCustomizationRemoved,
    #[serde(rename = "chat/pendingMessageSet")]
    ChatPendingMessageSet,
    #[serde(rename = "terminal/exited")]
    TerminalExited,
    #[serde(rename = "session/workingDirectorySet")]
    SessionWorkingDirectorySet,
    #[serde(rename = "automation/set")]
    AutomationSet,
    #[serde(rename = "terminal/cleared")]
    TerminalCleared,
    #[serde(rename = "changeset/fileSet")]
    ChangesetFileSet,
    #[serde(rename = "root/terminalsChanged")]
    RootTerminalsChanged,
    #[serde(rename = "root/configChanged")]
    RootConfigChanged,
    #[serde(rename = "session/mcpServerStartRequested")]
    SessionMcpServerStartRequested,
    #[serde(rename = "changeset/contentChanged")]
    ChangesetContentChanged,
    #[serde(rename = "root/activeSessionsChanged")]
    RootActiveSessionsChanged,
    #[serde(rename = "chat/canvasesChanged")]
    ChatCanvasesChanged,
    #[serde(rename = "automationRun/primarySessionChanged")]
    AutomationRunPrimarySessionChanged,
    #[serde(rename = "chat/error")]
    ChatError,
    #[serde(rename = "chat/usage")]
    ChatUsage,
    #[serde(rename = "session/customizationsChanged")]
    SessionCustomizationsChanged,
    #[serde(rename = "chat/queuedMessagesReordered")]
    ChatQueuedMessagesReordered,
    #[serde(rename = "annotations/entrySet")]
    AnnotationsEntrySet,
    #[serde(rename = "terminal/titleChanged")]
    TerminalTitleChanged,
    #[serde(rename = "session/titleChanged")]
    SessionTitleChanged,
    #[serde(rename = "chat/toolCallContentChanged")]
    ChatToolCallContentChanged,
    #[serde(rename = "chat/turnsLoaded")]
    ChatTurnsLoaded,
    #[serde(rename = "automation/updateRequested")]
    AutomationUpdateRequested,
    #[serde(rename = "session/ready")]
    SessionReady,
    #[serde(rename = "terminal/input")]
    TerminalInput,
    #[serde(rename = "chat/toolCallResultConfirmed")]
    ChatToolCallResultConfirmed,
    #[serde(rename = "chat/inputRequested")]
    ChatInputRequested,
    #[serde(rename = "session/inputNeededRemoved")]
    SessionInputNeededRemoved,
    #[serde(rename = "session/metaChanged")]
    SessionMetaChanged,
    #[serde(rename = "chat/toolCallAuthRequired")]
    ChatToolCallAuthRequired,
    #[serde(rename = "session/activeClientSet")]
    SessionActiveClientSet,
    #[serde(rename = "automationRun/sessionRemoved")]
    AutomationRunSessionRemoved,
    #[serde(rename = "annotations/updated")]
    AnnotationsUpdated,
    #[serde(rename = "session/inputNeededSet")]
    SessionInputNeededSet,
    #[serde(rename = "session/changesetsChanged")]
    SessionChangesetsChanged,
}

impl ActionType {
    /// Go `ActionTypeChangesetOperationStatusChanged`.
    pub const CHANGESET_OPERATION_STATUS_CHANGED: Self = Self::ChangesetOperationStatusChanged;
    /// Go `ActionTypeAutomationRunLifecycleChanged`.
    pub const AUTOMATION_RUN_LIFECYCLE_CHANGED: Self = Self::AutomationRunLifecycleChanged;
    /// Go `ActionTypeTerminalCommandFinished`.
    pub const TERMINAL_COMMAND_FINISHED: Self = Self::TerminalCommandFinished;
    /// Go `ActionTypeChatBackgroundWorkRemoved`.
    pub const CHAT_BACKGROUND_WORK_REMOVED: Self = Self::ChatBackgroundWorkRemoved;
    /// Go `ActionTypeChatWorkingDirectoryRemoved`.
    pub const CHAT_WORKING_DIRECTORY_REMOVED: Self = Self::ChatWorkingDirectoryRemoved;
    /// Go `ActionTypeChatToolCallAuthResolved`.
    pub const CHAT_TOOL_CALL_AUTH_RESOLVED: Self = Self::ChatToolCallAuthResolved;
    /// Go `ActionTypeRootAgentsChanged`.
    pub const ROOT_AGENTS_CHANGED: Self = Self::RootAgentsChanged;
    /// Go `ActionTypeAutomationRunCancelRequested`.
    pub const AUTOMATION_RUN_CANCEL_REQUESTED: Self = Self::AutomationRunCancelRequested;
    /// Go `ActionTypeSessionServerToolsChanged`.
    pub const SESSION_SERVER_TOOLS_CHANGED: Self = Self::SessionServerToolsChanged;
    /// Go `ActionTypeTerminalData`.
    pub const TERMINAL_DATA: Self = Self::TerminalData;
    /// Go `ActionTypeSessionIsArchivedChanged`.
    pub const SESSION_IS_ARCHIVED_CHANGED: Self = Self::SessionIsArchivedChanged;
    /// Go `ActionTypeChangesetStatusChanged`.
    pub const CHANGESET_STATUS_CHANGED: Self = Self::ChangesetStatusChanged;
    /// Go `ActionTypeChatInputAnswerChanged`.
    pub const CHAT_INPUT_ANSWER_CHANGED: Self = Self::ChatInputAnswerChanged;
    /// Go `ActionTypeSessionActivityChanged`.
    pub const SESSION_ACTIVITY_CHANGED: Self = Self::SessionActivityChanged;
    /// Go `ActionTypeChangesetOperationsChanged`.
    pub const CHANGESET_OPERATIONS_CHANGED: Self = Self::ChangesetOperationsChanged;
    /// Go `ActionTypeSessionMcpServerBackgroundRequested`.
    pub const SESSION_MCP_SERVER_BACKGROUND_REQUESTED: Self = Self::SessionMcpServerBackgroundRequested;
    /// Go `ActionTypeChatIsReadChanged`.
    pub const CHAT_IS_READ_CHANGED: Self = Self::ChatIsReadChanged;
    /// Go `ActionTypeSessionMcpServerStopRequested`.
    pub const SESSION_MCP_SERVER_STOP_REQUESTED: Self = Self::SessionMcpServerStopRequested;
    /// Go `ActionTypeSessionConfigChanged`.
    pub const SESSION_CONFIG_CHANGED: Self = Self::SessionConfigChanged;
    /// Go `ActionTypeChatConfigChanged`.
    pub const CHAT_CONFIG_CHANGED: Self = Self::ChatConfigChanged;
    /// Go `ActionTypeTerminalCwdChanged`.
    pub const TERMINAL_CWD_CHANGED: Self = Self::TerminalCwdChanged;
    /// Go `ActionTypeChatWorkingDirectorySet`.
    pub const CHAT_WORKING_DIRECTORY_SET: Self = Self::ChatWorkingDirectorySet;
    /// Go `ActionTypeSessionCreationFailed`.
    pub const SESSION_CREATION_FAILED: Self = Self::SessionCreationFailed;
    /// Go `ActionTypeChatDraftChanged`.
    pub const CHAT_DRAFT_CHANGED: Self = Self::ChatDraftChanged;
    /// Go `ActionTypeAutomationRemoved`.
    pub const AUTOMATION_REMOVED: Self = Self::AutomationRemoved;
    /// Go `ActionTypeSessionChatsReordered`.
    pub const SESSION_CHATS_REORDERED: Self = Self::SessionChatsReordered;
    /// Go `ActionTypeAutomationRunSessionSet`.
    pub const AUTOMATION_RUN_SESSION_SET: Self = Self::AutomationRunSessionSet;
    /// Go `ActionTypeTerminalResized`.
    pub const TERMINAL_RESIZED: Self = Self::TerminalResized;
    /// Go `ActionTypeSessionWorkingDirectoryRemoved`.
    pub const SESSION_WORKING_DIRECTORY_REMOVED: Self = Self::SessionWorkingDirectoryRemoved;
    /// Go `ActionTypeAutomationCreateRequested`.
    pub const AUTOMATION_CREATE_REQUESTED: Self = Self::AutomationCreateRequested;
    /// Go `ActionTypeChatTurnComplete`.
    pub const CHAT_TURN_COMPLETE: Self = Self::ChatTurnComplete;
    /// Go `ActionTypeChangesetFileRemoved`.
    pub const CHANGESET_FILE_REMOVED: Self = Self::ChangesetFileRemoved;
    /// Go `ActionTypeChatDelta`.
    pub const CHAT_DELTA: Self = Self::ChatDelta;
    /// Go `ActionTypeChatInputCompleted`.
    pub const CHAT_INPUT_COMPLETED: Self = Self::ChatInputCompleted;
    /// Go `ActionTypeAnnotationsEntryRemoved`.
    pub const ANNOTATIONS_ENTRY_REMOVED: Self = Self::AnnotationsEntryRemoved;
    /// Go `ActionTypeSessionCustomizationUpdated`.
    pub const SESSION_CUSTOMIZATION_UPDATED: Self = Self::SessionCustomizationUpdated;
    /// Go `ActionTypeTerminalClaimed`.
    pub const TERMINAL_CLAIMED: Self = Self::TerminalClaimed;
    /// Go `ActionTypeChatToolCallReady`.
    pub const CHAT_TOOL_CALL_READY: Self = Self::ChatToolCallReady;
    /// Go `ActionTypeSessionIsReadChanged`.
    pub const SESSION_IS_READ_CHANGED: Self = Self::SessionIsReadChanged;
    /// Go `ActionTypeSessionWorkingDirectoryReplaced`.
    pub const SESSION_WORKING_DIRECTORY_REPLACED: Self = Self::SessionWorkingDirectoryReplaced;
    /// Go `ActionTypeChatBackgroundWorkSet`.
    pub const CHAT_BACKGROUND_WORK_SET: Self = Self::ChatBackgroundWorkSet;
    /// Go `ActionTypeChatTruncated`.
    pub const CHAT_TRUNCATED: Self = Self::ChatTruncated;
    /// Go `ActionTypeSessionMcpServerStateChanged`.
    pub const SESSION_MCP_SERVER_STATE_CHANGED: Self = Self::SessionMcpServerStateChanged;
    /// Go `ActionTypeChatChangesetsChanged`.
    pub const CHAT_CHANGESETS_CHANGED: Self = Self::ChatChangesetsChanged;
    /// Go `ActionTypeSessionChatRemoved`.
    pub const SESSION_CHAT_REMOVED: Self = Self::SessionChatRemoved;
    /// Go `ActionTypeChatMoved`.
    pub const CHAT_MOVED: Self = Self::ChatMoved;
    /// Go `ActionTypeTerminalCommandDetectionAvailable`.
    pub const TERMINAL_COMMAND_DETECTION_AVAILABLE: Self = Self::TerminalCommandDetectionAvailable;
    /// Go `ActionTypeChatReasoning`.
    pub const CHAT_REASONING: Self = Self::ChatReasoning;
    /// Go `ActionTypeChatToolCallStart`.
    pub const CHAT_TOOL_CALL_START: Self = Self::ChatToolCallStart;
    /// Go `ActionTypeSessionActiveClientRemoved`.
    pub const SESSION_ACTIVE_CLIENT_REMOVED: Self = Self::SessionActiveClientRemoved;
    /// Go `ActionTypeChatPendingMessageRemoved`.
    pub const CHAT_PENDING_MESSAGE_REMOVED: Self = Self::ChatPendingMessageRemoved;
    /// Go `ActionTypeChatActivityChanged`.
    pub const CHAT_ACTIVITY_CHANGED: Self = Self::ChatActivityChanged;
    /// Go `ActionTypeChatTurnStarted`.
    pub const CHAT_TURN_STARTED: Self = Self::ChatTurnStarted;
    /// Go `ActionTypeChatToolCallDelta`.
    pub const CHAT_TOOL_CALL_DELTA: Self = Self::ChatToolCallDelta;
    /// Go `ActionTypeChangesetFilesReviewChanged`.
    pub const CHANGESET_FILES_REVIEW_CHANGED: Self = Self::ChangesetFilesReviewChanged;
    /// Go `ActionTypeSessionChatAdded`.
    pub const SESSION_CHAT_ADDED: Self = Self::SessionChatAdded;
    /// Go `ActionTypeChatTurnResume`.
    pub const CHAT_TURN_RESUME: Self = Self::ChatTurnResume;
    /// Go `ActionTypeCanvasStateChanged`.
    pub const CANVAS_STATE_CHANGED: Self = Self::CanvasStateChanged;
    /// Go `ActionTypeChatToolCallComplete`.
    pub const CHAT_TOOL_CALL_COMPLETE: Self = Self::ChatToolCallComplete;
    /// Go `ActionTypeSessionCustomizationToggled`.
    pub const SESSION_CUSTOMIZATION_TOGGLED: Self = Self::SessionCustomizationToggled;
    /// Go `ActionTypeChatIsArchivedChanged`.
    pub const CHAT_IS_ARCHIVED_CHANGED: Self = Self::ChatIsArchivedChanged;
    /// Go `ActionTypeSessionChatUpdated`.
    pub const SESSION_CHAT_UPDATED: Self = Self::SessionChatUpdated;
    /// Go `ActionTypeAnnotationsRemoved`.
    pub const ANNOTATIONS_REMOVED: Self = Self::AnnotationsRemoved;
    /// Go `ActionTypeChatToolCallConfirmed`.
    pub const CHAT_TOOL_CALL_CONFIRMED: Self = Self::ChatToolCallConfirmed;
    /// Go `ActionTypeChatResponsePart`.
    pub const CHAT_RESPONSE_PART: Self = Self::ChatResponsePart;
    /// Go `ActionTypeChatMovableChanged`.
    pub const CHAT_MOVABLE_CHANGED: Self = Self::ChatMovableChanged;
    /// Go `ActionTypeChatTurnCancelled`.
    pub const CHAT_TURN_CANCELLED: Self = Self::ChatTurnCancelled;
    /// Go `ActionTypeResourceWatchChanged`.
    pub const RESOURCE_WATCH_CHANGED: Self = Self::ResourceWatchChanged;
    /// Go `ActionTypeChangesetCleared`.
    pub const CHANGESET_CLEARED: Self = Self::ChangesetCleared;
    /// Go `ActionTypeSessionDefaultChatChanged`.
    pub const SESSION_DEFAULT_CHAT_CHANGED: Self = Self::SessionDefaultChatChanged;
    /// Go `ActionTypeTerminalCommandExecuted`.
    pub const TERMINAL_COMMAND_EXECUTED: Self = Self::TerminalCommandExecuted;
    /// Go `ActionTypeAnnotationsSet`.
    pub const ANNOTATIONS_SET: Self = Self::AnnotationsSet;
    /// Go `ActionTypeSessionCustomizationRemoved`.
    pub const SESSION_CUSTOMIZATION_REMOVED: Self = Self::SessionCustomizationRemoved;
    /// Go `ActionTypeChatPendingMessageSet`.
    pub const CHAT_PENDING_MESSAGE_SET: Self = Self::ChatPendingMessageSet;
    /// Go `ActionTypeTerminalExited`.
    pub const TERMINAL_EXITED: Self = Self::TerminalExited;
    /// Go `ActionTypeSessionWorkingDirectorySet`.
    pub const SESSION_WORKING_DIRECTORY_SET: Self = Self::SessionWorkingDirectorySet;
    /// Go `ActionTypeAutomationSet`.
    pub const AUTOMATION_SET: Self = Self::AutomationSet;
    /// Go `ActionTypeTerminalCleared`.
    pub const TERMINAL_CLEARED: Self = Self::TerminalCleared;
    /// Go `ActionTypeChangesetFileSet`.
    pub const CHANGESET_FILE_SET: Self = Self::ChangesetFileSet;
    /// Go `ActionTypeRootTerminalsChanged`.
    pub const ROOT_TERMINALS_CHANGED: Self = Self::RootTerminalsChanged;
    /// Go `ActionTypeRootConfigChanged`.
    pub const ROOT_CONFIG_CHANGED: Self = Self::RootConfigChanged;
    /// Go `ActionTypeSessionMcpServerStartRequested`.
    pub const SESSION_MCP_SERVER_START_REQUESTED: Self = Self::SessionMcpServerStartRequested;
    /// Go `ActionTypeChangesetContentChanged`.
    pub const CHANGESET_CONTENT_CHANGED: Self = Self::ChangesetContentChanged;
    /// Go `ActionTypeRootActiveSessionsChanged`.
    pub const ROOT_ACTIVE_SESSIONS_CHANGED: Self = Self::RootActiveSessionsChanged;
    /// Go `ActionTypeChatCanvasesChanged`.
    pub const CHAT_CANVASES_CHANGED: Self = Self::ChatCanvasesChanged;
    /// Go `ActionTypeAutomationRunPrimarySessionChanged`.
    pub const AUTOMATION_RUN_PRIMARY_SESSION_CHANGED: Self = Self::AutomationRunPrimarySessionChanged;
    /// Go `ActionTypeChatError`.
    pub const CHAT_ERROR: Self = Self::ChatError;
    /// Go `ActionTypeChatUsage`.
    pub const CHAT_USAGE: Self = Self::ChatUsage;
    /// Go `ActionTypeSessionCustomizationsChanged`.
    pub const SESSION_CUSTOMIZATIONS_CHANGED: Self = Self::SessionCustomizationsChanged;
    /// Go `ActionTypeChatQueuedMessagesReordered`.
    pub const CHAT_QUEUED_MESSAGES_REORDERED: Self = Self::ChatQueuedMessagesReordered;
    /// Go `ActionTypeAnnotationsEntrySet`.
    pub const ANNOTATIONS_ENTRY_SET: Self = Self::AnnotationsEntrySet;
    /// Go `ActionTypeTerminalTitleChanged`.
    pub const TERMINAL_TITLE_CHANGED: Self = Self::TerminalTitleChanged;
    /// Go `ActionTypeSessionTitleChanged`.
    pub const SESSION_TITLE_CHANGED: Self = Self::SessionTitleChanged;
    /// Go `ActionTypeChatToolCallContentChanged`.
    pub const CHAT_TOOL_CALL_CONTENT_CHANGED: Self = Self::ChatToolCallContentChanged;
    /// Go `ActionTypeChatTurnsLoaded`.
    pub const CHAT_TURNS_LOADED: Self = Self::ChatTurnsLoaded;
    /// Go `ActionTypeAutomationUpdateRequested`.
    pub const AUTOMATION_UPDATE_REQUESTED: Self = Self::AutomationUpdateRequested;
    /// Go `ActionTypeSessionReady`.
    pub const SESSION_READY: Self = Self::SessionReady;
    /// Go `ActionTypeTerminalInput`.
    pub const TERMINAL_INPUT: Self = Self::TerminalInput;
    /// Go `ActionTypeChatToolCallResultConfirmed`.
    pub const CHAT_TOOL_CALL_RESULT_CONFIRMED: Self = Self::ChatToolCallResultConfirmed;
    /// Go `ActionTypeChatInputRequested`.
    pub const CHAT_INPUT_REQUESTED: Self = Self::ChatInputRequested;
    /// Go `ActionTypeSessionInputNeededRemoved`.
    pub const SESSION_INPUT_NEEDED_REMOVED: Self = Self::SessionInputNeededRemoved;
    /// Go `ActionTypeSessionMetaChanged`.
    pub const SESSION_META_CHANGED: Self = Self::SessionMetaChanged;
    /// Go `ActionTypeChatToolCallAuthRequired`.
    pub const CHAT_TOOL_CALL_AUTH_REQUIRED: Self = Self::ChatToolCallAuthRequired;
    /// Go `ActionTypeSessionActiveClientSet`.
    pub const SESSION_ACTIVE_CLIENT_SET: Self = Self::SessionActiveClientSet;
    /// Go `ActionTypeAutomationRunSessionRemoved`.
    pub const AUTOMATION_RUN_SESSION_REMOVED: Self = Self::AutomationRunSessionRemoved;
    /// Go `ActionTypeAnnotationsUpdated`.
    pub const ANNOTATIONS_UPDATED: Self = Self::AnnotationsUpdated;
    /// Go `ActionTypeSessionInputNeededSet`.
    pub const SESSION_INPUT_NEEDED_SET: Self = Self::SessionInputNeededSet;
    /// Go `ActionTypeSessionChangesetsChanged`.
    pub const SESSION_CHANGESETS_CHANGED: Self = Self::SessionChangesetsChanged;
}
