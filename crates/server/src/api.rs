//! Port of `pkg/api/types.go`: HTTP API wire types. JSON names match the Go
//! tags exactly (the TS SDK and remote runtime depend on them).

use chrono::{DateTime, Utc};
use ruagent_core::chat::{MessagePart, MessageRole, Usage};
use ruagent_runtime::session::{Message as SessionMessage, PermissionsConfig, SafetyPolicy};
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}
fn is_zero_f64(n: &f64) -> bool {
    *n == 0.0
}
fn is_legacy(p: &SafetyPolicy) -> bool {
    p.is_legacy()
}

/// Go `session.TitleSource` (not yet in `ruagent-runtime`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TitleSource {
    #[default]
    #[serde(rename = "")]
    Unset,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "manual")]
    Manual,
}

impl TitleSource {
    pub fn is_unset(&self) -> bool {
        *self == TitleSource::Unset
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Message {
    pub role: MessageRole,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub multi_content: Vec<MessagePart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Agent {
    pub name: String,
    pub description: String,
    pub multi: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
}

/// Go `ErrCodeUnknownSession`.
pub const ERR_CODE_UNKNOWN_SESSION: &str = "unknown_session";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ErrorResponse {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    pub message: String,
}

macro_rules! plain {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $f:ident : $t:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
        pub struct $name { $($(#[$fm])* #[serde(default)] pub $f: $t),* }
    };
}

plain!(CreateAgentRequest { prompt: String });
plain!(CreateAgentResponse { path: String, out: String });
plain!(CreateAgentConfigRequest { filename: String, model: String, description: String, instruction: String });
plain!(CreateAgentConfigResponse { filepath: String });
plain!(EditAgentConfigResponse { message: String, path: String, config: Value });
plain!(ImportAgentRequest { file_path: String });
plain!(ImportAgentResponse {
    #[serde(rename = "originalPath")] original_path: String,
    #[serde(rename = "targetPath")] target_path: String,
    description: String,
});
plain!(ExportAgentsResponse {
    #[serde(rename = "zipPath")] zip_path: String,
    #[serde(rename = "zipFile")] zip_file: String,
    #[serde(rename = "zipDirectory")] zip_directory: String,
    #[serde(rename = "agentsDir")] agents_dir: String,
    #[serde(rename = "createdAt")] created_at: String,
});
plain!(PullAgentRequest { name: String });
plain!(PullAgentResponse { name: String, description: String });
plain!(PushAgentRequest { filepath: String, tag: String });
plain!(PushAgentResponse { filepath: String, tag: String, digest: String });
plain!(DeleteAgentRequest { file_path: String });
plain!(DeleteAgentResponse { #[serde(rename = "filePath")] file_path: String });
plain!(UpdateSessionTitleRequest { title: String });
plain!(ForkSessionRequest { user_message_index: i64 });
plain!(SetSessionStarredRequest { starred: bool });
plain!(BatchDeleteSessionsRequest { session_ids: Vec<String> });
plain!(HealthResponse { status: String, version: String });
plain!(DesktopTokenResponse { token: String });
plain!(FollowUpResponse { status: String, duplicate: bool });
plain!(SteerSessionRequest { messages: Vec<Message> });

/// Go `EditAgentConfigRequest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct EditAgentConfigRequest {
    #[serde(default)]
    pub agent_config: ruagent_config::latest::Config,
    #[serde(default)]
    pub filename: String,
}

/// One entry of the sessions list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionsResponse {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub num_messages: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub streaming: bool,
}

/// Detailed session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionResponse {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<SessionMessage>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub tools_approved: bool,
    #[serde(default, skip_serializing_if = "is_legacy")]
    pub safety_policy: SafetyPolicy,
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionsConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unpriced: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct UpdateSessionPermissionsRequest {
    /// Go `*PermissionsConfig` without omitempty: `null` when unset.
    pub permissions: Option<PermissionsConfig>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct UpdateSessionSafetyPolicyRequest {
    #[serde(default)]
    pub safety_policy: SafetyPolicy,
}

/// Confirmation: approve, approve-balanced, approve-autonomous, approve-tool,
/// reject (plus deprecated aliases).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ResumeSessionRequest {
    #[serde(default)]
    pub confirmation: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ResumeElicitationRequest {
    #[serde(default)]
    pub action: String,
    /// Go `map[string]any` without omitempty: `null` when absent.
    #[serde(default)]
    pub content: Option<serde_json::Map<String, Value>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub elicitation_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct UpdateSessionTitleResponse {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub title_version: i64,
    #[serde(default, skip_serializing_if = "TitleSource::is_unset")]
    pub title_source: TitleSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AddMessageRequest {
    #[serde(default)]
    pub message: Option<SessionMessage>,
}

pub type UpdateMessageRequest = AddMessageRequest;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AddSummaryRequest {
    #[serde(default)]
    pub summary: String,
    /// Legacy wire name for `first_kept_entry`.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub first_kept_entry: i64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub cost: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unpriced: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct UpdateSessionTokensRequest {
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub cost: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BatchDeleteSessionsResponse {
    pub deleted_count: i64,
    pub failed_count: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BatchExportSessionsRequest {
    #[serde(default)]
    pub session_ids: Vec<String>,
    /// "json" (default) or "zip".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BatchExportSessionsResponse {
    pub export_format: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub data_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file_path: String,
    pub session_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReadyResponse {
    pub ready: bool,
    pub active_sessions: i64,
    pub store_connected: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub toolset_health: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub latest_error: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QueueDepth {
    pub depth: usize,
    pub capacity: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QueueDepthResponse {
    pub steer: QueueDepth,
    pub followup: QueueDepth,
}

/// Runtime state snapshot for late-joining SSE consumers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionStatusResponse {
    pub id: String,
    pub title: String,
    pub streaming: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub num_messages: i64,
}

/// Full session state plus the last `/events` sequence number, so a client
/// can tail `/events?since=<last_event_seq>` without a gap.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshotResponse {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub title_version: i64,
    #[serde(default, skip_serializing_if = "TitleSource::is_unset")]
    pub title_source: TitleSource,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    /// Go slice without omitempty: `null` when nil, `[]` when empty.
    pub messages: Option<Vec<SessionMessage>>,
    pub tools_approved: bool,
    #[serde(default, skip_serializing_if = "is_legacy")]
    pub safety_policy: SafetyPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionsConfig>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub streaming: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    pub last_event_seq: u64,
    pub cost: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unpriced: bool,
}

/// Body of `POST /api/sessions/:id/agent/:agent[/:agent_name]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RunAgentRequest {
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}

#[cfg(test)]
mod tests;
