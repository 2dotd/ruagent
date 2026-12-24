//! Port of docker-agent `pkg/model/provider/contracts` Provider + `chat.MessageStream`.

use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;

use crate::chat::{Message, MessageStreamResponse};
use crate::context::Context;
use crate::tools::Tool;
use crate::Result;

pub type MessageStream = Pin<Box<dyn Stream<Item = Result<MessageStreamResponse>> + Send>>;

/// `provider/model`, e.g. `openai/gpt-5-mini` (Go `modelsdev.ID`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ModelId {
    pub provider: String,
    pub model: String,
}

impl ModelId {
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
        }
    }

    /// Splits on the first `/`; returns None when either side is empty.
    pub fn parse(s: &str) -> Option<Self> {
        let (p, m) = s.split_once('/')?;
        (!p.is_empty() && !m.is_empty()).then(|| Self::new(p, m))
    }
}

impl std::fmt::Display for ModelId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> ModelId;
    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_model_id() {
        assert_eq!(
            ModelId::parse("openai/gpt-5-mini"),
            Some(ModelId::new("openai", "gpt-5-mini"))
        );
        assert_eq!(
            ModelId::parse("dmr/ai/qwen3"),
            Some(ModelId::new("dmr", "ai/qwen3"))
        );
        assert_eq!(ModelId::parse("noslash"), None);
        assert_eq!(ModelId::parse("/x"), None);
        assert_eq!(ModelId::parse("x/"), None);
    }

    #[test]
    fn display_roundtrips() {
        let id = ModelId::new("anthropic", "claude-sonnet-5-5");
        assert_eq!(ModelId::parse(&id.to_string()), Some(id));
    }
}
