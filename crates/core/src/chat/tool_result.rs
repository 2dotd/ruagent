//! Ports of docker-agent `pkg/chat/tool_result.go`, `compaction.go` (the
//! `SummaryMessageContent` / `ReplayableCompaction` helpers) and
//! `visible_content.go`.

use super::{
    decode_base64_bounded, detect_mime_type_by_content, Base64BoundedError, CompactionResult,
    Document, DocumentSource, ImageUrlDetail, Message, MessageImageUrl, MessagePart,
    MessagePartType, MAX_INLINE_BINARY_SIZE, SUMMARY_MESSAGE_PREFIX,
};
use crate::tools::{DocumentContent, MediaContent};

/// Go `chat.SummaryMessageContent`: the readable content of the synthetic
/// user message that carries a compaction summary.
pub fn summary_message_content(summary: &str) -> String {
    format!("{SUMMARY_MESSAGE_PREFIX}{summary}")
}

impl Message {
    /// Go `Message.ReplayableCompaction`: the compaction block `provider`
    /// may replay verbatim, or `None` when the message no longer reads as
    /// the summary (a redaction or user edit must not be undone by replay).
    pub fn replayable_compaction(&self, provider: &str) -> Option<&CompactionResult> {
        let c = self.compaction.as_ref()?;
        if c.provider != provider || block_is_empty(c.block.as_ref()) {
            return None;
        }
        if !self.multi_content.is_empty() || self.content != summary_message_content(&c.summary) {
            return None;
        }
        Some(c)
    }
}

// Go checks `len(json.RawMessage) == 0`; a JSON `null` decodes to `None` here.
fn block_is_empty(block: Option<&serde_json::Value>) -> bool {
    matches!(block, None | Some(serde_json::Value::Null))
}

/// Go `chat.VisibleAssistantContent`: drops everything from the first
/// `<tool_call>` marker, mirroring the live stream's XML tool-call suppression.
pub fn visible_assistant_content(content: &str) -> &str {
    content
        .split_once("<tool_call>")
        .map_or(content, |(visible, _)| visible)
}

/// Go `chat.BuildToolResultMultiContent`: text first, then documents, then
/// images as inline data URIs.
pub fn build_tool_result_multi_content(
    text: &str,
    images: &[MediaContent],
    documents: &[DocumentContent],
) -> Vec<MessagePart> {
    let mut parts = Vec::with_capacity(1 + documents.len() + images.len());
    parts.push(MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.to_string(),
        ..Default::default()
    });
    parts.extend(documents.iter().filter_map(tool_document_part));
    parts.extend(images.iter().map(|img| MessagePart {
        kind: Some(MessagePartType::ImageUrl),
        image_url: Some(MessageImageUrl {
            url: format!("data:{};base64,{}", img.mime_type, img.data),
            detail: Some(ImageUrlDetail::Auto),
        }),
        ..Default::default()
    }));
    parts
}

/// Go `chat.ToolDocumentPart`: converts a tool-returned document into a chat
/// document part; `None` when the payload is empty or malformed.
pub fn tool_document_part(content: &DocumentContent) -> Option<MessagePart> {
    let mut doc = Document {
        name: if content.name.is_empty() {
            "document".into()
        } else {
            content.name.clone()
        },
        mime_type: content.mime_type.clone(),
        ..Default::default()
    };
    if !content.text.is_empty() {
        doc.size = content.text.len() as i64;
        doc.source = DocumentSource {
            inline_text: content.text.clone(),
            ..Default::default()
        };
        if doc.mime_type.is_empty() {
            doc.mime_type = "text/plain".into();
        }
    } else if !content.data.is_empty() {
        let data = match decode_base64_bounded(&content.data, MAX_INLINE_BINARY_SIZE) {
            Ok(d) => d,
            Err(Base64BoundedError::TooLarge) => {
                tracing::warn!(
                    name = %content.name,
                    mime = %content.mime_type,
                    encoded_bytes = content.data.len(),
                    limit = MAX_INLINE_BINARY_SIZE,
                    "Dropping tool document with oversized base64 payload"
                );
                return None;
            }
            Err(e) => {
                tracing::warn!(
                    name = %content.name,
                    mime = %content.mime_type,
                    error = %e,
                    "Dropping tool document with invalid base64 payload"
                );
                return None;
            }
        };
        doc.size = data.len() as i64;
        if doc.mime_type.is_empty() {
            doc.mime_type = detect_mime_type_by_content(&data);
        }
        doc.source = DocumentSource {
            inline_data: data,
            ..Default::default()
        };
    } else {
        return None;
    }
    Some(MessagePart {
        kind: Some(MessagePartType::Document),
        document: Some(doc),
        ..Default::default()
    })
}
