//! Port of `pkg/ahphost/chats/prompt.go`.

use std::io::Read;

use ruagent_core::chat::{DocumentSource, MessagePart, MessagePartType, MAX_INLINE_BINARY_SIZE};
use ruagent_platform::promptattach;
use ruagent_runtime::session;

use super::Chats;
use crate::ahphost::types::{Message, MessageAttachment, ResponsePart, Turn, URI};
use crate::ahphost::wire;

impl Chats {
    /// Go `prompt`: turns a message into the agent's user message — its
    /// text, then what is attached to it.
    pub(crate) fn prompt(&self, m: &Message) -> Result<session::Message, String> {
        let mut texts = vec![m.text.clone()];
        let mut docs = Vec::new();
        for a in &m.attachments {
            match a {
                MessageAttachment::Simple(v) => {
                    texts.push(label_or(v.model_representation.as_deref(), &v.label));
                }
                MessageAttachment::EmbeddedResource(v) => {
                    let data = promptattach::decode_base64(&v.data)
                        .map_err(|e| format!("attachment {}: {e}", v.label))?;
                    docs.push(document(&v.label, &v.content_type, data, &mut texts)?);
                }
                MessageAttachment::Resource(v) => {
                    let data = read_attachment(&v.uri)
                        .map_err(|e| format!("attachment {}: {e}", v.label))?;
                    let base = std::path::Path::new(&v.uri)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let name = label_or(Some(&v.label), &base);
                    let content_type = label_or(v.content_type.as_deref(), "");
                    docs.push(document(&name, &content_type, data, &mut texts)?);
                }
                MessageAttachment::Chat(v) => {
                    let transcript = self
                        .store
                        .transcript(&v.resource, v.end_turn.as_deref())
                        .map_err(|e| format!("attachment {}: {e}", v.label))?;
                    texts.push(format!("<chat name={:?}>\n{transcript}</chat>", v.label));
                }
                _ => {
                    return Err(
                        "this host takes text, file, embedded and chat attachments".to_string()
                    )
                }
            }
        }

        let content = texts
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut message = session::Message::user(content.clone());
        if !docs.is_empty() {
            let mut parts = vec![MessagePart {
                kind: Some(MessagePartType::Text),
                text: content,
                image_url: None,
                file: None,
                document: None,
            }];
            parts.extend(docs);
            message.message.multi_content = parts;
        }
        Ok(message)
    }
}

/// Go `document`: validates attached content as a chat document; a note on
/// what was changed, such as a resized image, joins the texts.
fn document(
    name: &str,
    content_type: &str,
    data: Vec<u8>,
    texts: &mut Vec<String>,
) -> Result<MessagePart, String> {
    let (doc, note) = promptattach::document(
        name,
        content_type,
        DocumentSource {
            inline_data: data,
            ..DocumentSource::default()
        },
    )
    .map_err(|e| format!("attachment {name}: {e}"))?;
    if !note.is_empty() {
        texts.push(note);
    }
    Ok(MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(doc),
    })
}

/// Go `readAttachment`: reads an attached file of the host.
fn read_attachment(uri: &URI) -> Result<Vec<u8>, String> {
    let path = wire::file_path(uri).map_err(|e| e.to_string())?;
    let f = wire::open_regular(&path).map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    f.take(MAX_INLINE_BINARY_SIZE as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > MAX_INLINE_BINARY_SIZE {
        return Err("file too large to attach".to_string());
    }
    Ok(data)
}

/// Go `labelOr`.
pub(crate) fn label_or(value: Option<&str>, fallback: &str) -> String {
    match value {
        Some(v) if !v.is_empty() => v.to_string(),
        _ => fallback.to_string(),
    }
}

/// Go `transcriptText`: renders completed turns as the conversation they
/// hold. Chat attachments inside stay references.
pub(crate) fn transcript_text(turns: &[Turn]) -> String {
    let mut b = String::new();
    for t in turns {
        b.push_str(&format!("User: {}\n", t.message.text));
        let reply: Vec<&str> = t
            .response_parts
            .iter()
            .filter_map(|p| match p {
                ResponsePart::Markdown(md) => Some(md.content.as_str()),
                _ => None,
            })
            .collect();
        b.push_str(&format!("Assistant: {}\n", reply.join("\n")));
    }
    b
}
