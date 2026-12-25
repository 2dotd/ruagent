//! Port of `gemini/input.go`: chat messages → Interactions steps.

use std::collections::HashMap;

use ruagent_core::chat::{Message, MessagePart, MessagePartType, MessageRole};
use ruagent_core::tools::ToolCall;
use ruagent_platform::modelinfo::ModelCapabilities;
use serde_json::{json, Map, Value};

use super::attachments::{convert_document, image_url_content, text_content};

/// Go `defaultThoughtSignature`: tells Gemini to skip thought-signature
/// validation. It is needed when replaying tool calls produced by a
/// non-Gemini model (e.g. during per-tool model routing). It is the base64
/// of "skip_thought_signature_validator" — the Rust core carries signatures
/// as the wire (base64) string, so no re-encoding happens on replay.
/// See https://ai.google.dev/gemini-api/docs/thought-signatures
pub const DEFAULT_THOUGHT_SIGNATURE: &str = "c2tpcF90aG91Z2h0X3NpZ25hdHVyZV92YWxpZGF0b3I=";

/// Go `conversation`: the Interactions form of a chat history.
pub struct Conversation {
    pub system_instruction: String,
    pub steps: Vec<Value>,
}

struct PendingToolResult {
    step: Value,
    order: usize,
}

/// Go `inputConverter`: turns chat messages into Interactions steps.
pub struct InputConverter {
    caps: ModelCapabilities,
    conv: Conversation,
    /// `calls` are the tool calls of the open tool turn, used to resolve the
    /// native call ID and name of the tool results that follow it.
    calls: Vec<ToolCall>,
    call_index: HashMap<String, usize>,
    pending_tool: Vec<PendingToolResult>,
    /// `deferred_system` holds system messages sent during a tool turn:
    /// Gemini expects results right after their calls, so they follow the
    /// results.
    deferred_system: Vec<Value>,
}

/// Go `convertMessages`.
pub fn convert_messages(messages: &[Message], caps: ModelCapabilities) -> Conversation {
    let mut c = InputConverter {
        caps,
        conv: Conversation {
            system_instruction: String::new(),
            steps: Vec::new(),
        },
        calls: Vec::new(),
        call_index: HashMap::new(),
        pending_tool: Vec::new(),
        deferred_system: Vec::new(),
    };
    for msg in messages {
        c.add(msg);
    }
    c.end_tool_turn();
    c.conv
}

impl InputConverter {
    fn add(&mut self, msg: &Message) {
        if msg.content.is_empty()
            && msg.multi_content.is_empty()
            && msg.tool_calls.is_empty()
            && msg.tool_call_id.is_empty()
        {
            return;
        }

        if msg.role == MessageRole::Tool && !msg.tool_call_id.is_empty() {
            self.add_tool_result(msg);
            return;
        }
        if msg.role == MessageRole::System {
            self.add_system(msg);
            return;
        }

        self.end_tool_turn();
        if msg.role == MessageRole::Assistant {
            self.add_assistant(msg);
        } else if let Some(content) = self.message_content(msg) {
            if !content.is_empty() {
                self.push_step(json!({"type": "user_input", "content": content}));
            }
        }
    }

    /// Go `addSystem`: folds leading system messages into the system
    /// instruction, defers those sent during a tool turn, and keeps the
    /// others in place.
    fn add_system(&mut self, msg: &Message) {
        let Some(content) = self.message_content(msg) else {
            return;
        };
        if content.is_empty() {
            return;
        }
        if !self.calls.is_empty() {
            self.deferred_system
                .push(json!({"type": "system_input", "content": content}));
            return;
        }
        if !self.conv.steps.is_empty() {
            self.push_step(json!({"type": "system_input", "content": content}));
            return;
        }
        let mut texts: Vec<String> = Vec::new();
        if !self.conv.system_instruction.is_empty() {
            texts.push(std::mem::take(&mut self.conv.system_instruction));
        }
        for part in &content {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                texts.push(text.to_owned());
            }
        }
        self.conv.system_instruction = texts.join("\n\n");
    }

    fn add_assistant(&mut self, msg: &Message) {
        let content = self.message_content(msg).unwrap_or_default();
        if content.is_empty() && msg.tool_calls.is_empty() {
            return;
        }

        let mut signature = msg.thinking_signature.clone();
        if signature.is_empty() && !msg.tool_calls.is_empty() {
            signature = DEFAULT_THOUGHT_SIGNATURE.to_owned();
        }
        if !signature.is_empty() {
            self.append_thought(&signature);
        }
        if !content.is_empty() {
            self.push_step(json!({"type": "model_output", "content": content}));
        }

        self.calls = msg.tool_calls.clone();
        for (i, call) in msg.tool_calls.iter().enumerate() {
            self.call_index.insert(call.id.clone(), i);
            let mut args = Map::new();
            if !call.function.arguments.is_empty() {
                match serde_json::from_str::<Value>(&call.function.arguments) {
                    Ok(Value::Object(o)) => args = o,
                    Ok(_) => {
                        tracing::warn!(
                            tool = %call.function.name,
                            "Gemini: replaying tool call with non-object arguments as empty"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(
                            tool = %call.function.name,
                            error = %e,
                            "Gemini: replaying tool call with unparsable arguments as empty"
                        );
                    }
                }
            }
            self.push_step(json!({
                "type": "function_call",
                "id": native_call_id(call),
                "name": call.function.name,
                "arguments": args,
            }));
        }
    }

    fn add_tool_result(&mut self, msg: &Message) {
        let mut call_id = msg.tool_call_id.clone();
        let mut name = String::new();
        let mut order = self.calls.len() + self.pending_tool.len();
        if let Some(&i) = self.call_index.get(&msg.tool_call_id) {
            if let Some(call) = self.calls.get(i) {
                call_id = native_call_id(call).to_owned();
                name = call.function.name.clone();
                order = i;
            }
        }

        let mut step = json!({
            "type": "function_result",
            "call_id": call_id,
            "result": self.tool_result(msg),
        });
        if !name.is_empty() {
            step["name"] = json!(name);
        }
        if msg.is_error {
            step["is_error"] = json!(true);
        }
        self.pending_tool
            .push(PendingToolResult { step, order });
    }

    /// Go `toolResult`: a bare string, or an array of subcontent with the
    /// message text first. In the JSON wire form the subcontent types are
    /// identical to [`super::attachments`] content objects, so conversion is
    /// the identity.
    fn tool_result(&mut self, msg: &Message) -> Value {
        let mut attachments: Vec<Value> = Vec::new();
        for part in &msg.multi_content {
            if part.kind == Some(MessagePartType::Text) {
                continue;
            }
            if let Some(content) = self.part_content(part) {
                attachments.push(content);
            }
        }
        if attachments.is_empty() {
            return Value::String(msg.content.clone());
        }
        let mut arr = vec![text_content(&msg.content)];
        arr.extend(attachments);
        Value::Array(arr)
    }

    /// Go `endToolTurn`: appends buffered tool results in call order, then
    /// the system messages deferred during the turn. Parallel tools finish
    /// out of order, but Gemini matches results to calls positionally.
    fn end_tool_turn(&mut self) {
        self.pending_tool.sort_by_key(|p| p.order);
        let pending = std::mem::take(&mut self.pending_tool);
        for result in pending {
            self.push_step(result.step);
        }
        let deferred = std::mem::take(&mut self.deferred_system);
        for step in deferred {
            self.push_step(step);
        }
        self.call_index.clear();
        self.calls.clear();
    }

    fn append_thought(&mut self, signature: &str) {
        self.push_step(json!({"type": "thought", "signature": signature}));
    }

    fn push_step(&mut self, step: Value) {
        self.conv.steps.push(step);
    }

    /// Go `messageContent`.
    fn message_content(&mut self, msg: &Message) -> Option<Vec<Value>> {
        if msg.multi_content.is_empty() {
            if msg.content.is_empty() {
                return None;
            }
            return Some(vec![text_content(&msg.content)]);
        }
        let mut content = Vec::with_capacity(msg.multi_content.len());
        for part in &msg.multi_content {
            if let Some(converted) = self.part_content(part) {
                content.push(converted);
            }
        }
        Some(content)
    }

    /// Go `partContent`.
    fn part_content(&mut self, part: &MessagePart) -> Option<Value> {
        match part.kind {
            Some(MessagePartType::Text) => Some(text_content(&part.text)),
            Some(MessagePartType::ImageUrl) => image_url_content(part.image_url.as_ref()),
            Some(MessagePartType::Document) => {
                let doc = part.document.as_ref()?;
                convert_document(doc, &self.caps)
            }
            _ => None,
        }
    }
}

/// Go `nativeCallID`: the ID Gemini assigned to a call, falling back to ours
/// for calls produced by another provider.
fn native_call_id(call: &ToolCall) -> &str {
    if call.provider_id.is_empty() {
        &call.id
    } else {
        &call.provider_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::chat::MessageRole;

    // ---- generated_media_placeholder_test.go parity ----------------------
    //
    // Go's `wireSteps` helper drives convertMessages through
    // `client.newInteraction` and reads the request body; the assertions
    // target the conversation-level steps, which `convert_messages`
    // produces directly here (newInteraction only wraps the conversation,
    // it does not reshape steps).

    /// Mirrors the exact wording pkg/runtime's stripGeneratedMediaTransform
    /// produces for a single stripped artifact.
    const PLACEHOLDER: &str =
        "[Generated media omitted from history 1/1: cat.png (image/png)]";
    /// The exact runtime-normalized per-artifact placeholders for a
    /// TWO-artifact turn, in source order.
    const PLACEHOLDER_1: &str =
        "[Generated media omitted from history 1/2: cat.png (image/png)]";
    const PLACEHOLDER_2: &str =
        "[Generated media omitted from history 2/2: dog.jpg (image/jpeg)]";

    fn text_part(text: &str) -> MessagePart {
        MessagePart {
            kind: Some(MessagePartType::Text),
            text: text.to_owned(),
            image_url: None,
            file: None,
            document: None,
        }
    }

    /// Go `assistantTexts`: converts and returns the texts of the replayed
    /// assistant turn.
    fn assistant_texts(messages: &[Message]) -> Vec<String> {
        let conv = convert_messages(messages, ModelCapabilities::default());
        assert_eq!(conv.steps.len(), 2, "the placeholder turn must not be dropped");
        assert_eq!(conv.steps[1]["type"], json!("model_output"));
        conv.steps[1]["content"]
            .as_array()
            .expect("content array")
            .iter()
            .map(|c| c["text"].as_str().expect("text").to_owned())
            .collect()
    }

    /// Go `TestConvertMessages_GeneratedMediaPlaceholder_MediaOnly`: a
    /// media-only assistant turn whose artifact was stripped by the runtime
    /// still produces a non-empty model output step — the placeholder text
    /// part must survive the conversion.
    #[test]
    fn convert_messages_generated_media_placeholder_media_only() {
        let messages = vec![
            Message {
                role: MessageRole::User,
                content: "draw a cat".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::Assistant,
                content: PLACEHOLDER.to_owned(),
                multi_content: vec![text_part(PLACEHOLDER)],
                ..Default::default()
            },
        ];
        assert_eq!(assistant_texts(&messages), vec![PLACEHOLDER]);
    }

    /// Go `TestConvertMessages_GeneratedMediaPlaceholder_Mixed`: a mixed
    /// text+media assistant turn keeps its original text part AND gets the
    /// placeholder as an additional part.
    #[test]
    fn convert_messages_generated_media_placeholder_mixed() {
        let messages = vec![
            Message {
                role: MessageRole::User,
                content: "draw a cat".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::Assistant,
                content: format!("here you go\n{PLACEHOLDER}"),
                multi_content: vec![text_part("here you go"), text_part(PLACEHOLDER)],
                ..Default::default()
            },
        ];
        assert_eq!(
            assistant_texts(&messages),
            vec!["here you go", PLACEHOLDER],
            "original text plus one placeholder"
        );
    }

    /// Go `TestConvertMessages_GeneratedMediaPlaceholder_MultipleArtifacts_MediaOnly`:
    /// a media-only turn with TWO stripped artifacts converts to exactly two
    /// text contents, one per artifact, in source order.
    #[test]
    fn convert_messages_generated_media_placeholder_multiple_artifacts_media_only() {
        let messages = vec![
            Message {
                role: MessageRole::User,
                content: "draw two things".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::Assistant,
                content: format!("{PLACEHOLDER_1}\n{PLACEHOLDER_2}"),
                multi_content: vec![text_part(PLACEHOLDER_1), text_part(PLACEHOLDER_2)],
                ..Default::default()
            },
        ];
        assert_eq!(
            assistant_texts(&messages),
            vec![PLACEHOLDER_1, PLACEHOLDER_2],
            "one text per stripped artifact, in source order"
        );
    }

    /// Go `TestConvertMessages_GeneratedMediaPlaceholder_MultipleArtifacts_Mixed`:
    /// the mixed text+multi-artifact-media counterpart.
    #[test]
    fn convert_messages_generated_media_placeholder_multiple_artifacts_mixed() {
        let messages = vec![
            Message {
                role: MessageRole::User,
                content: "draw two things".to_owned(),
                ..Default::default()
            },
            Message {
                role: MessageRole::Assistant,
                content: format!("here you go\n{PLACEHOLDER_1}\n{PLACEHOLDER_2}"),
                multi_content: vec![
                    text_part("here you go"),
                    text_part(PLACEHOLDER_1),
                    text_part(PLACEHOLDER_2),
                ],
                ..Default::default()
            },
        ];
        assert_eq!(
            assistant_texts(&messages),
            vec!["here you go", PLACEHOLDER_1, PLACEHOLDER_2],
            "original text plus one placeholder per stripped artifact"
        );
    }
}
