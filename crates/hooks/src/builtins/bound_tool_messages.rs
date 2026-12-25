//! Port of `builtins/bound_tool_messages.go`.

use std::collections::HashMap;

use ruagent_core::chat::{Message, MessagePartType, MessageRole};
use ruagent_core::tools::Tool;

use super::limit_large_tool_results::{bound_tool_result, large_result_category};

/// Go `BoundToolMessages`: repairs model-facing copies of historical tool
/// results using the definitions saved with their calls. Returns `None`
/// when nothing changed; the input is never mutated.
pub fn bound_tool_messages(messages: &[Message]) -> Option<Vec<Message>> {
    const NOTICE: &str = "Omitted output remains in the original session history; narrow the tool query to retrieve the part you need.";
    let mut calls: HashMap<&str, &Tool> = HashMap::new();
    let mut bounded: Option<Vec<Message>> = None;
    for (i, msg) in messages.iter().enumerate() {
        if msg.role == MessageRole::Assistant {
            for call in &msg.tool_calls {
                if call.id.is_empty() {
                    continue;
                }
                calls.remove(call.id.as_str());
                if let Some(def) = msg.tool_definitions.iter().find(|d| d.name == call.function.name) {
                    calls.insert(&call.id, def);
                }
            }
        }
        if msg.role != MessageRole::Tool {
            continue;
        }
        let Some(tool) = calls.get(msg.tool_call_id.as_str()) else {
            continue;
        };
        if !large_result_category(&tool.category) {
            continue;
        }
        let content = bound_tool_result(&tool.category, &tool.name, &msg.content, NOTICE);
        let mut parts = None;
        for (j, part) in msg.multi_content.iter().enumerate() {
            if part.kind != Some(MessagePartType::Text) {
                continue;
            }
            let text = bound_tool_result(&tool.category, &tool.name, &part.text, NOTICE);
            if text == part.text {
                continue;
            }
            parts.get_or_insert_with(|| msg.multi_content.clone())[j].text = text;
        }
        if content == msg.content && parts.is_none() {
            continue;
        }
        let out = bounded.get_or_insert_with(|| messages.to_vec());
        out[i].content = content;
        if let Some(p) = parts {
            out[i].multi_content = p;
        }
    }
    bounded
}
