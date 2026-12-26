// Generated from `agent-host-protocol` go client v1.1.0 `ahptypes` — do not hand-edit.
// Only the symbols `pkg/ahphost` references (transitive closure) are emitted.
// See docs/port/serve-ahphost.md for the port ledger.

use std::collections::BTreeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
// Sibling wire types live in other generated modules (and `common`);
// `types/mod.rs` re-exports them all.
use super::*;

/// Port of `ahptypes.ActionEnvelope` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ActionEnvelope {
    #[serde(default)]
    pub channel: URI,
    #[serde(default)]
    pub action: StateAction,
    #[serde(default, rename = "serverSeq")]
    pub server_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ActionOrigin>,
    #[serde(default, rename = "rejectionReason", skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
}

/// Port of `ahptypes.ActionOrigin` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ActionOrigin {
    #[serde(default, rename = "clientId")]
    pub client_id: String,
    #[serde(default, rename = "clientSeq")]
    pub client_seq: i64,
}

/// Port of `ahptypes.AnnotationsEntryRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationsEntryRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "annotationId")]
    pub annotation_id: String,
    #[serde(default, rename = "entryId")]
    pub entry_id: String,
}

/// Port of `ahptypes.AnnotationsEntrySetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationsEntrySetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "annotationId")]
    pub annotation_id: String,
    #[serde(default)]
    pub entry: AnnotationEntry,
}

/// Port of `ahptypes.AnnotationsRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationsRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "annotationId")]
    pub annotation_id: String,
}

/// Port of `ahptypes.AnnotationsSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationsSetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub annotation: Annotation,
}

/// Port of `ahptypes.AnnotationsUpdatedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AnnotationsUpdatedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "annotationId")]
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

/// Port of `ahptypes.AutomationCreateRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationCreateRequestedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub definition: AutomationDefinition,
}

/// Port of `ahptypes.AutomationRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub resource: URI,
}

/// Port of `ahptypes.AutomationRunCancelRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunCancelRequestedAction {
    #[serde(default)]
    pub r#type: ActionType,
}

/// Port of `ahptypes.AutomationRunLifecycleChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunLifecycleChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub lifecycle: AutomationRunLifecycle,
}

/// Port of `ahptypes.AutomationRunPrimarySessionChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunPrimarySessionChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "primarySession", skip_serializing_if = "Option::is_none")]
    pub primary_session: Option<URI>,
}

/// Port of `ahptypes.AutomationRunSessionRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunSessionRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub session: URI,
}

/// Port of `ahptypes.AutomationRunSessionSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationRunSessionSetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub session: URI,
}

/// Port of `ahptypes.AutomationSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationSetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub automation: AutomationEntry,
}

/// Port of `ahptypes.AutomationUpdateRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutomationUpdateRequestedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub resource: URI,
    #[serde(default)]
    pub changes: AutomationDefinitionPatch,
}

/// Port of `ahptypes.CanvasStateChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CanvasStateChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub canvas: CanvasState,
}

/// Port of `ahptypes.ChangesetClearedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetClearedAction {
    #[serde(default)]
    pub r#type: ActionType,
}

/// Port of `ahptypes.ChangesetContentChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetContentChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub files: Vec<ChangesetFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<ChangesetOperation>,
}

/// Port of `ahptypes.ChangesetFileRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetFileRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "fileId")]
    pub file_id: String,
}

/// Port of `ahptypes.ChangesetFileSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetFileSetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub file: ChangesetFile,
}

/// Port of `ahptypes.ChangesetFilesReviewChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetFilesReviewChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub reviewed: bool,
}

/// Port of `ahptypes.ChangesetOperationStatusChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetOperationStatusChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "operationId")]
    pub operation_id: String,
    #[serde(default)]
    pub status: ChangesetOperationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

/// Port of `ahptypes.ChangesetOperationsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetOperationsChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<ChangesetOperation>,
}

/// Port of `ahptypes.ChangesetStatusChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChangesetStatusChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub status: ChangesetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

/// Port of `ahptypes.ChatActivityChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatActivityChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
}

/// Port of `ahptypes.ChatBackgroundWorkRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatBackgroundWorkRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub id: String,
}

/// Port of `ahptypes.ChatBackgroundWorkSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatBackgroundWorkSetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub work: BackgroundWork,
}

/// Port of `ahptypes.ChatCanvasesChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatCanvasesChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvases: Vec<CanvasReference>,
}

/// Port of `ahptypes.ChatChangesetsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatChangesetsChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<Changeset>,
}

/// Port of `ahptypes.ChatConfigChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatConfigChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<bool>,
}

/// Port of `ahptypes.ChatDeltaAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatDeltaAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "partId")]
    pub part_id: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatDraftChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatDraftChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Message>,
}

/// Port of `ahptypes.ChatErrorAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatErrorAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub part: ErrorResponsePart,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatInputAnswerChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputAnswerChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "requestId")]
    pub request_id: String,
    #[serde(default, rename = "questionId")]
    pub question_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<ChatInputAnswer>,
}

/// Port of `ahptypes.ChatInputCompletedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputCompletedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "requestId")]
    pub request_id: String,
    #[serde(default)]
    pub response: ChatInputResponseKind,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, ChatInputAnswer>,
}

/// Port of `ahptypes.ChatInputRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatInputRequestedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub request: ChatInputRequest,
}

/// Port of `ahptypes.ChatIsArchivedChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatIsArchivedChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "isArchived")]
    pub is_archived: bool,
}

/// Port of `ahptypes.ChatIsReadChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatIsReadChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "isRead")]
    pub is_read: bool,
}

/// Port of `ahptypes.ChatMovableChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatMovableChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub movable: bool,
}

/// Port of `ahptypes.ChatMovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatMovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub session: URI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<SessionConfigSchema>,
}

/// Port of `ahptypes.ChatPendingMessageRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatPendingMessageRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub kind: PendingMessageKind,
    #[serde(default)]
    pub id: String,
}

/// Port of `ahptypes.ChatPendingMessageSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatPendingMessageSetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub kind: PendingMessageKind,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub message: Message,
}

/// Port of `ahptypes.ChatQueuedMessagesReorderedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatQueuedMessagesReorderedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub order: Vec<String>,
}

/// Port of `ahptypes.ChatReasoningAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatReasoningAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "partId")]
    pub part_id: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, rename = "startedAt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatResponsePartAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatResponsePartAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default)]
    pub part: ResponsePart,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatToolCallAuthRequiredAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallAuthRequiredAction {
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub auth: McpAuthRequirement,
}

/// Port of `ahptypes.ChatToolCallAuthResolvedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallAuthResolvedAction {
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: ActionType,
}

/// Port of `ahptypes.ChatToolCallCompleteAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallCompleteAction {
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub result: ToolCallResult,
    #[serde(default, rename = "requiresResultConfirmation", skip_serializing_if = "Option::is_none")]
    pub requires_result_confirmation: Option<bool>,
}

/// Port of `ahptypes.ChatToolCallConfirmedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallConfirmedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub approved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<ToolCallConfirmationReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ToolCallCancellationReason>,
    #[serde(default, rename = "editedToolInput", skip_serializing_if = "Option::is_none")]
    pub edited_tool_input: Option<String>,
    #[serde(default, rename = "userSuggestion", skip_serializing_if = "Option::is_none")]
    pub user_suggestion: Option<Message>,
    #[serde(default, rename = "reasonMessage", skip_serializing_if = "Option::is_none")]
    pub reason_message: Option<StringOrMarkdown>,
    #[serde(default, rename = "selectedOptionId", skip_serializing_if = "Option::is_none")]
    pub selected_option_id: Option<String>,
}

/// Port of `ahptypes.ChatToolCallContentChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallContentChangedAction {
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub content: Vec<ToolResultContent>,
}

/// Port of `ahptypes.ChatToolCallDeltaAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallDeltaAction {
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, rename = "invocationMessage", skip_serializing_if = "Option::is_none")]
    pub invocation_message: Option<StringOrMarkdown>,
}

/// Port of `ahptypes.ChatToolCallReadyAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallReadyAction {
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, rename = "invocationMessage")]
    pub invocation_message: StringOrMarkdown,
    #[serde(default, rename = "toolInput", skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<ToolInput>,
    #[serde(default, rename = "confirmationTitle", skip_serializing_if = "Option::is_none")]
    pub confirmation_title: Option<StringOrMarkdown>,
    #[serde(default, rename = "riskAssessment", skip_serializing_if = "Option::is_none")]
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

/// Port of `ahptypes.ChatToolCallResultConfirmedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallResultConfirmedAction {
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub approved: bool,
}

/// Port of `ahptypes.ChatToolCallStartAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatToolCallStartAction {
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "toolCallId")]
    pub tool_call_id: String,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "toolName")]
    pub tool_name: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contributor: Option<ToolCallContributor>,
}

/// Port of `ahptypes.ChatTruncatedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatTruncatedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId", skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

/// Port of `ahptypes.ChatTurnCancelledAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatTurnCancelledAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default)]
    pub duration: i64,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatTurnCompleteAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatTurnCompleteAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default)]
    pub duration: i64,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatTurnResumeAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatTurnResumeAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
}

/// Port of `ahptypes.ChatTurnStartedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatTurnStartedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default, rename = "startedAt")]
    pub started_at: String,
    #[serde(default)]
    pub message: Message,
    #[serde(default, rename = "queuedMessageId", skip_serializing_if = "Option::is_none")]
    pub queued_message_id: Option<String>,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatTurnsLoadedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatTurnsLoadedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub turns: Vec<Turn>,
    #[serde(default, rename = "turnsNextCursor", skip_serializing_if = "Option::is_none")]
    pub turns_next_cursor: Option<String>,
}

/// Port of `ahptypes.ChatUsageAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatUsageAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "turnId")]
    pub turn_id: String,
    #[serde(default)]
    pub usage: UsageInfo,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.ChatWorkingDirectoryRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatWorkingDirectoryRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub directory: URI,
}

/// Port of `ahptypes.ChatWorkingDirectorySetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChatWorkingDirectorySetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub directory: URI,
}

/// Port of `ahptypes.ResourceWatchChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceWatchChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub changes: serde_json::Value,
}

/// Port of `ahptypes.RootActiveSessionsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RootActiveSessionsChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "activeSessions")]
    pub active_sessions: i64,
}

/// Port of `ahptypes.RootAgentsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RootAgentsChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub agents: Vec<AgentInfo>,
}

/// Port of `ahptypes.RootConfigChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RootConfigChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<bool>,
}

/// Port of `ahptypes.RootTerminalsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RootTerminalsChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub terminals: Vec<TerminalInfo>,
}

/// Port of `ahptypes.SessionActiveClientRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionActiveClientRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "clientId")]
    pub client_id: String,
}

/// Port of `ahptypes.SessionActiveClientSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionActiveClientSetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "activeClient")]
    pub active_client: SessionActiveClient,
}

/// Port of `ahptypes.SessionActivityChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionActivityChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
}

/// Port of `ahptypes.SessionChangesetsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionChangesetsChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<Changeset>,
}

/// Port of `ahptypes.SessionChatAddedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionChatAddedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub summary: ChatSummary,
}

/// Port of `ahptypes.SessionChatRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionChatRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub chat: URI,
}

/// Port of `ahptypes.SessionChatUpdatedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionChatUpdatedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub chat: URI,
    #[serde(default)]
    pub changes: PartialChatSummary,
}

/// Port of `ahptypes.SessionChatsReorderedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionChatsReorderedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub chats: Vec<URI>,
}

/// Port of `ahptypes.SessionConfigChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionConfigChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub config: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<bool>,
}

/// Port of `ahptypes.SessionCreationFailedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionCreationFailedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub error: ErrorInfo,
}

/// Port of `ahptypes.SessionCustomizationRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionCustomizationRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub id: String,
}

/// Port of `ahptypes.SessionCustomizationToggledAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionCustomizationToggledAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub enablement: Vec<CustomizationEnablement>,
}

/// Port of `ahptypes.SessionCustomizationUpdatedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionCustomizationUpdatedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub customization: Customization,
}

/// Port of `ahptypes.SessionCustomizationsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionCustomizationsChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub customizations: Vec<Customization>,
}

/// Port of `ahptypes.SessionDefaultChatChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionDefaultChatChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "defaultChat", skip_serializing_if = "Option::is_none")]
    pub default_chat: Option<URI>,
}

/// Port of `ahptypes.SessionInputNeededRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionInputNeededRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub id: String,
}

/// Port of `ahptypes.SessionInputNeededSetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionInputNeededSetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub request: SessionInputRequest,
}

/// Port of `ahptypes.SessionIsArchivedChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionIsArchivedChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "isArchived")]
    pub is_archived: bool,
}

/// Port of `ahptypes.SessionIsReadChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionIsReadChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "isRead")]
    pub is_read: bool,
}

/// Port of `ahptypes.SessionMcpServerBackgroundRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionMcpServerBackgroundRequestedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub id: String,
}

/// Port of `ahptypes.SessionMcpServerStartRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionMcpServerStartRequestedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub id: String,
}

/// Port of `ahptypes.SessionMcpServerStateChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionMcpServerStateChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub state: McpServerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<URI>,
}

/// Port of `ahptypes.SessionMcpServerStopRequestedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionMcpServerStopRequestedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub id: String,
}

/// Port of `ahptypes.SessionMetaChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionMetaChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "_meta", skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, serde_json::Value>,
}

/// Port of `ahptypes.SessionReadyAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionReadyAction {
    #[serde(default)]
    pub r#type: ActionType,
}

/// Port of `ahptypes.SessionServerToolsChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionServerToolsChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub tools: Vec<ToolDefinition>,
}

/// Port of `ahptypes.SessionTitleChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionTitleChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub title: String,
}

/// Port of `ahptypes.SessionWorkingDirectoryRemovedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionWorkingDirectoryRemovedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub directory: URI,
}

/// Port of `ahptypes.SessionWorkingDirectoryReplacedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionWorkingDirectoryReplacedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub directory: URI,
    #[serde(default)]
    pub replacement: URI,
}

/// Port of `ahptypes.SessionWorkingDirectorySetAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionWorkingDirectorySetAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub directory: URI,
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

impl Default for StateAction {
    /// Go zero value: a nil interface, which marshals as `null`.
    fn default() -> Self {
        Self::Unknown(serde_json::Value::Null)
    }
}

/// Port of `ahptypes.TerminalClaimedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalClaimedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub claim: TerminalClaim,
}

/// Port of `ahptypes.TerminalClearedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalClearedAction {
    #[serde(default)]
    pub r#type: ActionType,
}

/// Port of `ahptypes.TerminalCommandDetectionAvailableAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalCommandDetectionAvailableAction {
    #[serde(default)]
    pub r#type: ActionType,
}

/// Port of `ahptypes.TerminalCommandExecutedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalCommandExecutedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "commandId")]
    pub command_id: String,
    #[serde(default, rename = "commandLine")]
    pub command_line: String,
    #[serde(default)]
    pub timestamp: i64,
}

/// Port of `ahptypes.TerminalCommandFinishedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalCommandFinishedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "commandId")]
    pub command_id: String,
    #[serde(default, rename = "exitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, rename = "durationMs", skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
}

/// Port of `ahptypes.TerminalCwdChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalCwdChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub cwd: URI,
}

/// Port of `ahptypes.TerminalDataAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalDataAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub data: String,
}

/// Port of `ahptypes.TerminalExitedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalExitedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default, rename = "exitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// Port of `ahptypes.TerminalInputAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalInputAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub data: String,
}

/// Port of `ahptypes.TerminalResizedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalResizedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub cols: i64,
    #[serde(default)]
    pub rows: i64,
}

/// Port of `ahptypes.TerminalTitleChangedAction` (`actions.generated.go`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TerminalTitleChangedAction {
    #[serde(default)]
    pub r#type: ActionType,
    #[serde(default)]
    pub title: String,
}

/// Port of `ahptypes.ActionType` (`actions.generated.go`): wire string enum. Go string
/// types accept any wire value; values this build does not know are kept
/// verbatim in `Unknown` so that they round-trip (open-enum semantics).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ActionType {
    AnnotationsEntryRemoved,
    AnnotationsEntrySet,
    AnnotationsRemoved,
    AnnotationsSet,
    AnnotationsUpdated,
    AutomationCreateRequested,
    AutomationRemoved,
    AutomationRunCancelRequested,
    AutomationRunLifecycleChanged,
    AutomationRunPrimarySessionChanged,
    AutomationRunSessionRemoved,
    AutomationRunSessionSet,
    AutomationSet,
    AutomationUpdateRequested,
    CanvasStateChanged,
    ChangesetCleared,
    ChangesetContentChanged,
    ChangesetFileRemoved,
    ChangesetFileSet,
    ChangesetFilesReviewChanged,
    ChangesetOperationStatusChanged,
    ChangesetOperationsChanged,
    ChangesetStatusChanged,
    ChatActivityChanged,
    ChatBackgroundWorkRemoved,
    ChatBackgroundWorkSet,
    ChatCanvasesChanged,
    ChatChangesetsChanged,
    ChatConfigChanged,
    ChatDelta,
    ChatDraftChanged,
    ChatError,
    ChatInputAnswerChanged,
    ChatInputCompleted,
    ChatInputRequested,
    ChatIsArchivedChanged,
    ChatIsReadChanged,
    ChatMovableChanged,
    ChatMoved,
    ChatPendingMessageRemoved,
    ChatPendingMessageSet,
    ChatQueuedMessagesReordered,
    ChatReasoning,
    ChatResponsePart,
    ChatToolCallAuthRequired,
    ChatToolCallAuthResolved,
    ChatToolCallComplete,
    ChatToolCallConfirmed,
    ChatToolCallContentChanged,
    ChatToolCallDelta,
    ChatToolCallReady,
    ChatToolCallResultConfirmed,
    ChatToolCallStart,
    ChatTruncated,
    ChatTurnCancelled,
    ChatTurnComplete,
    ChatTurnResume,
    ChatTurnStarted,
    ChatTurnsLoaded,
    ChatUsage,
    ChatWorkingDirectoryRemoved,
    ChatWorkingDirectorySet,
    ResourceWatchChanged,
    RootActiveSessionsChanged,
    RootAgentsChanged,
    RootConfigChanged,
    RootTerminalsChanged,
    SessionActiveClientRemoved,
    SessionActiveClientSet,
    SessionActivityChanged,
    SessionChangesetsChanged,
    SessionChatAdded,
    SessionChatRemoved,
    SessionChatUpdated,
    SessionChatsReordered,
    SessionConfigChanged,
    SessionCreationFailed,
    SessionCustomizationRemoved,
    SessionCustomizationToggled,
    SessionCustomizationUpdated,
    SessionCustomizationsChanged,
    SessionDefaultChatChanged,
    SessionInputNeededRemoved,
    SessionInputNeededSet,
    SessionIsArchivedChanged,
    SessionIsReadChanged,
    SessionMcpServerBackgroundRequested,
    SessionMcpServerStartRequested,
    SessionMcpServerStateChanged,
    SessionMcpServerStopRequested,
    SessionMetaChanged,
    SessionReady,
    SessionServerToolsChanged,
    SessionTitleChanged,
    SessionWorkingDirectoryRemoved,
    SessionWorkingDirectoryReplaced,
    SessionWorkingDirectorySet,
    TerminalClaimed,
    TerminalCleared,
    TerminalCommandDetectionAvailable,
    TerminalCommandExecuted,
    TerminalCommandFinished,
    TerminalCwdChanged,
    TerminalData,
    TerminalExited,
    TerminalInput,
    TerminalResized,
    TerminalTitleChanged,
    /// A value this build does not know: kept verbatim for round-trips.
    Unknown(String),
}

impl ActionType {
    /// Go `ActionTypeAnnotationsEntryRemoved`.
    pub const ANNOTATIONS_ENTRY_REMOVED: Self = Self::AnnotationsEntryRemoved;
    /// Go `ActionTypeAnnotationsEntrySet`.
    pub const ANNOTATIONS_ENTRY_SET: Self = Self::AnnotationsEntrySet;
    /// Go `ActionTypeAnnotationsRemoved`.
    pub const ANNOTATIONS_REMOVED: Self = Self::AnnotationsRemoved;
    /// Go `ActionTypeAnnotationsSet`.
    pub const ANNOTATIONS_SET: Self = Self::AnnotationsSet;
    /// Go `ActionTypeAnnotationsUpdated`.
    pub const ANNOTATIONS_UPDATED: Self = Self::AnnotationsUpdated;
    /// Go `ActionTypeAutomationCreateRequested`.
    pub const AUTOMATION_CREATE_REQUESTED: Self = Self::AutomationCreateRequested;
    /// Go `ActionTypeAutomationRemoved`.
    pub const AUTOMATION_REMOVED: Self = Self::AutomationRemoved;
    /// Go `ActionTypeAutomationRunCancelRequested`.
    pub const AUTOMATION_RUN_CANCEL_REQUESTED: Self = Self::AutomationRunCancelRequested;
    /// Go `ActionTypeAutomationRunLifecycleChanged`.
    pub const AUTOMATION_RUN_LIFECYCLE_CHANGED: Self = Self::AutomationRunLifecycleChanged;
    /// Go `ActionTypeAutomationRunPrimarySessionChanged`.
    pub const AUTOMATION_RUN_PRIMARY_SESSION_CHANGED: Self = Self::AutomationRunPrimarySessionChanged;
    /// Go `ActionTypeAutomationRunSessionRemoved`.
    pub const AUTOMATION_RUN_SESSION_REMOVED: Self = Self::AutomationRunSessionRemoved;
    /// Go `ActionTypeAutomationRunSessionSet`.
    pub const AUTOMATION_RUN_SESSION_SET: Self = Self::AutomationRunSessionSet;
    /// Go `ActionTypeAutomationSet`.
    pub const AUTOMATION_SET: Self = Self::AutomationSet;
    /// Go `ActionTypeAutomationUpdateRequested`.
    pub const AUTOMATION_UPDATE_REQUESTED: Self = Self::AutomationUpdateRequested;
    /// Go `ActionTypeCanvasStateChanged`.
    pub const CANVAS_STATE_CHANGED: Self = Self::CanvasStateChanged;
    /// Go `ActionTypeChangesetCleared`.
    pub const CHANGESET_CLEARED: Self = Self::ChangesetCleared;
    /// Go `ActionTypeChangesetContentChanged`.
    pub const CHANGESET_CONTENT_CHANGED: Self = Self::ChangesetContentChanged;
    /// Go `ActionTypeChangesetFileRemoved`.
    pub const CHANGESET_FILE_REMOVED: Self = Self::ChangesetFileRemoved;
    /// Go `ActionTypeChangesetFileSet`.
    pub const CHANGESET_FILE_SET: Self = Self::ChangesetFileSet;
    /// Go `ActionTypeChangesetFilesReviewChanged`.
    pub const CHANGESET_FILES_REVIEW_CHANGED: Self = Self::ChangesetFilesReviewChanged;
    /// Go `ActionTypeChangesetOperationStatusChanged`.
    pub const CHANGESET_OPERATION_STATUS_CHANGED: Self = Self::ChangesetOperationStatusChanged;
    /// Go `ActionTypeChangesetOperationsChanged`.
    pub const CHANGESET_OPERATIONS_CHANGED: Self = Self::ChangesetOperationsChanged;
    /// Go `ActionTypeChangesetStatusChanged`.
    pub const CHANGESET_STATUS_CHANGED: Self = Self::ChangesetStatusChanged;
    /// Go `ActionTypeChatActivityChanged`.
    pub const CHAT_ACTIVITY_CHANGED: Self = Self::ChatActivityChanged;
    /// Go `ActionTypeChatBackgroundWorkRemoved`.
    pub const CHAT_BACKGROUND_WORK_REMOVED: Self = Self::ChatBackgroundWorkRemoved;
    /// Go `ActionTypeChatBackgroundWorkSet`.
    pub const CHAT_BACKGROUND_WORK_SET: Self = Self::ChatBackgroundWorkSet;
    /// Go `ActionTypeChatCanvasesChanged`.
    pub const CHAT_CANVASES_CHANGED: Self = Self::ChatCanvasesChanged;
    /// Go `ActionTypeChatChangesetsChanged`.
    pub const CHAT_CHANGESETS_CHANGED: Self = Self::ChatChangesetsChanged;
    /// Go `ActionTypeChatConfigChanged`.
    pub const CHAT_CONFIG_CHANGED: Self = Self::ChatConfigChanged;
    /// Go `ActionTypeChatDelta`.
    pub const CHAT_DELTA: Self = Self::ChatDelta;
    /// Go `ActionTypeChatDraftChanged`.
    pub const CHAT_DRAFT_CHANGED: Self = Self::ChatDraftChanged;
    /// Go `ActionTypeChatError`.
    pub const CHAT_ERROR: Self = Self::ChatError;
    /// Go `ActionTypeChatInputAnswerChanged`.
    pub const CHAT_INPUT_ANSWER_CHANGED: Self = Self::ChatInputAnswerChanged;
    /// Go `ActionTypeChatInputCompleted`.
    pub const CHAT_INPUT_COMPLETED: Self = Self::ChatInputCompleted;
    /// Go `ActionTypeChatInputRequested`.
    pub const CHAT_INPUT_REQUESTED: Self = Self::ChatInputRequested;
    /// Go `ActionTypeChatIsArchivedChanged`.
    pub const CHAT_IS_ARCHIVED_CHANGED: Self = Self::ChatIsArchivedChanged;
    /// Go `ActionTypeChatIsReadChanged`.
    pub const CHAT_IS_READ_CHANGED: Self = Self::ChatIsReadChanged;
    /// Go `ActionTypeChatMovableChanged`.
    pub const CHAT_MOVABLE_CHANGED: Self = Self::ChatMovableChanged;
    /// Go `ActionTypeChatMoved`.
    pub const CHAT_MOVED: Self = Self::ChatMoved;
    /// Go `ActionTypeChatPendingMessageRemoved`.
    pub const CHAT_PENDING_MESSAGE_REMOVED: Self = Self::ChatPendingMessageRemoved;
    /// Go `ActionTypeChatPendingMessageSet`.
    pub const CHAT_PENDING_MESSAGE_SET: Self = Self::ChatPendingMessageSet;
    /// Go `ActionTypeChatQueuedMessagesReordered`.
    pub const CHAT_QUEUED_MESSAGES_REORDERED: Self = Self::ChatQueuedMessagesReordered;
    /// Go `ActionTypeChatReasoning`.
    pub const CHAT_REASONING: Self = Self::ChatReasoning;
    /// Go `ActionTypeChatResponsePart`.
    pub const CHAT_RESPONSE_PART: Self = Self::ChatResponsePart;
    /// Go `ActionTypeChatToolCallAuthRequired`.
    pub const CHAT_TOOL_CALL_AUTH_REQUIRED: Self = Self::ChatToolCallAuthRequired;
    /// Go `ActionTypeChatToolCallAuthResolved`.
    pub const CHAT_TOOL_CALL_AUTH_RESOLVED: Self = Self::ChatToolCallAuthResolved;
    /// Go `ActionTypeChatToolCallComplete`.
    pub const CHAT_TOOL_CALL_COMPLETE: Self = Self::ChatToolCallComplete;
    /// Go `ActionTypeChatToolCallConfirmed`.
    pub const CHAT_TOOL_CALL_CONFIRMED: Self = Self::ChatToolCallConfirmed;
    /// Go `ActionTypeChatToolCallContentChanged`.
    pub const CHAT_TOOL_CALL_CONTENT_CHANGED: Self = Self::ChatToolCallContentChanged;
    /// Go `ActionTypeChatToolCallDelta`.
    pub const CHAT_TOOL_CALL_DELTA: Self = Self::ChatToolCallDelta;
    /// Go `ActionTypeChatToolCallReady`.
    pub const CHAT_TOOL_CALL_READY: Self = Self::ChatToolCallReady;
    /// Go `ActionTypeChatToolCallResultConfirmed`.
    pub const CHAT_TOOL_CALL_RESULT_CONFIRMED: Self = Self::ChatToolCallResultConfirmed;
    /// Go `ActionTypeChatToolCallStart`.
    pub const CHAT_TOOL_CALL_START: Self = Self::ChatToolCallStart;
    /// Go `ActionTypeChatTruncated`.
    pub const CHAT_TRUNCATED: Self = Self::ChatTruncated;
    /// Go `ActionTypeChatTurnCancelled`.
    pub const CHAT_TURN_CANCELLED: Self = Self::ChatTurnCancelled;
    /// Go `ActionTypeChatTurnComplete`.
    pub const CHAT_TURN_COMPLETE: Self = Self::ChatTurnComplete;
    /// Go `ActionTypeChatTurnResume`.
    pub const CHAT_TURN_RESUME: Self = Self::ChatTurnResume;
    /// Go `ActionTypeChatTurnStarted`.
    pub const CHAT_TURN_STARTED: Self = Self::ChatTurnStarted;
    /// Go `ActionTypeChatTurnsLoaded`.
    pub const CHAT_TURNS_LOADED: Self = Self::ChatTurnsLoaded;
    /// Go `ActionTypeChatUsage`.
    pub const CHAT_USAGE: Self = Self::ChatUsage;
    /// Go `ActionTypeChatWorkingDirectoryRemoved`.
    pub const CHAT_WORKING_DIRECTORY_REMOVED: Self = Self::ChatWorkingDirectoryRemoved;
    /// Go `ActionTypeChatWorkingDirectorySet`.
    pub const CHAT_WORKING_DIRECTORY_SET: Self = Self::ChatWorkingDirectorySet;
    /// Go `ActionTypeResourceWatchChanged`.
    pub const RESOURCE_WATCH_CHANGED: Self = Self::ResourceWatchChanged;
    /// Go `ActionTypeRootActiveSessionsChanged`.
    pub const ROOT_ACTIVE_SESSIONS_CHANGED: Self = Self::RootActiveSessionsChanged;
    /// Go `ActionTypeRootAgentsChanged`.
    pub const ROOT_AGENTS_CHANGED: Self = Self::RootAgentsChanged;
    /// Go `ActionTypeRootConfigChanged`.
    pub const ROOT_CONFIG_CHANGED: Self = Self::RootConfigChanged;
    /// Go `ActionTypeRootTerminalsChanged`.
    pub const ROOT_TERMINALS_CHANGED: Self = Self::RootTerminalsChanged;
    /// Go `ActionTypeSessionActiveClientRemoved`.
    pub const SESSION_ACTIVE_CLIENT_REMOVED: Self = Self::SessionActiveClientRemoved;
    /// Go `ActionTypeSessionActiveClientSet`.
    pub const SESSION_ACTIVE_CLIENT_SET: Self = Self::SessionActiveClientSet;
    /// Go `ActionTypeSessionActivityChanged`.
    pub const SESSION_ACTIVITY_CHANGED: Self = Self::SessionActivityChanged;
    /// Go `ActionTypeSessionChangesetsChanged`.
    pub const SESSION_CHANGESETS_CHANGED: Self = Self::SessionChangesetsChanged;
    /// Go `ActionTypeSessionChatAdded`.
    pub const SESSION_CHAT_ADDED: Self = Self::SessionChatAdded;
    /// Go `ActionTypeSessionChatRemoved`.
    pub const SESSION_CHAT_REMOVED: Self = Self::SessionChatRemoved;
    /// Go `ActionTypeSessionChatUpdated`.
    pub const SESSION_CHAT_UPDATED: Self = Self::SessionChatUpdated;
    /// Go `ActionTypeSessionChatsReordered`.
    pub const SESSION_CHATS_REORDERED: Self = Self::SessionChatsReordered;
    /// Go `ActionTypeSessionConfigChanged`.
    pub const SESSION_CONFIG_CHANGED: Self = Self::SessionConfigChanged;
    /// Go `ActionTypeSessionCreationFailed`.
    pub const SESSION_CREATION_FAILED: Self = Self::SessionCreationFailed;
    /// Go `ActionTypeSessionCustomizationRemoved`.
    pub const SESSION_CUSTOMIZATION_REMOVED: Self = Self::SessionCustomizationRemoved;
    /// Go `ActionTypeSessionCustomizationToggled`.
    pub const SESSION_CUSTOMIZATION_TOGGLED: Self = Self::SessionCustomizationToggled;
    /// Go `ActionTypeSessionCustomizationUpdated`.
    pub const SESSION_CUSTOMIZATION_UPDATED: Self = Self::SessionCustomizationUpdated;
    /// Go `ActionTypeSessionCustomizationsChanged`.
    pub const SESSION_CUSTOMIZATIONS_CHANGED: Self = Self::SessionCustomizationsChanged;
    /// Go `ActionTypeSessionDefaultChatChanged`.
    pub const SESSION_DEFAULT_CHAT_CHANGED: Self = Self::SessionDefaultChatChanged;
    /// Go `ActionTypeSessionInputNeededRemoved`.
    pub const SESSION_INPUT_NEEDED_REMOVED: Self = Self::SessionInputNeededRemoved;
    /// Go `ActionTypeSessionInputNeededSet`.
    pub const SESSION_INPUT_NEEDED_SET: Self = Self::SessionInputNeededSet;
    /// Go `ActionTypeSessionIsArchivedChanged`.
    pub const SESSION_IS_ARCHIVED_CHANGED: Self = Self::SessionIsArchivedChanged;
    /// Go `ActionTypeSessionIsReadChanged`.
    pub const SESSION_IS_READ_CHANGED: Self = Self::SessionIsReadChanged;
    /// Go `ActionTypeSessionMcpServerBackgroundRequested`.
    pub const SESSION_MCP_SERVER_BACKGROUND_REQUESTED: Self = Self::SessionMcpServerBackgroundRequested;
    /// Go `ActionTypeSessionMcpServerStartRequested`.
    pub const SESSION_MCP_SERVER_START_REQUESTED: Self = Self::SessionMcpServerStartRequested;
    /// Go `ActionTypeSessionMcpServerStateChanged`.
    pub const SESSION_MCP_SERVER_STATE_CHANGED: Self = Self::SessionMcpServerStateChanged;
    /// Go `ActionTypeSessionMcpServerStopRequested`.
    pub const SESSION_MCP_SERVER_STOP_REQUESTED: Self = Self::SessionMcpServerStopRequested;
    /// Go `ActionTypeSessionMetaChanged`.
    pub const SESSION_META_CHANGED: Self = Self::SessionMetaChanged;
    /// Go `ActionTypeSessionReady`.
    pub const SESSION_READY: Self = Self::SessionReady;
    /// Go `ActionTypeSessionServerToolsChanged`.
    pub const SESSION_SERVER_TOOLS_CHANGED: Self = Self::SessionServerToolsChanged;
    /// Go `ActionTypeSessionTitleChanged`.
    pub const SESSION_TITLE_CHANGED: Self = Self::SessionTitleChanged;
    /// Go `ActionTypeSessionWorkingDirectoryRemoved`.
    pub const SESSION_WORKING_DIRECTORY_REMOVED: Self = Self::SessionWorkingDirectoryRemoved;
    /// Go `ActionTypeSessionWorkingDirectoryReplaced`.
    pub const SESSION_WORKING_DIRECTORY_REPLACED: Self = Self::SessionWorkingDirectoryReplaced;
    /// Go `ActionTypeSessionWorkingDirectorySet`.
    pub const SESSION_WORKING_DIRECTORY_SET: Self = Self::SessionWorkingDirectorySet;
    /// Go `ActionTypeTerminalClaimed`.
    pub const TERMINAL_CLAIMED: Self = Self::TerminalClaimed;
    /// Go `ActionTypeTerminalCleared`.
    pub const TERMINAL_CLEARED: Self = Self::TerminalCleared;
    /// Go `ActionTypeTerminalCommandDetectionAvailable`.
    pub const TERMINAL_COMMAND_DETECTION_AVAILABLE: Self = Self::TerminalCommandDetectionAvailable;
    /// Go `ActionTypeTerminalCommandExecuted`.
    pub const TERMINAL_COMMAND_EXECUTED: Self = Self::TerminalCommandExecuted;
    /// Go `ActionTypeTerminalCommandFinished`.
    pub const TERMINAL_COMMAND_FINISHED: Self = Self::TerminalCommandFinished;
    /// Go `ActionTypeTerminalCwdChanged`.
    pub const TERMINAL_CWD_CHANGED: Self = Self::TerminalCwdChanged;
    /// Go `ActionTypeTerminalData`.
    pub const TERMINAL_DATA: Self = Self::TerminalData;
    /// Go `ActionTypeTerminalExited`.
    pub const TERMINAL_EXITED: Self = Self::TerminalExited;
    /// Go `ActionTypeTerminalInput`.
    pub const TERMINAL_INPUT: Self = Self::TerminalInput;
    /// Go `ActionTypeTerminalResized`.
    pub const TERMINAL_RESIZED: Self = Self::TerminalResized;
    /// Go `ActionTypeTerminalTitleChanged`.
    pub const TERMINAL_TITLE_CHANGED: Self = Self::TerminalTitleChanged;
    /// The wire form of this value (unknown values verbatim).
    pub fn as_wire(&self) -> &str {
        match self {
            Self::AnnotationsEntryRemoved => "annotations/entryRemoved",
            Self::AnnotationsEntrySet => "annotations/entrySet",
            Self::AnnotationsRemoved => "annotations/removed",
            Self::AnnotationsSet => "annotations/set",
            Self::AnnotationsUpdated => "annotations/updated",
            Self::AutomationCreateRequested => "automation/createRequested",
            Self::AutomationRemoved => "automation/removed",
            Self::AutomationRunCancelRequested => "automationRun/cancelRequested",
            Self::AutomationRunLifecycleChanged => "automationRun/lifecycleChanged",
            Self::AutomationRunPrimarySessionChanged => "automationRun/primarySessionChanged",
            Self::AutomationRunSessionRemoved => "automationRun/sessionRemoved",
            Self::AutomationRunSessionSet => "automationRun/sessionSet",
            Self::AutomationSet => "automation/set",
            Self::AutomationUpdateRequested => "automation/updateRequested",
            Self::CanvasStateChanged => "canvas/stateChanged",
            Self::ChangesetCleared => "changeset/cleared",
            Self::ChangesetContentChanged => "changeset/contentChanged",
            Self::ChangesetFileRemoved => "changeset/fileRemoved",
            Self::ChangesetFileSet => "changeset/fileSet",
            Self::ChangesetFilesReviewChanged => "changeset/filesReviewChanged",
            Self::ChangesetOperationStatusChanged => "changeset/operationStatusChanged",
            Self::ChangesetOperationsChanged => "changeset/operationsChanged",
            Self::ChangesetStatusChanged => "changeset/statusChanged",
            Self::ChatActivityChanged => "chat/activityChanged",
            Self::ChatBackgroundWorkRemoved => "chat/backgroundWorkRemoved",
            Self::ChatBackgroundWorkSet => "chat/backgroundWorkSet",
            Self::ChatCanvasesChanged => "chat/canvasesChanged",
            Self::ChatChangesetsChanged => "chat/changesetsChanged",
            Self::ChatConfigChanged => "chat/configChanged",
            Self::ChatDelta => "chat/delta",
            Self::ChatDraftChanged => "chat/draftChanged",
            Self::ChatError => "chat/error",
            Self::ChatInputAnswerChanged => "chat/inputAnswerChanged",
            Self::ChatInputCompleted => "chat/inputCompleted",
            Self::ChatInputRequested => "chat/inputRequested",
            Self::ChatIsArchivedChanged => "chat/isArchivedChanged",
            Self::ChatIsReadChanged => "chat/isReadChanged",
            Self::ChatMovableChanged => "chat/movableChanged",
            Self::ChatMoved => "chat/moved",
            Self::ChatPendingMessageRemoved => "chat/pendingMessageRemoved",
            Self::ChatPendingMessageSet => "chat/pendingMessageSet",
            Self::ChatQueuedMessagesReordered => "chat/queuedMessagesReordered",
            Self::ChatReasoning => "chat/reasoning",
            Self::ChatResponsePart => "chat/responsePart",
            Self::ChatToolCallAuthRequired => "chat/toolCallAuthRequired",
            Self::ChatToolCallAuthResolved => "chat/toolCallAuthResolved",
            Self::ChatToolCallComplete => "chat/toolCallComplete",
            Self::ChatToolCallConfirmed => "chat/toolCallConfirmed",
            Self::ChatToolCallContentChanged => "chat/toolCallContentChanged",
            Self::ChatToolCallDelta => "chat/toolCallDelta",
            Self::ChatToolCallReady => "chat/toolCallReady",
            Self::ChatToolCallResultConfirmed => "chat/toolCallResultConfirmed",
            Self::ChatToolCallStart => "chat/toolCallStart",
            Self::ChatTruncated => "chat/truncated",
            Self::ChatTurnCancelled => "chat/turnCancelled",
            Self::ChatTurnComplete => "chat/turnComplete",
            Self::ChatTurnResume => "chat/turnResume",
            Self::ChatTurnStarted => "chat/turnStarted",
            Self::ChatTurnsLoaded => "chat/turnsLoaded",
            Self::ChatUsage => "chat/usage",
            Self::ChatWorkingDirectoryRemoved => "chat/workingDirectoryRemoved",
            Self::ChatWorkingDirectorySet => "chat/workingDirectorySet",
            Self::ResourceWatchChanged => "resourceWatch/changed",
            Self::RootActiveSessionsChanged => "root/activeSessionsChanged",
            Self::RootAgentsChanged => "root/agentsChanged",
            Self::RootConfigChanged => "root/configChanged",
            Self::RootTerminalsChanged => "root/terminalsChanged",
            Self::SessionActiveClientRemoved => "session/activeClientRemoved",
            Self::SessionActiveClientSet => "session/activeClientSet",
            Self::SessionActivityChanged => "session/activityChanged",
            Self::SessionChangesetsChanged => "session/changesetsChanged",
            Self::SessionChatAdded => "session/chatAdded",
            Self::SessionChatRemoved => "session/chatRemoved",
            Self::SessionChatUpdated => "session/chatUpdated",
            Self::SessionChatsReordered => "session/chatsReordered",
            Self::SessionConfigChanged => "session/configChanged",
            Self::SessionCreationFailed => "session/creationFailed",
            Self::SessionCustomizationRemoved => "session/customizationRemoved",
            Self::SessionCustomizationToggled => "session/customizationToggled",
            Self::SessionCustomizationUpdated => "session/customizationUpdated",
            Self::SessionCustomizationsChanged => "session/customizationsChanged",
            Self::SessionDefaultChatChanged => "session/defaultChatChanged",
            Self::SessionInputNeededRemoved => "session/inputNeededRemoved",
            Self::SessionInputNeededSet => "session/inputNeededSet",
            Self::SessionIsArchivedChanged => "session/isArchivedChanged",
            Self::SessionIsReadChanged => "session/isReadChanged",
            Self::SessionMcpServerBackgroundRequested => "session/mcpServerBackgroundRequested",
            Self::SessionMcpServerStartRequested => "session/mcpServerStartRequested",
            Self::SessionMcpServerStateChanged => "session/mcpServerStateChanged",
            Self::SessionMcpServerStopRequested => "session/mcpServerStopRequested",
            Self::SessionMetaChanged => "session/metaChanged",
            Self::SessionReady => "session/ready",
            Self::SessionServerToolsChanged => "session/serverToolsChanged",
            Self::SessionTitleChanged => "session/titleChanged",
            Self::SessionWorkingDirectoryRemoved => "session/workingDirectoryRemoved",
            Self::SessionWorkingDirectoryReplaced => "session/workingDirectoryReplaced",
            Self::SessionWorkingDirectorySet => "session/workingDirectorySet",
            Self::TerminalClaimed => "terminal/claimed",
            Self::TerminalCleared => "terminal/cleared",
            Self::TerminalCommandDetectionAvailable => "terminal/commandDetectionAvailable",
            Self::TerminalCommandExecuted => "terminal/commandExecuted",
            Self::TerminalCommandFinished => "terminal/commandFinished",
            Self::TerminalCwdChanged => "terminal/cwdChanged",
            Self::TerminalData => "terminal/data",
            Self::TerminalExited => "terminal/exited",
            Self::TerminalInput => "terminal/input",
            Self::TerminalResized => "terminal/resized",
            Self::TerminalTitleChanged => "terminal/titleChanged",
            Self::Unknown(s) => s,
        }
    }
    /// Decode a wire value; unknown values become `Unknown`.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "annotations/entryRemoved" => Self::AnnotationsEntryRemoved,
            "annotations/entrySet" => Self::AnnotationsEntrySet,
            "annotations/removed" => Self::AnnotationsRemoved,
            "annotations/set" => Self::AnnotationsSet,
            "annotations/updated" => Self::AnnotationsUpdated,
            "automation/createRequested" => Self::AutomationCreateRequested,
            "automation/removed" => Self::AutomationRemoved,
            "automationRun/cancelRequested" => Self::AutomationRunCancelRequested,
            "automationRun/lifecycleChanged" => Self::AutomationRunLifecycleChanged,
            "automationRun/primarySessionChanged" => Self::AutomationRunPrimarySessionChanged,
            "automationRun/sessionRemoved" => Self::AutomationRunSessionRemoved,
            "automationRun/sessionSet" => Self::AutomationRunSessionSet,
            "automation/set" => Self::AutomationSet,
            "automation/updateRequested" => Self::AutomationUpdateRequested,
            "canvas/stateChanged" => Self::CanvasStateChanged,
            "changeset/cleared" => Self::ChangesetCleared,
            "changeset/contentChanged" => Self::ChangesetContentChanged,
            "changeset/fileRemoved" => Self::ChangesetFileRemoved,
            "changeset/fileSet" => Self::ChangesetFileSet,
            "changeset/filesReviewChanged" => Self::ChangesetFilesReviewChanged,
            "changeset/operationStatusChanged" => Self::ChangesetOperationStatusChanged,
            "changeset/operationsChanged" => Self::ChangesetOperationsChanged,
            "changeset/statusChanged" => Self::ChangesetStatusChanged,
            "chat/activityChanged" => Self::ChatActivityChanged,
            "chat/backgroundWorkRemoved" => Self::ChatBackgroundWorkRemoved,
            "chat/backgroundWorkSet" => Self::ChatBackgroundWorkSet,
            "chat/canvasesChanged" => Self::ChatCanvasesChanged,
            "chat/changesetsChanged" => Self::ChatChangesetsChanged,
            "chat/configChanged" => Self::ChatConfigChanged,
            "chat/delta" => Self::ChatDelta,
            "chat/draftChanged" => Self::ChatDraftChanged,
            "chat/error" => Self::ChatError,
            "chat/inputAnswerChanged" => Self::ChatInputAnswerChanged,
            "chat/inputCompleted" => Self::ChatInputCompleted,
            "chat/inputRequested" => Self::ChatInputRequested,
            "chat/isArchivedChanged" => Self::ChatIsArchivedChanged,
            "chat/isReadChanged" => Self::ChatIsReadChanged,
            "chat/movableChanged" => Self::ChatMovableChanged,
            "chat/moved" => Self::ChatMoved,
            "chat/pendingMessageRemoved" => Self::ChatPendingMessageRemoved,
            "chat/pendingMessageSet" => Self::ChatPendingMessageSet,
            "chat/queuedMessagesReordered" => Self::ChatQueuedMessagesReordered,
            "chat/reasoning" => Self::ChatReasoning,
            "chat/responsePart" => Self::ChatResponsePart,
            "chat/toolCallAuthRequired" => Self::ChatToolCallAuthRequired,
            "chat/toolCallAuthResolved" => Self::ChatToolCallAuthResolved,
            "chat/toolCallComplete" => Self::ChatToolCallComplete,
            "chat/toolCallConfirmed" => Self::ChatToolCallConfirmed,
            "chat/toolCallContentChanged" => Self::ChatToolCallContentChanged,
            "chat/toolCallDelta" => Self::ChatToolCallDelta,
            "chat/toolCallReady" => Self::ChatToolCallReady,
            "chat/toolCallResultConfirmed" => Self::ChatToolCallResultConfirmed,
            "chat/toolCallStart" => Self::ChatToolCallStart,
            "chat/truncated" => Self::ChatTruncated,
            "chat/turnCancelled" => Self::ChatTurnCancelled,
            "chat/turnComplete" => Self::ChatTurnComplete,
            "chat/turnResume" => Self::ChatTurnResume,
            "chat/turnStarted" => Self::ChatTurnStarted,
            "chat/turnsLoaded" => Self::ChatTurnsLoaded,
            "chat/usage" => Self::ChatUsage,
            "chat/workingDirectoryRemoved" => Self::ChatWorkingDirectoryRemoved,
            "chat/workingDirectorySet" => Self::ChatWorkingDirectorySet,
            "resourceWatch/changed" => Self::ResourceWatchChanged,
            "root/activeSessionsChanged" => Self::RootActiveSessionsChanged,
            "root/agentsChanged" => Self::RootAgentsChanged,
            "root/configChanged" => Self::RootConfigChanged,
            "root/terminalsChanged" => Self::RootTerminalsChanged,
            "session/activeClientRemoved" => Self::SessionActiveClientRemoved,
            "session/activeClientSet" => Self::SessionActiveClientSet,
            "session/activityChanged" => Self::SessionActivityChanged,
            "session/changesetsChanged" => Self::SessionChangesetsChanged,
            "session/chatAdded" => Self::SessionChatAdded,
            "session/chatRemoved" => Self::SessionChatRemoved,
            "session/chatUpdated" => Self::SessionChatUpdated,
            "session/chatsReordered" => Self::SessionChatsReordered,
            "session/configChanged" => Self::SessionConfigChanged,
            "session/creationFailed" => Self::SessionCreationFailed,
            "session/customizationRemoved" => Self::SessionCustomizationRemoved,
            "session/customizationToggled" => Self::SessionCustomizationToggled,
            "session/customizationUpdated" => Self::SessionCustomizationUpdated,
            "session/customizationsChanged" => Self::SessionCustomizationsChanged,
            "session/defaultChatChanged" => Self::SessionDefaultChatChanged,
            "session/inputNeededRemoved" => Self::SessionInputNeededRemoved,
            "session/inputNeededSet" => Self::SessionInputNeededSet,
            "session/isArchivedChanged" => Self::SessionIsArchivedChanged,
            "session/isReadChanged" => Self::SessionIsReadChanged,
            "session/mcpServerBackgroundRequested" => Self::SessionMcpServerBackgroundRequested,
            "session/mcpServerStartRequested" => Self::SessionMcpServerStartRequested,
            "session/mcpServerStateChanged" => Self::SessionMcpServerStateChanged,
            "session/mcpServerStopRequested" => Self::SessionMcpServerStopRequested,
            "session/metaChanged" => Self::SessionMetaChanged,
            "session/ready" => Self::SessionReady,
            "session/serverToolsChanged" => Self::SessionServerToolsChanged,
            "session/titleChanged" => Self::SessionTitleChanged,
            "session/workingDirectoryRemoved" => Self::SessionWorkingDirectoryRemoved,
            "session/workingDirectoryReplaced" => Self::SessionWorkingDirectoryReplaced,
            "session/workingDirectorySet" => Self::SessionWorkingDirectorySet,
            "terminal/claimed" => Self::TerminalClaimed,
            "terminal/cleared" => Self::TerminalCleared,
            "terminal/commandDetectionAvailable" => Self::TerminalCommandDetectionAvailable,
            "terminal/commandExecuted" => Self::TerminalCommandExecuted,
            "terminal/commandFinished" => Self::TerminalCommandFinished,
            "terminal/cwdChanged" => Self::TerminalCwdChanged,
            "terminal/data" => Self::TerminalData,
            "terminal/exited" => Self::TerminalExited,
            "terminal/input" => Self::TerminalInput,
            "terminal/resized" => Self::TerminalResized,
            "terminal/titleChanged" => Self::TerminalTitleChanged,
            other => Self::Unknown(other.to_string()),
        }
    }
}

impl Default for ActionType {
    /// Go zero value: the empty wire string — an unknown kind.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl Serialize for ActionType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

impl<'de> Deserialize<'de> for ActionType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}
