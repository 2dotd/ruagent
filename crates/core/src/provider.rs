//! Port of docker-agent `pkg/model/provider/contracts` Provider + `chat.MessageStream`.

use std::collections::BTreeMap;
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

    /// Go type assertion `p.(EmbeddingProvider)`; wrappers (instrument/router) forward these.
    fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
        None
    }
    fn as_batch_embedding(&self) -> Option<&dyn BatchEmbeddingProvider> {
        None
    }
    fn as_reranking(&self) -> Option<&dyn RerankingProvider> {
        None
    }
    /// Go `contracts.Provider.BaseConfig()`, type-erased: core cannot name
    /// the model crate's `contracts::Config`, which model providers return
    /// here (`ruagent_model::provider::contracts::base_config_of` downcasts).
    fn base_config_any(&self) -> Option<&dyn std::any::Any> {
        None
    }

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream>;
}

/// Go `rag/types.Document` (no JSON tags in Go; field names kept snake_case).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Document {
    pub content: String,
    pub source_path: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    #[serde(default)]
    pub chunk_index: i64,
}

/// Go `contracts.EmbeddingResult`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EmbeddingResult {
    pub embedding: Vec<f64>,
    pub input_tokens: i64,
    pub total_tokens: i64,
    pub cost: f64,
}

/// Go `contracts.BatchEmbeddingResult`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BatchEmbeddingResult {
    pub embeddings: Vec<Vec<f64>>,
    pub input_tokens: i64,
    pub total_tokens: i64,
    pub cost: f64,
}

/// Go `contracts.EmbeddingProvider`.
#[async_trait]
pub trait EmbeddingProvider: Provider {
    async fn create_embedding(&self, ctx: &Context, text: &str) -> Result<EmbeddingResult>;
}

/// Go `contracts.BatchEmbeddingProvider`: embeddings returned in input order.
#[async_trait]
pub trait BatchEmbeddingProvider: EmbeddingProvider {
    async fn create_batch_embedding(
        &self,
        ctx: &Context,
        texts: &[String],
    ) -> Result<BatchEmbeddingResult>;
}

/// Go `contracts.RerankingProvider`: one relevance score per document, in input order.
#[async_trait]
pub trait RerankingProvider: Provider {
    async fn rerank(
        &self,
        ctx: &Context,
        query: &str,
        documents: &[Document],
        criteria: &str,
    ) -> Result<Vec<f64>>;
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

    struct Chat;
    #[async_trait]
    impl Provider for Chat {
        fn id(&self) -> ModelId {
            ModelId::new("p", "chat")
        }
        async fn create_chat_completion_stream(
            &self,
            _: &Context,
            _: &[Message],
            _: &[Tool],
        ) -> Result<MessageStream> {
            Ok(Box::pin(futures::stream::empty()))
        }
    }

    struct Embedder;
    #[async_trait]
    impl Provider for Embedder {
        fn id(&self) -> ModelId {
            ModelId::new("p", "embed")
        }
        async fn create_chat_completion_stream(
            &self,
            _: &Context,
            _: &[Message],
            _: &[Tool],
        ) -> Result<MessageStream> {
            Err(crate::Error::Provider("chat not supported".into()))
        }
        fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
            Some(self)
        }
    }
    #[async_trait]
    impl EmbeddingProvider for Embedder {
        async fn create_embedding(&self, _: &Context, text: &str) -> Result<EmbeddingResult> {
            Ok(EmbeddingResult {
                embedding: vec![text.len() as f64],
                input_tokens: 1,
                total_tokens: 1,
                cost: 0.0,
            })
        }
    }

    #[tokio::test]
    async fn capability_accessors_default_none_and_dispatch_when_implemented() {
        let chat: Box<dyn Provider> = Box::new(Chat);
        assert!(
            chat.as_embedding().is_none()
                && chat.as_batch_embedding().is_none()
                && chat.as_reranking().is_none()
        );
        let e: Box<dyn Provider> = Box::new(Embedder);
        let r = e
            .as_embedding()
            .unwrap()
            .create_embedding(&Context::background(), "abc")
            .await
            .unwrap();
        assert_eq!(r.embedding, vec![3.0]);
        assert!(e.as_reranking().is_none());
    }

    #[test]
    fn rag_document_metadata_defaults() {
        let d: Document = serde_json::from_str(r#"{"content":"c","source_path":"a.md"}"#).unwrap();
        assert!(d.metadata.is_empty());
        assert_eq!(d.chunk_index, 0);
    }

    #[test]
    fn display_roundtrips() {
        let id = ModelId::new("anthropic", "claude-sonnet-5-5");
        assert_eq!(ModelId::parse(&id.to_string()), Some(id));
    }
}
