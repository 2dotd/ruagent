//! Port of `pkg/model/provider/instrument.go`: every leaf provider built by
//! the registry is wrapped so chat completions emit a `chat {model}` CLIENT
//! span and the `gen_ai.client.*` metrics, embeddings an `embeddings` span,
//! and rerank a `rerank` span.
//!
//! Go picks one of six wrapper types by the interfaces the provider
//! implements; here one wrapper forwards `as_embedding` / `as_batch_embedding`
//! / `as_reranking` only when the inner provider answers them. `as_any`
//! returns the inner provider (Go `Unwrap`), so downcasts to the concrete
//! client keep working.

use std::any::Any;

use async_trait::async_trait;
use ruagent_core::chat::Message;
use ruagent_core::provider::{
    BatchEmbeddingProvider, BatchEmbeddingResult, Document, EmbeddingProvider, EmbeddingResult,
    MessageStream, ModelId, Provider, RerankingProvider,
};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Result};
use ruagent_platform::telemetry::genai::{
    self, provider_name_for_config, start_chat, start_embedding, start_rerank, ChatRequest,
    EmbeddingRequest,
};

use crate::config::ModelConfig;
use crate::provider::contracts::{Config, ModelProvider, RebuildProviderFn};

/// Go `tracedChat` and friends.
pub struct Traced {
    inner: Box<dyn ModelProvider>,
}

/// Go `instrumentProvider`.
pub fn instrument_provider(inner: Box<dyn ModelProvider>) -> Box<dyn ModelProvider> {
    Box::new(Traced { inner })
}

impl Traced {
    fn provider_name(&self) -> String {
        provider_name_for_config(&self.inner.base_config().model_config.provider).to_owned()
    }

    fn model(&self) -> String {
        self.inner.base_config().model_config.model.clone()
    }

    fn embedding_request(&self, batch_size: usize) -> EmbeddingRequest {
        EmbeddingRequest {
            provider: self.provider_name(),
            model: self.model(),
            batch_size,
            ..Default::default()
        }
    }
}

#[async_trait]
impl Provider for Traced {
    fn base_config_any(&self) -> Option<&dyn std::any::Any> {
        Some(ModelProvider::base_config(self))
    }
    fn id(&self) -> ModelId {
        self.inner.id()
    }

    fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
        self.inner
            .as_embedding()
            .map(|_| self as &dyn EmbeddingProvider)
    }

    fn as_batch_embedding(&self) -> Option<&dyn BatchEmbeddingProvider> {
        self.inner
            .as_batch_embedding()
            .map(|_| self as &dyn BatchEmbeddingProvider)
    }

    fn as_reranking(&self) -> Option<&dyn RerankingProvider> {
        self.inner
            .as_reranking()
            .map(|_| self as &dyn RerankingProvider)
    }

    async fn create_chat_completion_stream(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream> {
        let c = &self.inner.base_config().model_config;
        let req = ChatRequest {
            provider: self.provider_name(),
            model: c.model.clone(),
            stream: true,
            max_tokens: c.max_tokens.unwrap_or(0),
            temperature: c.temperature,
            top_p: c.top_p,
            ..Default::default()
        };
        let (chat_ctx, span) = start_chat(ctx, &req);
        genai::set_input_messages(&span, messages);
        genai::set_tool_definitions(&span, tools);
        match self
            .inner
            .create_chat_completion_stream(&chat_ctx, messages, tools)
            .await
        {
            Ok(stream) => Ok(genai::wrap_stream(std::sync::Arc::new(span), stream)),
            Err(err) => {
                span.record_error(&err, "");
                span.end();
                Err(err)
            }
        }
    }
}

#[async_trait]
impl EmbeddingProvider for Traced {
    async fn create_embedding(&self, ctx: &Context, text: &str) -> Result<EmbeddingResult> {
        let inner = self
            .inner
            .as_embedding()
            .expect("as_embedding gates this wrapper");
        let (ctx, span) = start_embedding(ctx, &self.embedding_request(0));
        let result = inner.create_embedding(&ctx, text).await;
        match &result {
            Ok(res) => {
                span.set_input_tokens(res.input_tokens);
                span.set_dimensions(res.embedding.len());
            }
            Err(err) => span.record_error(err, ""),
        }
        span.end();
        result
    }
}

#[async_trait]
impl BatchEmbeddingProvider for Traced {
    async fn create_batch_embedding(
        &self,
        ctx: &Context,
        texts: &[String],
    ) -> Result<BatchEmbeddingResult> {
        let inner = self
            .inner
            .as_batch_embedding()
            .expect("as_batch_embedding gates this wrapper");
        let (ctx, span) = start_embedding(ctx, &self.embedding_request(texts.len()));
        let result = inner.create_batch_embedding(&ctx, texts).await;
        match &result {
            Ok(res) => {
                span.set_input_tokens(res.input_tokens);
                if let Some(first) = res.embeddings.first() {
                    span.set_dimensions(first.len());
                }
            }
            Err(err) => span.record_error(err, ""),
        }
        span.end();
        result
    }
}

#[async_trait]
impl RerankingProvider for Traced {
    async fn rerank(
        &self,
        ctx: &Context,
        query: &str,
        documents: &[Document],
        criteria: &str,
    ) -> Result<Vec<f64>> {
        let inner = self
            .inner
            .as_reranking()
            .expect("as_reranking gates this wrapper");
        let (ctx, span) = start_rerank(ctx, &self.provider_name(), &self.model(), documents.len());
        let result = inner.rerank(&ctx, query, documents, criteria).await;
        if let Err(err) = &result {
            span.record_error(err);
        }
        span.end();
        result
    }
}

impl ModelProvider for Traced {
    fn base_config(&self) -> &Config {
        self.inner.base_config()
    }

    fn set_dispatch_config(&mut self, cfg: ModelConfig) {
        self.inner.set_dispatch_config(cfg);
    }

    fn set_provider_rebuilder(&mut self, rebuild: RebuildProviderFn) {
        self.inner.set_provider_rebuilder(rebuild);
    }

    fn as_any(&self) -> &dyn Any {
        self.inner.as_any()
    }
}

#[cfg(test)]
mod tests;
