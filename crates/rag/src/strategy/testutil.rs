//! Fakes shared by the strategy tests (Go `vector_store_test.go` helpers).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::future::BoxFuture;
use ruagent_core::chat::Message;
use ruagent_core::provider::{EmbeddingProvider, EmbeddingResult, MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::Context;

use super::vector_store::{VectorSearchResultData, VectorStoreDb};
use super::{ChunkingConfig, VectorStore, VectorStoreConfig};
use crate::database::{Document, FileMetadata};
use crate::embed::Embedder;
use crate::errors::Result;

pub type ErrFn = Arc<dyn Fn() -> ruagent_core::Error + Send + Sync>;

pub fn status_err(code: u16, msg: &str) -> ErrFn {
    let msg = msg.to_string();
    Arc::new(move || ruagent_core::Error::Status {
        status: code,
        retry_after: None,
        message: format!("HTTP {code}: {msg}"),
    })
}

pub fn plain_err(msg: &str) -> ErrFn {
    let msg = msg.to_string();
    Arc::new(move || ruagent_core::Error::Other(anyhow::anyhow!("{msg}")))
}

/// Counts embedding calls; fails every call, or only the first `fail_first`.
#[derive(Default)]
pub struct FakeEmbeddingProvider {
    pub calls: AtomicI64,
    pub err: Option<ErrFn>,
    pub fail_first: AtomicI64,
}

impl FakeEmbeddingProvider {
    pub fn failing(err: Option<ErrFn>) -> Arc<Self> {
        Arc::new(Self {
            err,
            ..Default::default()
        })
    }
}

#[async_trait]
impl Provider for FakeEmbeddingProvider {
    fn id(&self) -> ModelId {
        ModelId::new("test", "fake-embed")
    }
    fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
        Some(self)
    }
    async fn create_chat_completion_stream(&self, _: &Context, _: &[Message], _: &[Tool]) -> ruagent_core::Result<MessageStream> {
        Err(ruagent_core::Error::Provider("not implemented".into()))
    }
}

#[async_trait]
impl EmbeddingProvider for FakeEmbeddingProvider {
    async fn create_embedding(&self, _: &Context, _: &str) -> ruagent_core::Result<EmbeddingResult> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        let ff = self.fail_first.load(Ordering::SeqCst);
        if let Some(e) = &self.err {
            if ff <= 0 || n <= ff {
                return Err(e());
            }
        }
        Ok(EmbeddingResult {
            embedding: vec![0.1, 0.2],
            total_tokens: 1,
            ..Default::default()
        })
    }
}

pub type OnReplace = Arc<dyn Fn(&Context, &FileMetadata) -> BoxFuture<'static, Result<()>> + Send + Sync>;

/// In-memory `VectorStoreDb` driving indexing in tests; `on_replace` can fail
/// a commit, leaving the file as it was.
#[derive(Default)]
pub struct FakeVectorDb {
    pub metadata: Mutex<HashMap<String, FileMetadata>>,
    pub docs: Mutex<HashMap<String, Vec<Document>>>,
    pub on_replace: Mutex<Option<OnReplace>>,
}

#[async_trait]
impl VectorStoreDb for FakeVectorDb {
    async fn replace_file_documents(&self, ctx: &Context, meta: FileMetadata, docs: Vec<Document>, _: Vec<Vec<f64>>, _: Vec<String>) -> Result<()> {
        let hook = self.on_replace.lock().unwrap().clone();
        if let Some(h) = hook {
            h(ctx, &meta).await?;
        }
        self.docs.lock().unwrap().insert(meta.source_path.clone(), docs);
        self.metadata.lock().unwrap().insert(meta.source_path.clone(), meta);
        Ok(())
    }
    async fn search_similar_vectors(&self, _: &Context, _: &[f64], _: usize) -> Result<Vec<VectorSearchResultData>> {
        Ok(Vec::new())
    }
    async fn delete_documents_by_path(&self, _: &Context, p: &str) -> Result<()> {
        self.docs.lock().unwrap().remove(p);
        self.metadata.lock().unwrap().remove(p);
        Ok(())
    }
    async fn get_file_metadata(&self, _: &Context, p: &str) -> Result<Option<FileMetadata>> {
        Ok(self.metadata.lock().unwrap().get(p).cloned())
    }
    async fn get_all_file_metadata(&self, _: &Context) -> Result<Vec<FileMetadata>> {
        Ok(self.metadata.lock().unwrap().values().cloned().collect())
    }
    fn close(&self) -> Result<()> {
        Ok(())
    }
}

/// Go `writeTestDocs`.
pub fn write_test_docs(dir: &std::path::Path, n: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            let p = dir.join(format!("doc{i}.txt"));
            std::fs::write(&p, format!("document {i} content")).unwrap();
            p.to_string_lossy().into_owned()
        })
        .collect()
}

/// Go `newVectorStoreWithDBAndConcurrency`.
pub fn new_vector_store_with_db(fake: Arc<FakeEmbeddingProvider>, db: Arc<dyn VectorStoreDb>, file_index_concurrency: i64) -> VectorStore {
    VectorStore::new(VectorStoreConfig {
        name: "test".into(),
        database: db,
        embedder: Embedder::new(fake),
        events: None,
        similarity_metric: String::new(),
        model_id: ModelId::default(),
        models_store: None,
        embedding_concurrency: 1,
        file_index_concurrency,
        chunking: ChunkingConfig {
            size: 1024,
            ..Default::default()
        },
        should_ignore: None,
    })
}

pub fn chunking() -> ChunkingConfig {
    ChunkingConfig {
        size: 1024,
        ..Default::default()
    }
}
