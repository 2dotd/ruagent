//! Port of `strategy/chunked_embeddings.go`.

use std::sync::Arc;

use anyhow::anyhow;
use ruagent_config::latest::RAGStrategyConfig;
use ruagent_core::Context;

use super::vector_store::VectorStoreDb;
use super::{
    build_should_ignore, create_embedder, create_embedding_provider, get_param, get_param_ptr, merge_doc_paths,
    parse_chunking_config, resolve_database_path, BuildContext, Config, EventSender, VectorStore, VectorStoreConfig,
};
use crate::errors::Result;
use crate::wrapf;

/// Opens the platform vector store (sqlite natively, memory on wasm).
pub(crate) fn new_vector_db(db_path: &str, dims: usize, strategy_name: &str, semantic: bool) -> Result<Arc<dyn VectorStoreDb>> {
    #[cfg(not(target_family = "wasm"))]
    {
        Ok(Arc::new(super::SqliteVectorDb::open(db_path, dims, strategy_name, semantic)?))
    }
    #[cfg(target_family = "wasm")]
    {
        tracing::info!(vector_dimensions = dims, path = db_path, strategy = strategy_name, "Vector database initialized in memory");
        Ok(Arc::new(super::MemoryVectorDb::new(dims, semantic)))
    }
}

pub(crate) struct VectorParams {
    pub dims: usize,
    pub similarity_metric: String,
    pub threshold: f64,
    pub batch_size: i64,
    pub max_concurrency: i64,
    pub file_index_concurrency: i64,
}

pub(crate) fn vector_params(cfg: &RAGStrategyConfig, strategy_name: &str) -> Result<VectorParams> {
    // Required: dimensionality depends on the model and a wrong default
    // would corrupt the database.
    let dims = get_param_ptr::<i64>(&cfg.params, "vector_dimensions")
        .ok_or_else(|| anyhow!("'vector_dimensions' parameter required for {strategy_name} strategy"))?;
    Ok(VectorParams {
        dims: dims.max(0) as usize,
        similarity_metric: get_param(&cfg.params, "similarity_metric", "cosine_similarity".to_string()),
        threshold: get_param(&cfg.params, "threshold", 0.5),
        batch_size: get_param(&cfg.params, "embedding_batch_size", 50),
        max_concurrency: get_param(&cfg.params, "max_embedding_concurrency", 3),
        file_index_concurrency: get_param(&cfg.params, "max_indexing_concurrency", 3),
    })
}

/// Go `NewChunkedEmbeddingsFromConfig`: embeds chunks directly.
pub async fn new_chunked_embeddings_from_config(ctx: &Context, cfg: &RAGStrategyConfig, build_ctx: &BuildContext, events: Option<EventSender>) -> Result<Config> {
    const NAME: &str = "chunked-embeddings";
    let model_name = get_param(&cfg.params, "embedding_model", String::new());
    if model_name.is_empty() {
        return Err(anyhow!("'embedding_model' parameter required for {NAME} strategy"));
    }
    if get_param_ptr::<i64>(&cfg.params, "vector_dimensions").is_none() {
        return Err(anyhow!("'vector_dimensions' parameter required for {NAME} strategy"));
    }
    let emb = create_embedding_provider(ctx, &model_name, build_ctx).await?;
    let p = vector_params(cfg, NAME)?;
    let docs = merge_doc_paths(&build_ctx.shared_docs, &cfg.docs, &build_ctx.parent_dir);
    let db_path = resolve_database_path(
        &cfg.database,
        &build_ctx.parent_dir,
        &format!("rag_{}_chunked_embeddings.db", build_ctx.rag_name),
    )
    .map_err(|e| wrapf!(e, "invalid database config"))?;
    let db = new_vector_db(&db_path, p.dims, NAME, false).map_err(|e| wrapf!(e, "failed to create database"))?;
    let chunking = parse_chunking_config(cfg);
    let store = VectorStore::new(VectorStoreConfig {
        name: NAME.into(),
        database: db,
        embedder: create_embedder(emb.provider, p.batch_size, p.max_concurrency),
        events,
        similarity_metric: p.similarity_metric,
        model_id: emb.model_id,
        models_store: emb.models_store,
        embedding_concurrency: p.max_concurrency,
        file_index_concurrency: p.file_index_concurrency,
        chunking,
        should_ignore: build_should_ignore(build_ctx, &cfg.params),
    });
    Ok(Config {
        name: NAME.into(),
        strategy: Arc::new(store),
        docs,
        limit: if cfg.limit == 0 { 5 } else { cfg.limit as usize },
        threshold: p.threshold,
        chunking,
    })
}
