//! Port of docker-agent `pkg/app/transcript/transcript.go`.

use std::fmt::Write as _;

use ruagent_core::chat::{MessagePart, MessagePartType, MessageRole};
use ruagent_runtime::session::{Message, Session, SharedSession};

/// Go `transcript.PlainText`.
pub fn plain_text(sess: &Session) -> String {
    let mut builder = String::new();
    let messages = sess.get_all_messages();
    for msg in &messages {
        if msg.implicit {
            continue;
        }
        match msg.message.role {
            MessageRole::User => write_user_message(&mut builder, msg),
            MessageRole::Assistant => write_assistant_message(&mut builder, msg),
            MessageRole::Tool => write_tool_message(&mut builder, msg),
            MessageRole::System => {}
        }
    }
    builder.trim().to_string()
}

/// Convenience for the shared handle (Go takes `*session.Session`).
pub fn plain_text_shared(sess: &SharedSession) -> String {
    plain_text(&sess.read().unwrap())
}

/// Go `chat.IsImageMimeType` shim (ruagent-core has not ported it yet; see
/// ledger PENDING #8).
fn is_image_mime_type(mime: &str) -> bool {
    mime.starts_with("image/")
}

fn write_user_message(builder: &mut String, msg: &Message) {
    builder.push_str("\n## User\n");

    // When MultiContent is present, render text and attachment chips. The
    // text part reflects what was actually sent to the model (the user's
    // original typed text, plus any dimension notes from image resizing and
    // inlined file headers). A transcript shows what the model received, not
    // just what the user typed into the prompt box.
    if !msg.message.multi_content.is_empty() {
        for part in &msg.message.multi_content {
            write_user_part(builder, part);
        }
        return;
    }
    let _ = writeln!(builder, "\n{}", msg.message.content);
}

fn write_user_part(builder: &mut String, part: &MessagePart) {
    match part.kind {
        Some(MessagePartType::Text) if !part.text.is_empty() => {
            let _ = writeln!(builder, "\n{}\n", part.text);
        }
        Some(MessagePartType::Document) => {
            if let Some(doc) = &part.document {
                if is_image_mime_type(&doc.mime_type) {
                    let size = if doc.size == 0 {
                        doc.source.inline_data.len() as i64
                    } else {
                        doc.size
                    };
                    let _ = writeln!(
                        builder,
                        "\n[image: {} ({}, {})]\n",
                        doc.name,
                        doc.mime_type,
                        format_bytes(size)
                    );
                } else if !doc.source.inline_text.is_empty() {
                    let _ = writeln!(builder, "\n[attachment: {} ({})]\n", doc.name, doc.mime_type);
                } else {
                    let size = if doc.size == 0 {
                        doc.source.inline_data.len() as i64
                    } else {
                        doc.size
                    };
                    let _ = writeln!(
                        builder,
                        "\n[attachment: {} ({}, {})]\n",
                        doc.name,
                        doc.mime_type,
                        format_bytes(size)
                    );
                }
            }
        }
        // Superseded types kept for backward-compat with stored sessions.
        Some(MessagePartType::ImageUrl) => {
            if let Some(image) = &part.image_url {
                let url: String = image.url.chars().take(60).collect();
                let _ = writeln!(builder, "\n[image: {}]\n", url);
            }
        }
        Some(MessagePartType::File) => {
            if let Some(file) = &part.file {
                let _ = writeln!(builder, "\n[file: {}]\n", file.path);
            }
        }
        _ => {}
    }
}

/// Go `formatBytes`: a human-readable byte size string (e.g. "1.2 MB").
fn format_bytes(b: i64) -> String {
    const UNITS: &[u8] = b"KMGTPE";
    const UNIT: i64 = 1024;
    if b < UNIT {
        return format!("{b} B");
    }
    let mut div = UNIT;
    let mut exp = 0usize;
    let mut n = b / UNIT;
    while n >= UNIT {
        div *= UNIT;
        exp += 1;
        n /= UNIT;
    }
    format!("{:.1} {}B", b as f64 / div as f64, UNITS[exp] as char)
}

fn write_assistant_message(builder: &mut String, msg: &Message) {
    builder.push_str("\n## Assistant");
    if !msg.agent_name.is_empty() {
        let _ = write!(builder, " ({})", msg.agent_name);
    }
    builder.push_str("\n\n");

    if !msg.message.reasoning_content.is_empty() {
        builder.push_str("### Reasoning\n\n");
        builder.push_str(&msg.message.reasoning_content);
        builder.push_str("\n\n");
    }

    if !msg.message.content.is_empty() {
        builder.push_str(&msg.message.content);
        builder.push('\n');
    }

    if !msg.message.tool_calls.is_empty() {
        builder.push_str("\n### Tool Calls\n\n");
        for tool_call in &msg.message.tool_calls {
            let _ = write!(builder, "- **{}**", tool_call.function.name);
            if !tool_call.id.is_empty() {
                let _ = write!(builder, " (ID: {})", tool_call.id);
            }
            builder.push('\n');
            to_json_string(builder, &tool_call.function.arguments);
            builder.push('\n');
        }
        builder.push('\n');
    }
}

fn write_tool_message(builder: &mut String, msg: &Message) {
    builder.push_str("### Tool Result");
    if !msg.message.tool_call_id.is_empty() {
        let _ = write!(builder, " (ID: {})", msg.message.tool_call_id);
    }
    builder.push_str("\n\n");

    to_json_string(builder, &msg.message.content);
    builder.push('\n');
}

fn to_json_string(builder: &mut String, input: &str) {
    match serde_json::from_str::<serde_json::Value>(input) {
        Ok(value) => match serde_json::to_string_pretty(&value) {
            Ok(formatted) => {
                builder.push_str("```json\n");
                builder.push_str(&formatted);
                builder.push_str("\n```\n");
            }
            Err(_) => {
                builder.push_str(input);
                builder.push('\n');
            }
        },
        Err(_) => {
            if !input.is_empty() {
                builder.push_str(input);
                builder.push('\n');
            }
        }
    }
}
