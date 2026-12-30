//! Port of docker-agent `pkg/chat/chat.go` (subset needed by the core loop).

use serde::{Deserialize, Serialize};

use crate::tools::{FunctionCall, Tool, ToolCall};

mod provider_message;
pub use provider_message::{
    active_tool_loop_start, attach_provider_state, has_own_raw_content, replayable_provider_state,
    visible_content_hash,
};

// Ports of docker-agent pkg/chat helpers (attach.go, image.go,
// image_metadata.go, base64_bounded.go, data_uri.go, chat.go:318-516).
mod attach;
mod base64_bounded;
mod data_uri;
mod display_name;
mod image;
mod image_metadata;
mod mime;
mod tool_result;

pub use attach::{process_attachment_with_metadata, AttachError};
pub use base64_bounded::{decode_base64_bounded, Base64BoundedError};
pub use data_uri::DataUriError;
pub use display_name::{sanitize_display_name, truncate_utf8_bytes, MAX_SANITIZED_FIELD_BYTES};
pub use image::{resize_image, validate_image_dimensions, ImageConfig, ResizeImageError};
pub use image_metadata::{
    detect_mime_type_by_content, format_dimension_note, ImageResizeResult, MAX_IMAGE_BYTES,
    MAX_IMAGE_DIMENSION,
};
pub use mime::{
    detect_content_type, detect_mime_type, is_image_file, is_image_mime_type,
    is_supported_mime_type, is_text_file, read_file_for_inline, ReadFileForInlineError,
};
pub use tool_result::{
    build_tool_result_multi_content, summary_message_content, tool_document_part,
    visible_assistant_content,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    #[default]
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessagePartType {
    Text,
    ImageUrl,
    File,
    Document,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageUrlDetail {
    High,
    Low,
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MessageImageUrl {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<ImageUrlDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MessageFile {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MessagePart {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none", default)]
    pub kind: Option<MessagePartType>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<MessageImageUrl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<MessageFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<Document>,
}

/// Go `chat.MaxInlineBinarySize`.
pub const MAX_INLINE_BINARY_SIZE: usize = 20 * 1024 * 1024;

/// Go `chat.MaxInlineFileSize` (chat.go:19): max size of a text file that can
/// be inlined into a message.
pub const MAX_INLINE_FILE_SIZE: usize = 5 * 1024 * 1024;

/// Go `chat.ArtifactRootKind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactRootKind {
    Workspace,
}

/// Go `chat.DocumentSource`: exactly one of the fields should be set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DocumentSource {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub inline_text: String,
    /// Go `[]byte` → base64 string in JSON.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "base64_bytes")]
    pub inline_data: Vec<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artifact_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_root: Option<ArtifactRootKind>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artifact_owner_session_id: String,
}

/// Go `chat.Document`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Document {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub size: i64,
    #[serde(default)]
    pub source: DocumentSource,
}

mod base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = Option::<String>::deserialize(d)?.unwrap_or_default();
        base64::engine::general_purpose::STANDARD
            .decode(s)
            .map_err(serde::de::Error::custom)
    }
}

/// Go `chat.FinishReason` is a string type, so unknown provider values pass through as `Other`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    Refusal,
    Null,
    Other(String),
}

impl FinishReason {
    pub fn as_str(&self) -> &str {
        match self {
            FinishReason::Stop => "stop",
            FinishReason::Length => "length",
            FinishReason::ToolCalls => "tool_calls",
            FinishReason::Refusal => "refusal",
            FinishReason::Null => "null",
            FinishReason::Other(s) => s,
        }
    }
}

impl From<&str> for FinishReason {
    fn from(s: &str) -> Self {
        match s {
            "stop" => FinishReason::Stop,
            "length" => FinishReason::Length,
            "tool_calls" => FinishReason::ToolCalls,
            "refusal" => FinishReason::Refusal,
            "null" => FinishReason::Null,
            other => FinishReason::Other(other.to_string()),
        }
    }
}

impl Serialize for FinishReason {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FinishReason {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(FinishReason::from(String::deserialize(d)?.as_str()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cached_input_tokens: i64,
    #[serde(default, rename = "cached_write_tokens")]
    pub cache_write_tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reasoning_tokens: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub service_tier: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub input_unreported: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub output_unreported: bool,
}

impl Usage {
    pub fn prompt_tokens(&self) -> i64 {
        self.input_tokens + self.cached_input_tokens + self.cache_write_tokens
    }

    pub fn add(&mut self, other: Option<&Usage>) {
        let Some(o) = other else { return };
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cached_input_tokens += o.cached_input_tokens;
        self.cache_write_tokens += o.cache_write_tokens;
        self.reasoning_tokens += o.reasoning_tokens;
        self.input_unreported |= o.input_unreported;
        self.output_unreported |= o.output_unreported;
    }
}

/// Ordered Responses API output kept for stateless continuation (`pkg/chat/openai.go`).
/// `source` scopes the opaque state to the originating provider and model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct OpenAIResponse {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output: Vec<serde_json::Value>,
}

/// Raw-state format this build writes and reads (`ProviderStateVersion` in Go).
pub const PROVIDER_STATE_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CacheDiagnostics {
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub missed_input_tokens: i64,
}

/// An assistant response exactly as the provider returned it, replayed in wire order
/// while still valid (`pkg/chat/provider_message.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderState {
    #[serde(default)]
    pub provider: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub version: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_diagnostics: Option<CacheDiagnostics>,
    /// Raw provider content (Go `json.RawMessage`, not omitempty).
    #[serde(default)]
    pub content: serde_json::Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_context: Option<serde_json::Value>,
}

/// Prefix of the synthetic user message that carries a compaction summary into the prompt.
pub const SUMMARY_MESSAGE_PREFIX: &str = "Session Summary: ";

/// Outcome of a provider-native conversation compaction (`pkg/chat/compaction.go`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CompactionResult {
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_context: Option<serde_json::Value>,
    #[serde(default)]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub iterations: Vec<Usage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Message {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message_id: String,
    #[serde(default)]
    pub role: MessageRole,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub multi_content: Vec<MessagePart>,
    /// User message delivered by a tool (background job, MCP event, webhook,
    /// or schedule) rather than written by the user (Go `Recall`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub recall: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning_content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking_signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_call: Option<FunctionCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_definitions: Vec<Tool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_call_id: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub cost: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<FinishReason>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub cache_control: bool,
    /// System reminder for this turn only (Go `TurnScoped`); request-assembly
    /// state like `cache_control`, ignored on non-system messages.
    #[serde(default, skip_serializing_if = "is_false")]
    pub turn_scoped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_response: Option<OpenAIResponse>,
    /// Raw provider response replayed while still valid (Go `ProviderState`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_state: Option<ProviderState>,
    /// Set on the synthetic compaction-summary message (Go `Compaction`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<CompactionResult>,
    /// Display metadata kept out of model input (Go `ToolResultMeta any`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_result_meta: Option<serde_json::Value>,
    /// Given for this request only: nothing may persist it (`Message.Unstored` in Go).
    #[serde(default, skip_serializing_if = "is_false")]
    pub unstored: bool,
}

/// Reports whether a request carries an [`Message::unstored`] message.
pub fn has_unstored(messages: &[Message]) -> bool {
    messages.iter().any(|m| m.unstored)
}

impl Message {
    pub fn new(role: MessageRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            ..Default::default()
        }
    }
    pub fn system(content: impl Into<String>) -> Self {
        Self::new(MessageRole::System, content)
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(MessageRole::User, content)
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(MessageRole::Assistant, content)
    }
    pub fn tool_result(
        tool_call_id: impl Into<String>,
        content: impl Into<String>,
        is_error: bool,
    ) -> Self {
        Self {
            role: MessageRole::Tool,
            content: content.into(),
            tool_call_id: tool_call_id.into(),
            is_error,
            ..Default::default()
        }
    }
}

/// Go `chat.MediaDelta` (`pkg/chat/media.go`): carries complete
/// provider-generated bytes through the internal stream accumulator. It is not
/// a persisted assistant-message representation or a progressive binary
/// presentation event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MediaDelta {
    /// Complete provider-generated payload (Go `[]byte` → base64 string in
    /// JSON).
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "base64_bytes")]
    pub data: Vec<u8>,
    /// The media's MIME type as reported by the provider (e.g. "image/png").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mime_type: String,
    /// Optional provider-supplied display hint, not a trusted path.
    /// Materialization chooses a fallback when no usable name is available.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Untrusted. Marker paths take precedence; prompt-filename fallback
    /// applies only to exactly one returned image without a marker.
    /// Materialization redirects paths outside the workspace to a sanitized
    /// workspace basename. Empty paths use the provider name, then a generic
    /// name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub requested_path: String,
    /// Byte length of `data` for downstream metadata.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub size: i64,
}

/// Streaming delta. Tool call deltas arrive in fragments and are merged by index/id
/// in the runtime, mirroring docker-agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MessageDelta {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning_content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking_signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_call: Option<FunctionCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_response: Option<OpenAIResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_state: Option<ProviderState>,
    /// Provider-generated binary content (e.g. inline image blobs) streamed
    /// alongside or instead of text. A single chunk can carry more than one
    /// blob (e.g. Gemini returning multiple inline parts across candidates in
    /// one chunk), so this is a slice rather than a scalar (Go `Media`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<MediaDelta>,
    /// Point where the provider handed the turn to a fallback model; work
    /// streamed before it is superseded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_fallback: Option<ServerFallback>,
}

/// Go `chat.ServerFallback`: a provider-side handoff within one response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ServerFallback {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
}

/// Go `chat.UsageAttempt`: one model's share of a response a server fallback
/// spread across models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UsageAttempt {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub billed: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dispatched: bool,
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cached_input_tokens: i64,
    #[serde(default, rename = "cached_write_tokens")]
    pub cache_write_tokens: i64,
}

impl UsageAttempt {
    pub fn usage(&self) -> Usage {
        Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cached_input_tokens: self.cached_input_tokens,
            cache_write_tokens: self.cache_write_tokens,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MessageStreamChoice {
    #[serde(default)]
    pub index: i64,
    #[serde(default)]
    pub delta: MessageDelta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<FinishReason>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MessageStreamResponse {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub object: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub choices: Vec<MessageStreamChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Per-model usage when a server fallback spread the response across
    /// models; `usage` describes only the last one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usage_attempts: Vec<UsageAttempt>,
    /// Billed before generating; only matters when the stream fails before `usage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_usage: Option<Usage>,
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(n: &i64) -> bool {
    *n == 0
}
fn is_zero_f64(n: &f64) -> bool {
    *n == 0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn new_stream_fields_follow_go_json_tags() {
        let empty = serde_json::to_value(MessageStreamResponse::default()).unwrap();
        assert!(empty.get("usage_attempts").is_none() && empty.get("start_usage").is_none());
        assert!(serde_json::to_value(Message::default())
            .unwrap()
            .get("turn_scoped")
            .is_none());

        let resp = MessageStreamResponse {
            usage_attempts: vec![UsageAttempt {
                model: "a".into(),
                billed: true,
                ..Default::default()
            }],
            start_usage: Some(Usage::default()),
            choices: vec![MessageStreamChoice {
                delta: MessageDelta {
                    server_fallback: Some(ServerFallback {
                        from: "a".into(),
                        to: "b".into(),
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let v = serde_json::to_value(&resp).unwrap();
        assert_eq!(
            v["usage_attempts"][0],
            serde_json::json!({"model": "a", "billed": true, "input_tokens": 0, "output_tokens": 0,
                "cached_input_tokens": 0, "cached_write_tokens": 0})
        );
        assert_eq!(
            v["choices"][0]["delta"]["server_fallback"],
            serde_json::json!({"from": "a", "to": "b"})
        );
        assert!(v["start_usage"].is_object());
        let m = Message {
            turn_scoped: true,
            ..Default::default()
        };
        assert_eq!(serde_json::to_value(&m).unwrap()["turn_scoped"], true);
        assert_eq!(
            serde_json::from_value::<MessageStreamResponse>(v).unwrap(),
            resp
        );
    }

    #[test]
    fn usage_prompt_tokens_sums_cached_and_write() {
        let u = Usage {
            input_tokens: 10,
            cached_input_tokens: 5,
            cache_write_tokens: 2,
            ..Default::default()
        };
        assert_eq!(u.prompt_tokens(), 17);
    }

    #[test]
    fn usage_add_none_is_noop() {
        let mut u = Usage {
            input_tokens: 1,
            ..Default::default()
        };
        u.add(None);
        assert_eq!(u.input_tokens, 1);
    }

    #[test]
    fn usage_add_accumulates_and_ors_flags() {
        let mut u = Usage {
            input_tokens: 1,
            output_tokens: 2,
            ..Default::default()
        };
        u.add(Some(&Usage {
            input_tokens: 3,
            output_tokens: 4,
            reasoning_tokens: 5,
            output_unreported: true,
            ..Default::default()
        }));
        assert_eq!(
            (u.input_tokens, u.output_tokens, u.reasoning_tokens),
            (4, 6, 5)
        );
        assert!(u.output_unreported);
        assert!(!u.input_unreported);
    }

    #[test]
    fn message_json_matches_go_tags() {
        let m = Message::tool_result("call_1", "ok", true);
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"role":"tool","content":"ok","tool_call_id":"call_1","is_error":true})
        );
    }

    #[test]
    fn message_content_always_serialized_even_when_empty() {
        let v = serde_json::to_value(Message::assistant("")).unwrap();
        assert_eq!(v, serde_json::json!({"role":"assistant","content":""}));
    }

    #[test]
    fn message_recall_follows_go_omitempty() {
        // Go: Recall bool `json:"recall,omitempty"` (pkg/chat/chat.go:65).
        let plain = Message::user("hi");
        assert!(serde_json::to_value(&plain)
            .unwrap()
            .get("recall")
            .is_none());

        let m = Message {
            role: MessageRole::User,
            content: "done".into(),
            recall: true,
            ..Default::default()
        };
        let s = serde_json::to_string(&m).unwrap();
        assert!(s.contains(r#""recall":true"#));
        assert_eq!(serde_json::from_str::<Message>(&s).unwrap(), m);

        // Messages stored before the field existed deserialize with recall=false.
        let legacy = serde_json::json!({"role": "user", "content": "hi"});
        assert!(!serde_json::from_value::<Message>(legacy).unwrap().recall);

        // An explicit false is accepted and omitted again on re-serialization.
        let explicit_false: Message =
            serde_json::from_value(serde_json::json!({"recall": false})).unwrap();
        assert!(!explicit_false.recall);
        assert!(serde_json::to_value(&explicit_false)
            .unwrap()
            .get("recall")
            .is_none());
    }

    #[test]
    fn message_roundtrip_with_tool_calls() {
        let m = Message {
            role: MessageRole::Assistant,
            tool_calls: vec![ToolCall::function("c1", "shell", r#"{"cmd":"ls"}"#)],
            finish_reason: Some(FinishReason::ToolCalls),
            ..Default::default()
        };
        let s = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&s).unwrap(), m);
        assert!(s.contains(r#""finish_reason":"tool_calls""#));
    }

    #[test]
    fn finish_reason_known_and_unknown_roundtrip() {
        for (raw, want) in [
            ("stop", FinishReason::Stop),
            ("length", FinishReason::Length),
            ("tool_calls", FinishReason::ToolCalls),
            ("refusal", FinishReason::Refusal),
            ("null", FinishReason::Null),
            (
                "content_filter",
                FinishReason::Other("content_filter".into()),
            ),
            ("", FinishReason::Other(String::new())),
        ] {
            let got: FinishReason = serde_json::from_value(serde_json::json!(raw)).unwrap();
            assert_eq!(got, want, "parse {raw:?}");
            assert_eq!(
                serde_json::to_value(&got).unwrap(),
                serde_json::json!(raw),
                "emit {raw:?}"
            );
        }
    }

    #[test]
    fn delta_function_call_omitted_when_none() {
        let v = serde_json::to_value(MessageDelta::default()).unwrap();
        assert!(v.get("function_call").is_none());
    }

    #[test]
    fn document_inline_data_is_base64_like_go_bytes() {
        let d = Document {
            name: "a.pdf".into(),
            mime_type: "application/pdf".into(),
            size: 3,
            source: DocumentSource {
                inline_data: vec![1, 2, 3],
                ..Default::default()
            },
        };
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["source"]["inline_data"], "AQID");
        assert_eq!(serde_json::from_value::<Document>(v).unwrap(), d);
    }

    #[test]
    fn document_empty_source_omits_fields_and_bad_base64_errors() {
        let v = serde_json::to_value(Document::default()).unwrap();
        assert_eq!(v, serde_json::json!({"name":"","mime_type":"","source":{}}));
        let bad = serde_json::json!({"name":"x","mime_type":"y","source":{"inline_data":"!!"}});
        assert!(serde_json::from_value::<Document>(bad).is_err());
    }

    #[test]
    fn message_part_document_type_tag() {
        let p = MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: Some(Document::default()),
        };
        assert_eq!(serde_json::to_value(&p).unwrap()["type"], "document");
    }

    #[test]
    fn usage_cache_write_uses_go_field_name() {
        let v = serde_json::to_value(Usage {
            cache_write_tokens: 3,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(v["cached_write_tokens"], 3);
    }

    #[test]
    fn media_delta_json_matches_go_tags() {
        let md = MediaDelta {
            data: vec![1, 2, 3],
            mime_type: "image/png".into(),
            name: "diagram.png".into(),
            requested_path: "out/diagram.png".into(),
            size: 3,
        };
        let v = serde_json::to_value(&md).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "data": "AQID",
                "mime_type": "image/png",
                "name": "diagram.png",
                "requested_path": "out/diagram.png",
                "size": 3,
            })
        );
        assert_eq!(serde_json::from_value::<MediaDelta>(v).unwrap(), md);
    }

    #[test]
    fn media_delta_empty_fields_are_omitted_like_go_omitempty() {
        let v = serde_json::to_value(MediaDelta::default()).unwrap();
        assert_eq!(v, serde_json::json!({}));
        let partial = MediaDelta {
            data: vec![9],
            size: 1,
            ..Default::default()
        };
        let v = serde_json::to_value(&partial).unwrap();
        assert_eq!(v, serde_json::json!({"data": "CQ==", "size": 1}));
        assert_eq!(serde_json::from_value::<MediaDelta>(v).unwrap(), partial);
    }

    #[test]
    fn message_delta_media_omitted_when_empty_and_roundtrips() {
        let v = serde_json::to_value(MessageDelta::default()).unwrap();
        assert!(v.get("media").is_none());

        let d = MessageDelta {
            media: vec![
                MediaDelta {
                    data: vec![0xFF, 0xD8, 0xFF],
                    mime_type: "image/jpeg".into(),
                    size: 3,
                    ..Default::default()
                },
                MediaDelta {
                    mime_type: "image/png".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["media"].as_array().unwrap().len(), 2);
        assert_eq!(v["media"][0]["data"], "/9j/");
        assert_eq!(v["media"][0]["mime_type"], "image/jpeg");
        assert_eq!(v["media"][1]["mime_type"], "image/png");
        assert!(v["media"][1].get("data").is_none());
        assert_eq!(serde_json::from_value::<MessageDelta>(v).unwrap(), d);
    }

    #[test]
    fn message_delta_without_media_deserializes_to_empty() {
        // Wire compatibility: peers that do not send "media" still parse.
        let d: MessageDelta = serde_json::from_value(serde_json::json!({
            "role": "assistant",
            "content": "hi",
        }))
        .unwrap();
        assert_eq!(d.role, "assistant");
        assert_eq!(d.content, "hi");
        assert!(d.media.is_empty());
    }
}
