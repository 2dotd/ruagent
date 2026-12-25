//! Port of `strategy/embedding.go`.

use std::sync::Arc;

use anyhow::anyhow;
use ruagent_core::provider::{ModelId, Provider};
use ruagent_core::Context;
use ruagent_model::config::ModelConfig;

use super::{resolve_model_config, BuildContext};
use crate::embed::Embedder;
use crate::errors::Result;
use crate::seams::ModelStore;
use crate::wrapf;

/// Go `config.AutoEmbeddingModelConfigs` (configload is not published yet).
pub(crate) const AUTO_EMBEDDING_MODELS: &[(&str, &str)] =
    &[("openai", "text-embedding-3-small"), ("dmr", "ai/embeddinggemma")];

/// Go `EmbeddingConfig`.
pub struct EmbeddingConfig {
    pub provider: Arc<dyn Provider>,
    /// Provider/model identity used for pricing.
    pub model_id: ModelId,
    pub models_store: Option<Arc<dyn ModelStore>>,
}

/// Go `CreateEmbeddingProvider`: `auto`, inline `provider/model`, or a named model.
pub async fn create_embedding_provider(ctx: &Context, model_name: &str, build_ctx: &BuildContext) -> Result<EmbeddingConfig> {
    let (provider, model_id) = if model_name == "auto" {
        let p = create_auto_embedding_model(ctx, build_ctx)
            .await
            .map_err(|e| wrapf!(e, "failed to create auto embedding model"))?;
        let id = p.id();
        (p, id)
    } else {
        let cfg = resolve_model_config(model_name, &build_ctx.models)
            .map_err(|e| wrapf!(e, "model '{model_name}' not found"))?;
        let p = build_ctx
            .new_provider(ctx, &cfg)
            .await
            .map_err(|e| wrapf!(e, "failed to create embedding model"))?;
        (p, ModelId::new(cfg.provider, cfg.model))
    };
    Ok(EmbeddingConfig {
        provider,
        model_id,
        models_store: build_ctx.runtime_config.models_dev_store.clone(),
    })
}

async fn create_auto_embedding_model(ctx: &Context, build_ctx: &BuildContext) -> Result<Arc<dyn Provider>> {
    let mut last = None;
    for (provider, model) in AUTO_EMBEDDING_MODELS {
        let cfg = ModelConfig {
            provider: (*provider).into(),
            model: (*model).into(),
            ..Default::default()
        };
        match build_ctx.new_provider(ctx, &cfg).await {
            Ok(p) => return Ok(p),
            Err(e) => last = Some(e),
        }
    }
    match last {
        None => Err(anyhow!("failed to create auto embedding model: no candidates configured")),
        Some(e) => Err(wrapf!(e, "failed to create auto embedding model")),
    }
}

/// Go `CreateEmbedder`.
pub fn create_embedder(p: Arc<dyn Provider>, batch_size: i64, max_concurrency: i64) -> Embedder {
    Embedder::new(p)
        .with_batch_size(batch_size)
        .with_max_concurrency(max_concurrency)
}
