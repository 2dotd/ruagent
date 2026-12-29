//! Port of `pkg/telemetry/genai/content.go`: opt-in message content on chat
//! spans, in the semconv structured-message JSON shape.

use opentelemetry::KeyValue;
use ruagent_core::chat::{Message, MessagePartType, MessageRole};
use ruagent_core::tools::{Tool, ToolCall};
use serde::Serialize;
use serde_json::Value;

use super::attrs::{
    ATTR_INPUT_MESSAGES, ATTR_OUTPUT_MESSAGES, ATTR_SYSTEM_INSTRUCTIONS, ATTR_TOOL_DEFINITIONS,
};
use super::span::ChatSpan;

#[derive(Debug, Default, Serialize)]
struct Part {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    content: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    uri: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    mime_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    modality: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
}

#[derive(Debug, Serialize)]
struct Structured {
    role: &'static str,
    parts: Vec<Part>,
}

fn role(r: MessageRole) -> &'static str {
    match r {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

fn text(kind: &'static str, content: &str) -> Part {
    Part {
        kind,
        content: content.to_owned(),
        ..Default::default()
    }
}

fn tool_call(tc: &ToolCall) -> Part {
    Part {
        kind: "tool_call",
        id: tc.id.clone(),
        name: tc.function.name.clone(),
        // Go marshals the raw argument string; an empty one is omitted.
        arguments: (!tc.function.arguments.is_empty())
            .then(|| Value::String(tc.function.arguments.clone())),
        ..Default::default()
    }
}

/// Go `messageToStructured`.
fn message_to_structured(m: &Message) -> Structured {
    let mut parts = Vec::new();
    if !m.multi_content.is_empty() {
        for mc in &m.multi_content {
            match mc.kind {
                Some(MessagePartType::Text) if !mc.text.is_empty() => {
                    parts.push(text("text", &mc.text))
                }
                Some(MessagePartType::ImageUrl) => {
                    if let Some(img) = mc.image_url.as_ref().filter(|i| !i.url.is_empty()) {
                        parts.push(Part {
                            kind: "uri",
                            uri: img.url.clone(),
                            modality: "image".into(),
                            ..Default::default()
                        });
                    }
                }
                Some(MessagePartType::File) => {
                    if let Some(f) = &mc.file {
                        parts.push(Part {
                            kind: "file",
                            id: f.file_id.clone(),
                            mime_type: f.mime_type.clone(),
                            ..Default::default()
                        });
                    }
                }
                _ => {}
            }
        }
    } else if m.tool_call_id.is_empty() {
        if !m.reasoning_content.is_empty() {
            parts.push(text("reasoning", &m.reasoning_content));
        }
        if !m.content.is_empty() {
            parts.push(text("text", &m.content));
        }
    }
    parts.extend(m.tool_calls.iter().map(tool_call));
    if !m.tool_call_id.is_empty() {
        parts.push(Part {
            kind: "tool_call_response",
            id: m.tool_call_id.clone(),
            result: (!m.content.is_empty()).then(|| Value::String(m.content.clone())),
            ..Default::default()
        });
    }
    Structured {
        role: role(m.role),
        parts,
    }
}

/// Go `SetInputMessages`: system messages become system instructions.
pub fn set_input_messages(span: &ChatSpan, messages: &[Message]) {
    if !span.captures_content() {
        return;
    }
    let (system, input): (Vec<&Message>, Vec<&Message>) =
        messages.iter().partition(|m| m.role == MessageRole::System);
    for (key, list) in [
        (ATTR_SYSTEM_INSTRUCTIONS, system),
        (ATTR_INPUT_MESSAGES, input),
    ] {
        if list.is_empty() {
            continue;
        }
        let structured: Vec<Structured> = list.into_iter().map(message_to_structured).collect();
        if let Ok(encoded) = serde_json::to_string(&structured) {
            span.set_attributes(vec![KeyValue::new(key, encoded)]);
        }
    }
}

/// Go `SetOutputMessages`.
pub fn set_output_messages(span: &ChatSpan, content: &str, reasoning: &str, calls: &[ToolCall]) {
    if !span.captures_content() {
        return;
    }
    let mut parts = Vec::new();
    if !reasoning.is_empty() {
        parts.push(text("reasoning", reasoning));
    }
    if !content.is_empty() {
        parts.push(text("text", content));
    }
    parts.extend(calls.iter().map(tool_call));
    if parts.is_empty() {
        return;
    }
    let out = [Structured {
        role: "assistant",
        parts,
    }];
    if let Ok(encoded) = serde_json::to_string(&out) {
        span.set_attributes(vec![KeyValue::new(ATTR_OUTPUT_MESSAGES, encoded)]);
    }
}

/// Go `SetToolDefinitions`.
pub fn set_tool_definitions(span: &ChatSpan, tools: &[Tool]) {
    if !span.captures_content() || tools.is_empty() {
        return;
    }
    if let Ok(encoded) = serde_json::to_string(tools) {
        span.set_attributes(vec![KeyValue::new(ATTR_TOOL_DEFINITIONS, encoded)]);
    }
}
