//! Port of docker-agent `pkg/chat/chat.go` (subset needed by the core loop).

use serde::{Deserialize, Serialize};

use crate::tools::{FunctionCall, Tool, ToolCall};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagePart {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none", default)]
    pub kind: Option<MessagePartType>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<MessageImageUrl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<MessageFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    Refusal,
    Null,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Message {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message_id: String,
    pub role: MessageRole,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub multi_content: Vec<MessagePart>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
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
    fn usage_cache_write_uses_go_field_name() {
        let v = serde_json::to_value(Usage {
            cache_write_tokens: 3,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(v["cached_write_tokens"], 3);
    }
}
