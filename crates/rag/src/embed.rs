//! Port of `pkg/rag/embed`.

use std::sync::Arc;

use anyhow::anyhow;
use futures::StreamExt;
use ruagent_core::provider::{BatchEmbeddingProvider, Provider};
use ruagent_core::Context;

use crate::errors::{ctx_err, Result};
use crate::wrapf;

/// Generates vector embeddings through a model provider.
pub struct Embedder {
    provider: Arc<dyn Provider>,
    batch_size: usize,
    max_concurrency: usize,
}

impl Embedder {
    /// Defaults: batch size 50, 5 concurrent batches.
    pub fn new(provider: Arc<dyn Provider>) -> Self {
        Self {
            provider,
            batch_size: 50,
            max_concurrency: 5,
        }
    }

    /// Go `WithBatchSize`.
    pub fn with_batch_size(mut self, size: i64) -> Self {
        self.batch_size = size.max(1) as usize;
        self
    }

    /// Go `WithMaxConcurrency`.
    pub fn with_max_concurrency(mut self, n: i64) -> Self {
        self.max_concurrency = n.max(1) as usize;
        self
    }

    pub fn provider(&self) -> &Arc<dyn Provider> {
        &self.provider
    }

    /// Embeds one text; fails fast when the provider has no embedding API.
    pub async fn embed(&self, ctx: &Context, text: &str) -> Result<(Vec<f64>, i64)> {
        let Some(ep) = self.provider.as_embedding() else {
            return Err(anyhow!(
                "provider {} does not support embeddings",
                self.provider.id()
            ));
        };
        let r = ep.create_embedding(ctx, text).await?;
        tracing::debug!(provider = %self.provider.id(), tokens = r.total_tokens, cost = r.cost, "Embedding generated");
        Ok((r.embedding, r.total_tokens))
    }

    /// Embeds many texts. Batch-capable providers get parallel batches;
    /// others are embedded sequentially. Tokens consumed before a failure
    /// are returned alongside the error.
    pub async fn embed_batch(&self, ctx: &Context, texts: &[String]) -> (Result<Vec<Vec<f64>>>, i64) {
        if texts.is_empty() {
            return (Ok(Vec::new()), 0);
        }
        if let Some(bp) = self.provider.as_batch_embedding() {
            return self.embed_batch_optimized(ctx, bp, texts).await;
        }
        tracing::debug!(provider = %self.provider.id(), text_count = texts.len(),
            "Provider doesn't support batch embeddings, using sequential processing");
        let mut out = Vec::with_capacity(texts.len());
        let mut total = 0;
        for (i, t) in texts.iter().enumerate() {
            match self.embed(ctx, t).await {
                Ok((e, tok)) => {
                    total += tok;
                    out.push(e);
                }
                Err(e) => return (Err(wrapf!(e, "failed to embed text {i}")), total),
            }
        }
        (Ok(out), total)
    }

    async fn embed_batch_optimized(
        &self,
        ctx: &Context,
        bp: &dyn BatchEmbeddingProvider,
        texts: &[String],
    ) -> (Result<Vec<Vec<f64>>>, i64) {
        // errgroup.WithContext + SetLimit: first error cancels the rest, all join.
        let gctx = ctx.child();
        let mut out = vec![Vec::new(); texts.len()];
        let mut total = 0;
        let mut first_err = None;
        let starts: Vec<usize> = (0..texts.len()).step_by(self.batch_size).collect();
        let mut stream = futures::stream::iter(starts)
            .map(|start| {
                let gctx = &gctx;
                async move {
                    let end = (start + self.batch_size).min(texts.len());
                    let num = start / self.batch_size + 1;
                    ctx_err(gctx)?;
                    let r = bp
                        .create_batch_embedding(gctx, &texts[start..end])
                        .await
                        .map_err(|e| wrapf!(e, "batch {num} failed"))?;
                    Ok::<_, anyhow::Error>((start, r))
                }
            })
            .buffer_unordered(self.max_concurrency);
        while let Some(res) = stream.next().await {
            match res {
                Ok((start, r)) => {
                    total += r.total_tokens;
                    for (i, e) in r.embeddings.into_iter().enumerate() {
                        if let Some(slot) = out.get_mut(start + i) {
                            *slot = e;
                        }
                    }
                }
                Err(e) => {
                    gctx.cancel.cancel();
                    first_err.get_or_insert(e);
                }
            }
        }
        match first_err {
            Some(e) => (Err(e), total),
            None => (Ok(out), total),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use async_trait::async_trait;
    use ruagent_core::chat::Message;
    use ruagent_core::provider::{
        BatchEmbeddingResult, EmbeddingProvider, EmbeddingResult, MessageStream, ModelId,
    };
    use ruagent_core::tools::Tool;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FailThird {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl Provider for FailThird {
        fn id(&self) -> ModelId {
            ModelId::default()
        }
        fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
            Some(self)
        }
        async fn create_chat_completion_stream(
            &self,
            _: &Context,
            _: &[Message],
            _: &[Tool],
        ) -> ruagent_core::Result<MessageStream> {
            Err(ruagent_core::Error::Provider("no chat".into()))
        }
    }

    #[async_trait]
    impl EmbeddingProvider for FailThird {
        async fn create_embedding(&self, _: &Context, _: &str) -> ruagent_core::Result<EmbeddingResult> {
            if self.calls.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
                return Err(ruagent_core::Error::Provider("simulated failure".into()));
            }
            Ok(EmbeddingResult {
                embedding: vec![0.1, 0.2, 0.3],
                total_tokens: 10,
                cost: 0.001,
                ..Default::default()
            })
        }
    }

    // TestEmbedBatch_PartialUsageOnError
    #[tokio::test]
    async fn embed_batch_partial_usage_on_error() {
        let e = Embedder::new(Arc::new(FailThird {
            calls: AtomicUsize::new(0),
        }))
        .with_batch_size(10)
        .with_max_concurrency(1);
        let texts: Vec<String> = ["text1", "text2", "text3", "text4"].map(String::from).into();
        let (res, tokens) = e.embed_batch(&Context::background(), &texts).await;
        let err = res.unwrap_err();
        assert!(err.to_string().contains("simulated failure"), "{err}");
        assert_eq!(tokens, 20);
    }

    struct Batch {
        calls: AtomicUsize,
        fail: bool,
    }

    #[async_trait]
    impl Provider for Batch {
        fn id(&self) -> ModelId {
            ModelId::new("t", "batch")
        }
        fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
            Some(self)
        }
        fn as_batch_embedding(&self) -> Option<&dyn BatchEmbeddingProvider> {
            Some(self)
        }
        async fn create_chat_completion_stream(
            &self,
            _: &Context,
            _: &[Message],
            _: &[Tool],
        ) -> ruagent_core::Result<MessageStream> {
            Err(ruagent_core::Error::Provider("no chat".into()))
        }
    }

    #[async_trait]
    impl EmbeddingProvider for Batch {
        async fn create_embedding(&self, _: &Context, _: &str) -> ruagent_core::Result<EmbeddingResult> {
            unreachable!()
        }
    }

    #[async_trait]
    impl BatchEmbeddingProvider for Batch {
        async fn create_batch_embedding(
            &self,
            _: &Context,
            texts: &[String],
        ) -> ruagent_core::Result<BatchEmbeddingResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err(ruagent_core::Error::Provider("boom".into()));
            }
            Ok(BatchEmbeddingResult {
                embeddings: texts.iter().map(|t| vec![t.len() as f64]).collect(),
                total_tokens: texts.len() as i64,
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn batch_path_keeps_input_order() {
        let p = Arc::new(Batch {
            calls: AtomicUsize::new(0),
            fail: false,
        });
        let e = Embedder::new(p.clone()).with_batch_size(2).with_max_concurrency(3);
        let texts: Vec<String> = (0..5).map(|i| "x".repeat(i + 1)).collect();
        let (res, tokens) = e.embed_batch(&Context::background(), &texts).await;
        let out = res.unwrap();
        assert_eq!(out, (1..=5).map(|i| vec![i as f64]).collect::<Vec<_>>());
        assert_eq!(tokens, 5);
        assert_eq!(p.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn batch_error_is_wrapped_and_empty_input_is_noop() {
        let e = Embedder::new(Arc::new(Batch {
            calls: AtomicUsize::new(0),
            fail: true,
        }));
        let (res, _) = e.embed_batch(&Context::background(), &["a".into()]).await;
        assert_eq!(res.unwrap_err().to_string(), "batch 1 failed: provider: boom");
        let (res, t) = e.embed_batch(&Context::background(), &[]).await;
        assert!(res.unwrap().is_empty() && t == 0);
    }
}
