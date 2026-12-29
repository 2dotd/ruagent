//! Port of `oaistream/messages.go`: `chat::Message` → Chat Completions
//! message params, and the consecutive system/user merge.

use ruagent_core::chat::{Document, Message, MessagePart, MessagePartType, MessageRole};

use super::attachments::OpenAIDocuments;
use super::types::{
    AssistantMessage, ChatMessage, Content, ContentPart, FunctionCallParam, ToolCallParam,
};
use crate::modelinfo::ModelCapabilities;

fn detail_str(p: &ruagent_core::chat::MessageImageUrl) -> String {
    p.detail
        .and_then(|d| serde_json::to_value(d).ok())
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Seam for Go `convertDocumentWithCaps` (`attachment.Decide` routing). The
/// `pkg/attachment` port is pending, so the default drops every document with
/// a warning (Go's behaviour for an unsupported document).
pub trait DocumentConverter: Send + Sync {
    fn convert(&self, doc: &Document, mc: &ModelCapabilities) -> Vec<ContentPart>;
}

/// Default [`DocumentConverter`] until `pkg/attachment` lands.
pub struct DropDocuments;

impl DocumentConverter for DropDocuments {
    fn convert(&self, doc: &Document, _mc: &ModelCapabilities) -> Vec<ContentPart> {
        tracing::warn!(doc = %doc.name, "attachment dropped: document attachments are not supported yet");
        Vec::new()
    }
}

/// Go `convertMultiContentWithCaps` / `ConvertMultiContent`.
pub fn convert_multi_content(parts: &[MessagePart], mc: &ModelCapabilities) -> Vec<ContentPart> {
    convert_multi_content_with(parts, mc, &OpenAIDocuments)
}

pub fn convert_multi_content_with(
    parts: &[MessagePart],
    mc: &ModelCapabilities,
    docs: &dyn DocumentConverter,
) -> Vec<ContentPart> {
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        match part.kind {
            Some(MessagePartType::Text) => out.push(ContentPart::text(&part.text)),
            Some(MessagePartType::ImageUrl) => {
                if let Some(img) = &part.image_url {
                    out.push(ContentPart::image(&img.url, detail_str(img)));
                }
            }
            Some(MessagePartType::Document) => {
                if let Some(doc) = &part.document {
                    out.extend(docs.convert(doc, mc));
                }
            }
            _ => {}
        }
    }
    out
}

fn text_parts(parts: &[MessagePart]) -> Vec<ContentPart> {
    parts
        .iter()
        .filter(|p| p.kind == Some(MessagePartType::Text))
        .map(|p| ContentPart::text(&p.text))
        .collect()
}

/// Go `ConvertMessagesWithCaps`.
pub fn convert_messages(messages: &[Message], mc: &ModelCapabilities) -> Vec<ChatMessage> {
    convert_messages_with_transform(messages, mc, None)
}

pub type Transform<'a> = &'a mut dyn FnMut(usize, &mut Vec<ChatMessage>);

/// Go `ConvertMessagesWithTransform`: the transform sees each source
/// message's converted items (reply first, then generated attachment
/// messages) before tool attachments are deferred.
pub fn convert_messages_with_transform(
    messages: &[Message],
    mc: &ModelCapabilities,
    transform: Option<Transform<'_>>,
) -> Vec<ChatMessage> {
    convert_messages_full(messages, mc, &OpenAIDocuments, transform)
}

/// [`convert_messages_with_transform`] with an explicit document converter.
pub fn convert_messages_full(
    messages: &[Message],
    mc: &ModelCapabilities,
    docs: &dyn DocumentConverter,
    mut transform: Option<Transform<'_>>,
) -> Vec<ChatMessage> {
    let mut out = Vec::with_capacity(messages.len());
    let mut deferred: Vec<ChatMessage> = Vec::new();
    for (i, msg) in messages.iter().enumerate() {
        // Invalid assistant turns (e.g. max_tokens reached) are skipped.
        if msg.role == MessageRole::Assistant
            && msg.tool_calls.is_empty()
            && msg.multi_content.is_empty()
            && msg.content.trim().is_empty()
            && msg.reasoning_content.trim().is_empty()
        {
            continue;
        }
        if msg.role != MessageRole::Tool {
            out.append(&mut deferred);
        }

        let mut attachments = Vec::new();
        let converted = match msg.role {
            MessageRole::System => ChatMessage::system(if msg.multi_content.is_empty() {
                Content::Text(msg.content.clone())
            } else {
                Content::Parts(text_parts(&msg.multi_content))
            }),
            MessageRole::User => ChatMessage::user(if msg.multi_content.is_empty() {
                Content::Text(msg.content.clone())
            } else {
                Content::Parts(convert_multi_content_with(&msg.multi_content, mc, docs))
            }),
            MessageRole::Assistant => ChatMessage::Assistant(convert_assistant(msg)),
            MessageRole::Tool => {
                let content = if msg.multi_content.is_empty() {
                    Content::Text(msg.content.clone())
                } else {
                    let mut texts = Vec::new();
                    for part in &msg.multi_content {
                        match part.kind {
                            Some(MessagePartType::Text) => {
                                texts.push(ContentPart::text(&part.text))
                            }
                            Some(MessagePartType::ImageUrl) => {
                                if let Some(img) = &part.image_url {
                                    attachments.push(ContentPart::image(&img.url, detail_str(img)));
                                }
                            }
                            Some(MessagePartType::Document) => {
                                if let Some(doc) = &part.document {
                                    attachments.extend(docs.convert(doc, mc));
                                }
                            }
                            _ => {}
                        }
                    }
                    if texts.is_empty() {
                        Content::Text(msg.content.clone())
                    } else {
                        Content::Parts(texts)
                    }
                };
                ChatMessage::Tool {
                    content,
                    tool_call_id: msg.tool_call_id.clone(),
                }
            }
        };

        let mut items = vec![converted];
        if !attachments.is_empty() {
            let mut parts = vec![ContentPart::text(format!(
                "Attached content from tool result (tool_call_id={}):",
                msg.tool_call_id
            ))];
            parts.extend(attachments);
            items.push(ChatMessage::user(parts));
        }
        if let Some(t) = transform.as_mut() {
            t(i, &mut items);
        }
        let mut rest = items.split_off(1);
        out.append(&mut items);
        // Every tool reply must precede the generated attachment messages.
        deferred.append(&mut rest);
    }
    out.append(&mut deferred);
    out
}

fn convert_assistant(msg: &Message) -> AssistantMessage {
    let mut a = AssistantMessage::default();
    if msg.multi_content.is_empty() {
        if !msg.content.is_empty() {
            a.content = Some(Content::Text(msg.content.clone()));
        }
    } else {
        let parts = text_parts(&msg.multi_content);
        if !parts.is_empty() {
            a.content = Some(Content::Parts(parts));
        }
    }
    // Replayed reasoning (#4363); non-standard, so Go sets it as an extra field.
    if !msg.reasoning_content.trim().is_empty() {
        a.reasoning_content = Some(msg.reasoning_content.clone());
    }
    if let Some(fc) = &msg.function_call {
        a.function_call = Some(FunctionCallParam {
            name: fc.name.clone(),
            arguments: fc.arguments.clone(),
        });
    }
    a.tool_calls = msg
        .tool_calls
        .iter()
        .map(|tc| ToolCallParam {
            id: tc.id.clone(),
            kind: "function",
            function: FunctionCallParam {
                name: tc.function.name.clone(),
                arguments: tc.function.arguments.clone(),
            },
        })
        .collect();
    // content is optional only with tool_calls; llama.cpp rejects neither.
    if a.content.is_none() && a.tool_calls.is_empty() {
        a.content = Some(Content::Text(String::new()));
    }
    a
}

enum Piece<'a> {
    Str(&'a str),
    Parts(&'a [ContentPart]),
}

fn piece(msg: &ChatMessage) -> Option<Piece<'_>> {
    let content = match msg {
        ChatMessage::System { content } | ChatMessage::User { content } => content,
        _ => return None,
    };
    match content {
        Content::Text(s) if !s.is_empty() => Some(Piece::Str(s)),
        Content::Parts(p) if !p.is_empty() => Some(Piece::Parts(p)),
        _ => None,
    }
}

/// Go `MergeConsecutiveMessages`: merges runs of system or user messages.
/// Part metadata (breakpoints) is a merge barrier, as in Go; message-level
/// `name`/extra fields do not exist on these params.
pub fn merge_consecutive_messages(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    let mut out = Vec::with_capacity(messages.len());
    let mut i = 0;
    while i < messages.len() {
        let role = messages[i].role();
        if role != "system" && role != "user" {
            out.push(messages[i].clone());
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < messages.len() && messages[j].role() == role {
            j += 1;
        }
        if j == i + 1 || has_merge_barrier(&messages[i..j]) {
            out.extend(messages[i..j].iter().cloned());
        } else {
            out.push(merge_run(&messages[i..j], role));
        }
        i = j;
    }
    out
}

/// Go `hasMergeBarrier`: part metadata (prompt-cache breakpoints) would be
/// lost by a rebuilt message.
fn has_merge_barrier(run: &[ChatMessage]) -> bool {
    run.iter().any(|m| match m {
        ChatMessage::System {
            content: Content::Parts(p),
        }
        | ChatMessage::User {
            content: Content::Parts(p),
        } => p.iter().any(ContentPart::has_metadata),
        _ => false,
    })
}

fn merge_run(run: &[ChatMessage], role: &str) -> ChatMessage {
    let mut text = String::new();
    let mut parts: Vec<ContentPart> = Vec::new();
    for msg in run {
        match piece(msg) {
            Some(Piece::Str(s)) => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(s);
            }
            Some(Piece::Parts(p)) => {
                if !text.is_empty() {
                    parts.push(ContentPart::text(std::mem::take(&mut text)));
                }
                if role == "system" {
                    parts.extend(
                        p.iter()
                            .filter(|x| matches!(x, ContentPart::Text { .. }))
                            .cloned(),
                    );
                } else {
                    parts.extend(p.iter().cloned());
                }
            }
            None => {}
        }
    }
    if !parts.is_empty() && !text.is_empty() {
        parts.push(ContentPart::text(text.clone()));
    }
    let content = if parts.is_empty() {
        Content::Text(text)
    } else {
        Content::Parts(parts)
    };
    if role == "system" {
        ChatMessage::system(content)
    } else {
        ChatMessage::user(content)
    }
}

#[cfg(test)]
mod tests;
