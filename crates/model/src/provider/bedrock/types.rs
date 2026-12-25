//! Converse API wire types: the request-side unions of
//! `bedrockruntime/types` (Go) as Rust enums with JSON encoders.
//!
//! Member names follow the Bedrock Runtime JSON wire format verified against
//! the SDK schema (`schemas.go`: `ContentBlock_text`, `ContentBlock_image`,
//! `ContentBlock_document`, `ContentBlock_toolUse`, `ContentBlock_toolResult`,
//! `ContentBlock_cachePoint`, `ContentBlock_reasoningContent`, `Tool_toolSpec`,
//! `Tool_cachePoint`, `SystemContentBlock_*`, `Message_role/content`).
//! Blob members (`bytes`) are base64 strings on the wire.

use base64::Engine;
use serde_json::{json, Value};

/// Go `types.ImageFormat` (the four Bedrock accepts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
    Gif,
    Webp,
}

impl ImageFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            ImageFormat::Jpeg => "jpeg",
            ImageFormat::Png => "png",
            ImageFormat::Gif => "gif",
            ImageFormat::Webp => "webp",
        }
    }
}

/// Go `types.DocumentFormat` — only PDF is produced by this port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentFormat {
    Pdf,
}

impl DocumentFormat {
    pub fn as_str(&self) -> &'static str {
        "pdf"
    }
}

/// Go `types.ContentBlock` union (request side).
#[derive(Debug, Clone, PartialEq)]
pub enum ContentBlock {
    Text(String),
    Image {
        format: ImageFormat,
        bytes: Vec<u8>,
    },
    Document {
        name: String,
        format: DocumentFormat,
        bytes: Vec<u8>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// Go `ReasoningContentBlockMemberReasoningText`.
    ReasoningText {
        text: String,
        signature: String,
    },
    /// Go `ReasoningContentBlockMemberRedactedContent`.
    RedactedContent(Vec<u8>),
    /// Go `ContentBlockMemberCachePoint`.
    CachePoint,
    /// Go `ContentBlockMemberToolResult` (grouped tool results in a user message).
    ToolResult(ToolResultBlock),
}

impl ContentBlock {
    pub fn to_json(&self) -> Value {
        match self {
            ContentBlock::Text(t) => json!({"text": t}),
            ContentBlock::Image { format, bytes } => json!({
                "image": {"format": format.as_str(), "source": {"bytes": encode(bytes)}},
            }),
            ContentBlock::Document {
                name,
                format,
                bytes,
            } => json!({
                "document": {"format": format.as_str(), "name": name, "source": {"bytes": encode(bytes)}},
            }),
            ContentBlock::ToolUse { id, name, input } => json!({
                "toolUse": {"toolUseId": id, "name": name, "input": input},
            }),
            ContentBlock::ReasoningText { text, signature } => json!({
                "reasoningContent": {"reasoningText": {"text": text, "signature": signature}},
            }),
            ContentBlock::RedactedContent(bytes) => json!({
                "reasoningContent": {"redactedContent": encode(bytes)},
            }),
            ContentBlock::CachePoint => json!({"cachePoint": {"type": "default"}}),
            ContentBlock::ToolResult(tr) => tr.to_json(),
        }
    }
}

/// Go `types.ToolResultContentBlock` union.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolResultContentBlock {
    Text(String),
    Image {
        format: ImageFormat,
        bytes: Vec<u8>,
    },
    Document {
        name: String,
        format: DocumentFormat,
        bytes: Vec<u8>,
    },
}

impl ToolResultContentBlock {
    pub fn to_json(&self) -> Value {
        match self {
            ToolResultContentBlock::Text(t) => json!({"text": t}),
            ToolResultContentBlock::Image { format, bytes } => json!({
                "image": {"format": format.as_str(), "source": {"bytes": encode(bytes)}},
            }),
            ToolResultContentBlock::Document {
                name,
                format,
                bytes,
            } => json!({
                "document": {"format": format.as_str(), "name": name, "source": {"bytes": encode(bytes)}},
            }),
        }
    }
}

/// Go `types.ToolResultBlock`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResultBlock {
    pub tool_use_id: String,
    pub content: Vec<ToolResultContentBlock>,
}

impl ToolResultBlock {
    pub fn to_json(&self) -> Value {
        json!({
            "toolResult": {
                "toolUseId": self.tool_use_id,
                "content": self.content.iter().map(|b| b.to_json()).collect::<Vec<_>>(),
            },
        })
    }
}

/// Go `types.SystemContentBlock` union.
#[derive(Debug, Clone, PartialEq)]
pub enum SystemBlock {
    Text(String),
    CachePoint,
}

impl SystemBlock {
    pub fn to_json(&self) -> Value {
        match self {
            SystemBlock::Text(t) => json!({"text": t}),
            SystemBlock::CachePoint => json!({"cachePoint": {"type": "default"}}),
        }
    }
}

/// Go `types.ConversationRole`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationRole {
    User,
    Assistant,
}

impl ConversationRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConversationRole::User => "user",
            ConversationRole::Assistant => "assistant",
        }
    }
}

/// Go `types.Message`.
#[derive(Debug, Clone, PartialEq)]
pub struct ConverseMessage {
    pub role: ConversationRole,
    pub content: Vec<ContentBlock>,
}

impl ConverseMessage {
    pub fn to_json(&self) -> Value {
        json!({
            "role": self.role.as_str(),
            "content": self.content.iter().map(|b| b.to_json()).collect::<Vec<_>>(),
        })
    }
}

pub(crate) fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Decodes a wire base64 blob; strict standard alphabet with padding, plus
/// the URL-safe alphabet as a lenient fallback (AWS blobs are standard, but
/// a few services emit URL-safe).
pub(crate) fn decode(b64: &str) -> Option<Vec<u8>> {
    let engine = base64::engine::general_purpose::STANDARD;
    engine
        .decode(b64)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(b64))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(b64))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(b64))
        .ok()
}
