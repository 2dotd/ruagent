//! Port of `pkg/rag/strategy`.

mod bm25;
mod bm25_database;
mod chunked_embeddings;
mod embedding;
mod helpers;
mod indexing_errors;
mod memory_database;
mod semantic_embeddings;
mod source;
mod sqlite_vector_db;
mod vector_store;
pub mod watch;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::anyhow;
use async_trait::async_trait;
use ruagent_config::latest::RAGStrategyConfig;
use ruagent_core::provider::Provider;
use ruagent_core::Context;
use ruagent_model::config::{environment, ModelConfig};
use tokio::sync::mpsc;

use crate::database::SearchResult;
use crate::errors::Result;
use crate::seams::{Models, Providers, RuntimeConfig};
use crate::types::{Event, Usage};

pub use bm25::{new_bm25_from_config, Bm25Strategy};
pub use bm25_database::Bm25Database;
pub use chunked_embeddings::new_chunked_embeddings_from_config;
pub use embedding::{create_embedder, create_embedding_provider, EmbeddingConfig};
pub use helpers::*;
pub use indexing_errors::{classify_model_call_error, is_indexing_aborted, IndexingAborted};
pub use memory_database::{MemoryBm25Db, MemoryVectorDb};
pub use semantic_embeddings::new_semantic_embeddings_from_config;
pub use source::{DocumentSource, FileSource, MemorySource};
pub use vector_store::{
    DefaultEmbeddingInputBuilder, EmbeddingInputBuilder, VectorSearchResultData, VectorStore,
    VectorStoreConfig, VectorStoreDb,
};

#[cfg(not(target_family = "wasm"))]
pub use bm25_database::SqliteBm25Db;
#[cfg(not(target_family = "wasm"))]
pub use sqlite_vector_db::SqliteVectorDb;

pub type EventSender = mpsc::Sender<Event>;
pub type ShouldIgnoreFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Go `Strategy`.
#[async_trait]
pub trait Strategy: Send + Sync {
    /// Indexes all documents from the given paths.
    async fn initialize(&self, ctx: &Context, doc_paths: &[String], chunking: &ChunkingConfig) -> Result<()>;

    /// `num_results` is the candidate limit before fusion.
    async fn query(&self, ctx: &Context, query: &str, num_results: usize, threshold: f64) -> Result<(Vec<SearchResult>, Usage)>;

    async fn check_and_reindex_changed_files(&self, ctx: &Context, doc_paths: &[String], chunking: &ChunkingConfig) -> Result<()>;

    /// Blocks until cancellation or failure; `Ok` if nothing needs watching.
    /// One active call per strategy; join it before [`Strategy::close`].
    async fn watch_files(&self, ctx: &Context, doc_paths: &[String], chunking: &ChunkingConfig) -> Result<()>;

    fn close(&self) -> Result<()>;

    /// Go type assertion `s.(DocumentIndexer)`.
    fn as_document_indexer(&self) -> Option<&dyn DocumentIndexer> {
        None
    }

    /// Concrete-type access for wrappers (Go type assertions on the value).
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }
}

/// Go `DocumentIndexer`: indexes in-memory documents keyed by logical path.
#[async_trait]
pub trait DocumentIndexer: Send + Sync {
    async fn initialize_documents(&self, ctx: &Context, docs: &BTreeMap<String, Vec<u8>>, chunking: &ChunkingConfig) -> Result<()>;
}

/// Go `strategy.Config`.
#[derive(Clone)]
pub struct Config {
    pub name: String,
    pub strategy: Arc<dyn Strategy>,
    pub docs: Vec<String>,
    pub limit: usize,
    pub threshold: f64,
    pub chunking: ChunkingConfig,
}

/// Go `ChunkingConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChunkingConfig {
    pub size: i64,
    pub overlap: i64,
    pub respect_word_boundaries: bool,
    pub code_aware: bool,
}

/// Go `BuildContext`.
#[derive(Clone)]
pub struct BuildContext {
    pub rag_name: String,
    pub parent_dir: String,
    pub shared_docs: Vec<String>,
    pub models: Models,
    pub providers: Providers,
    pub env: Arc<dyn environment::Provider>,
    pub models_gateway: String,
    /// Respect VCS ignore files (e.g. `.gitignore`).
    pub respect_vcs: bool,
    pub runtime_config: Arc<RuntimeConfig>,
}

impl BuildContext {
    /// Go `BuildContext.NewProvider`.
    pub async fn new_provider(&self, ctx: &Context, cfg: &ModelConfig) -> Result<Arc<dyn Provider>> {
        self.runtime_config
            .provider_registry_or_default()
            .new_provider(ctx, cfg, self.env.clone(), &self.models_gateway, &self.providers)
            .await
    }
}

/// Go `BuildStrategy`.
pub async fn build_strategy(ctx: &Context, cfg: &RAGStrategyConfig, build_ctx: &BuildContext, events: Option<EventSender>) -> Result<Config> {
    match cfg.r#type.as_str() {
        "chunked-embeddings" => new_chunked_embeddings_from_config(ctx, cfg, build_ctx, events).await,
        "semantic-embeddings" => new_semantic_embeddings_from_config(ctx, cfg, build_ctx, events).await,
        "bm25" => new_bm25_from_config(ctx, cfg, build_ctx, events).await,
        other => Err(anyhow!(
            "unknown strategy type: {other} (available: chunked-embeddings, semantic-embeddings, bm25)"
        )),
    }
}

#[cfg(test)]
pub(crate) mod testutil;
