//! Chat Completions wire types. Go uses the openai-go SDK params; these serde
//! types produce the same JSON (field names and omission rules).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `ChatCompletionMessageParamUnion`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum ChatMessage {
    System {
        content: Content,
    },
    User {
        content: Content,
    },
    Assistant(AssistantMessage),
    Tool {
        content: Content,
        tool_call_id: String,
    },
}

impl ChatMessage {
    pub fn system(content: impl Into<Content>) -> Self {
        Self::System {
            content: content.into(),
        }
    }
    pub fn user(content: impl Into<Content>) -> Self {
        Self::User {
            content: content.into(),
        }
    }
    pub fn role(&self) -> &'static str {
        match self {
            Self::System { .. } => "system",
            Self::User { .. } => "user",
            Self::Assistant(_) => "assistant",
            Self::Tool { .. } => "tool",
        }
    }
}

/// `string | []ContentPart`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Content {
    Text(String),
    Parts(Vec<ContentPart>),
}

impl From<&str> for Content {
    fn from(s: &str) -> Self {
        Self::Text(s.to_owned())
    }
}
impl From<String> for Content {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}
impl From<Vec<ContentPart>> for Content {
    fn from(p: Vec<ContentPart>) -> Self {
        Self::Parts(p)
    }
}

/// `ChatCompletionContentPartUnionParam`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_cache_breakpoint: Option<Breakpoint>,
    },
    ImageUrl {
        image_url: ImageUrl,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_cache_breakpoint: Option<Breakpoint>,
    },
    File {
        file: FileParam,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_cache_breakpoint: Option<Breakpoint>,
    },
    InputAudio {
        input_audio: InputAudio,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_cache_breakpoint: Option<Breakpoint>,
    },
}

/// Explicit prompt-cache breakpoint marker (`{"mode":"explicit"}`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Breakpoint {
    pub mode: &'static str,
}

impl Breakpoint {
    pub fn explicit() -> Self {
        Self { mode: "explicit" }
    }
}

impl ContentPart {
    pub fn text(t: impl Into<String>) -> Self {
        Self::Text {
            text: t.into(),
            prompt_cache_breakpoint: None,
        }
    }
    pub fn image(url: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::ImageUrl {
            image_url: ImageUrl {
                url: url.into(),
                detail: detail.into(),
            },
            prompt_cache_breakpoint: None,
        }
    }
    /// Sets the explicit breakpoint; every Chat Completions part type carries one.
    pub fn mark_breakpoint(&mut self) {
        let bp = match self {
            Self::Text {
                prompt_cache_breakpoint,
                ..
            }
            | Self::ImageUrl {
                prompt_cache_breakpoint,
                ..
            }
            | Self::File {
                prompt_cache_breakpoint,
                ..
            }
            | Self::InputAudio {
                prompt_cache_breakpoint,
                ..
            } => prompt_cache_breakpoint,
        };
        *bp = Some(Breakpoint::explicit());
    }
    pub fn has_metadata(&self) -> bool {
        match self {
            Self::Text {
                prompt_cache_breakpoint,
                ..
            }
            | Self::ImageUrl {
                prompt_cache_breakpoint,
                ..
            }
            | Self::File {
                prompt_cache_breakpoint,
                ..
            }
            | Self::InputAudio {
                prompt_cache_breakpoint,
                ..
            } => prompt_cache_breakpoint.is_some(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImageUrl {
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileParam {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InputAudio {
    pub data: String,
    pub format: String,
}

/// `ChatCompletionAssistantMessageParam`. `reasoning_content` is the
/// non-standard extra field Go sets through `SetExtraFields`.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct AssistantMessage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Content>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_call: Option<FunctionCallParam>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallParam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct FunctionCallParam {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolCallParam {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub function: FunctionCallParam,
}

/// `ChatCompletionChunk`. Optional fields model the SDK's `JSON.X.Valid()`
/// (present and not null).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChatCompletionChunk {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub object: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub model: String,
    #[serde(default, deserialize_with = "null_default")]
    pub choices: Vec<ChunkChoice>,
    #[serde(default)]
    pub usage: Option<ChunkUsage>,
    #[serde(default)]
    pub service_tier: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChunkChoice {
    #[serde(default)]
    pub index: i64,
    #[serde(default)]
    pub delta: ChunkDelta,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChunkDelta {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub refusal: Option<String>,
    #[serde(default)]
    pub function_call: Option<ChunkFunction>,
    #[serde(default, deserialize_with = "null_default")]
    pub tool_calls: Vec<ChunkToolCall>,
    /// Raw extra fields (`reasoning_content`, `reasoning`): any JSON type.
    #[serde(default)]
    pub reasoning_content: Option<Value>,
    #[serde(default)]
    pub reasoning: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChunkFunction {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChunkToolCall {
    #[serde(default)]
    pub index: i64,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub function: Option<ChunkFunction>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChunkUsage {
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PromptTokensDetails {
    #[serde(default)]
    pub cached_tokens: i64,
    #[serde(default)]
    pub cache_write_tokens: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CompletionTokensDetails {
    #[serde(default)]
    pub reasoning_tokens: i64,
}

/// `null` decodes as the default, like Go's zero value.
pub(crate) fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}
