//! Port of `strategy/vector_store.go`: embedding-based indexing/retrieval
//! shared by chunked-embeddings and semantic-embeddings.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::anyhow;
use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::provider::ModelId;
use ruagent_core::Context;

use super::indexing_errors::{
    classify_model_call_error, is_gate_arming_transient_error, is_indexing_aborted,
};
use super::source::{collect_files, DocumentSource, FileSource, MemorySource};
use super::watch::{watch_file_changes, NotifyWatcher, WatchHooks};
use super::{emit_event, ChunkingConfig, DocumentIndexer, EventSender, ShouldIgnoreFn, Strategy};
use crate::chunk::{Chunk, DocumentProcessor, TextDocumentProcessor};
use crate::database::{Document, FileMetadata, SearchResult};
use crate::embed::Embedder;
use crate::errors::{ctx_err, Result};
use crate::seams::ModelStore;
use crate::treesitter;
use crate::types::{Event, EventType, Progress, Usage};
use crate::wrapf;

/// Go `vectorStoreDB`.
#[async_trait]
pub trait VectorStoreDb: Send + Sync {
    /// Atomically replaces a file's indexed state (old or new version, never
    /// half-written). Call only after every model call for the file succeeded.
    async fn replace_file_documents(
        &self,
        ctx: &Context,
        meta: FileMetadata,
        docs: Vec<Document>,
        embeddings: Vec<Vec<f64>>,
        embedding_inputs: Vec<String>,
    ) -> Result<()>;
    async fn search_similar_vectors(
        &self,
        ctx: &Context,
        query: &[f64],
        limit: usize,
    ) -> Result<Vec<VectorSearchResultData>>;
    /// Removes the file metadata and all its chunks.
    async fn delete_documents_by_path(&self, ctx: &Context, source_path: &str) -> Result<()>;
    async fn get_file_metadata(
        &self,
        ctx: &Context,
        source_path: &str,
    ) -> Result<Option<FileMetadata>>;
    async fn get_all_file_metadata(&self, ctx: &Context) -> Result<Vec<FileMetadata>>;
    fn close(&self) -> Result<()>;
}

/// Go `VectorSearchResultData` (the deprecated, always-nil `Embedding` field is dropped).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VectorSearchResultData {
    pub document: Document,
    /// Only populated for semantic-embeddings.
    pub embedding_input: String,
    pub similarity: f64,
}

/// Go `EmbeddingInputBuilder`: the text sent to the embedding model for a chunk.
#[async_trait]
pub trait EmbeddingInputBuilder: Send + Sync {
    async fn build_embedding_input(
        &self,
        ctx: &Context,
        source_path: &str,
        ch: &Chunk,
    ) -> Result<String>;
}

/// Raw chunk content (chunked-embeddings).
pub struct DefaultEmbeddingInputBuilder;

#[async_trait]
impl EmbeddingInputBuilder for DefaultEmbeddingInputBuilder {
    async fn build_embedding_input(&self, _: &Context, _: &str, ch: &Chunk) -> Result<String> {
        Ok(ch.content.clone())
    }
}

/// Go `VectorStoreConfig`.
pub struct VectorStoreConfig {
    pub name: String,
    pub database: Arc<dyn VectorStoreDb>,
    pub embedder: Embedder,
    pub events: Option<EventSender>,
    pub similarity_metric: String,
    pub model_id: ModelId,
    pub models_store: Option<Arc<dyn ModelStore>>,
    pub embedding_concurrency: i64,
    pub file_index_concurrency: i64,
    pub chunking: ChunkingConfig,
    pub should_ignore: Option<ShouldIgnoreFn>,
}

/// Go `VectorStore`.
pub struct VectorStore {
    name: String,
    pub(crate) db: Arc<dyn VectorStoreDb>,
    embedder: Option<Embedder>,
    doc_processor: Box<dyn DocumentProcessor>,
    pub(crate) file_hashes: Mutex<HashMap<String, String>>,
    pub(crate) events: Option<EventSender>,
    should_ignore: Option<ShouldIgnoreFn>,
    #[allow(dead_code)]
    similarity_metric: String,
    usage: Mutex<(i64, f64)>,
    model_id: ModelId,
    models_store: Option<Arc<dyn ModelStore>>,
    embedding_input_builder: RwLock<Arc<dyn EmbeddingInputBuilder>>,
    embedding_concurrency: usize,
    file_index_concurrency: usize,
}

pub(crate) fn new_document_processor(c: &ChunkingConfig) -> Box<dyn DocumentProcessor> {
    if c.code_aware {
        Box::new(treesitter::new_document_processor(
            c.size,
            c.overlap,
            c.respect_word_boundaries,
        ))
    } else {
        Box::new(TextDocumentProcessor::new(
            c.size,
            c.overlap,
            c.respect_word_boundaries,
        ))
    }
}

fn base_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

impl VectorStore {
    /// Go `NewVectorStore`.
    pub fn new(cfg: VectorStoreConfig) -> Self {
        Self {
            name: cfg.name,
            db: cfg.database,
            embedder: Some(cfg.embedder),
            doc_processor: new_document_processor(&cfg.chunking),
            file_hashes: Mutex::new(HashMap::new()),
            events: cfg.events,
            should_ignore: cfg.should_ignore,
            similarity_metric: cfg.similarity_metric,
            usage: Mutex::new((0, 0.0)),
            model_id: cfg.model_id,
            models_store: cfg.models_store,
            embedding_input_builder: RwLock::new(Arc::new(DefaultEmbeddingInputBuilder)),
            embedding_concurrency: cfg.embedding_concurrency.max(1) as usize,
            file_index_concurrency: cfg.file_index_concurrency.max(1) as usize,
        }
    }

    /// Bare store for unit tests of the input builder / cleanup paths.
    #[cfg(test)]
    pub(crate) fn bare(
        db: Arc<dyn VectorStoreDb>,
        embedding_concurrency: usize,
        builder: Arc<dyn EmbeddingInputBuilder>,
    ) -> Self {
        Self {
            name: String::new(),
            db,
            embedder: None,
            doc_processor: new_document_processor(&ChunkingConfig::default()),
            file_hashes: Mutex::new(HashMap::new()),
            events: None,
            should_ignore: None,
            similarity_metric: String::new(),
            usage: Mutex::new((0, 0.0)),
            model_id: ModelId::default(),
            models_store: None,
            embedding_input_builder: RwLock::new(builder),
            embedding_concurrency,
            file_index_concurrency: 1,
        }
    }

    /// `None` resets to raw chunk content.
    pub fn set_embedding_input_builder(&self, builder: Option<Arc<dyn EmbeddingInputBuilder>>) {
        *self
            .embedding_input_builder
            .write()
            .unwrap_or_else(|e| e.into_inner()) =
            builder.unwrap_or_else(|| Arc::new(DefaultEmbeddingInputBuilder));
    }

    fn embedder(&self) -> Result<&Embedder> {
        self.embedder
            .as_ref()
            .ok_or_else(|| anyhow!("vector store has no embedder"))
    }

    /// Go `calculateCost`: models.dev input price per 1M tokens (DMR is free).
    async fn calculate_cost(&self, ctx: &Context, tokens: i64) -> f64 {
        let Some(store) = &self.models_store else {
            return 0.0;
        };
        if self.model_id.provider == "dmr" {
            return 0.0;
        }
        match store.get_cost(ctx, &self.model_id).await {
            Ok(Some(c)) => tokens as f64 * c.base.input / 1e6,
            Ok(None) => 0.0,
            Err(e) => {
                tracing::debug!(model_id = %self.model_id, error = %e, "Failed to get model pricing from models.dev, cost will be 0");
                0.0
            }
        }
    }

    /// Records usage and emits a cumulative usage event.
    pub fn record_usage(&self, tokens: i64, cost: f64) {
        if tokens == 0 && cost == 0.0 {
            return;
        }
        let (t, c) = {
            let mut u = self.usage.lock().unwrap_or_else(|e| e.into_inner());
            u.0 += tokens;
            u.1 += cost;
            *u
        };
        self.emit(Event {
            r#type: EventType::USAGE,
            total_tokens: t,
            cost: c,
            ..Default::default()
        });
    }

    /// Go `GetIndexingUsage`.
    pub fn get_indexing_usage(&self) -> (i64, f64) {
        *self.usage.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn files(&self, doc_paths: &[String]) -> FileSource {
        FileSource {
            paths: doc_paths.to_vec(),
            should_ignore: self.should_ignore.clone(),
        }
    }

    fn emit(&self, e: Event) {
        emit_event(&self.events, e, &self.name);
    }

    pub(crate) async fn initialize_from(
        &self,
        ctx: &Context,
        src: &dyn DocumentSource,
        doc_paths: &[String],
    ) -> Result<()> {
        if let Err(e) = self.load_existing_hashes(ctx).await {
            tracing::warn!(strategy = %self.name, error = %e, "Failed to load existing file hashes");
        }
        tracing::debug!(strategy = %self.name, paths = ?doc_paths, "Collecting files");
        let files = match src.list(ctx) {
            Ok(f) => f,
            Err(e) => {
                let e = Arc::new(e);
                self.emit(Event {
                    r#type: EventType::ERROR,
                    error: Some(e.clone()),
                    ..Default::default()
                });
                return Err(anyhow!("failed to collect files: {e}"));
            }
        };
        let mut seen = HashSet::new();
        for f in &files {
            ctx_err(ctx)?;
            seen.insert(f.clone());
        }
        if let Err(e) = self.cleanup_orphaned_documents(ctx, &seen).await {
            tracing::error!(error = %e, "Failed to cleanup orphaned documents during initialization");
        }
        if files.is_empty() {
            tracing::warn!(name = %self.name, paths = ?doc_paths, "No files found for vector store");
            return Ok(());
        }
        let mut to_index = Vec::new();
        for f in &files {
            ctx_err(ctx)?;
            match self.needs_indexing(ctx, src, f).await {
                Ok(true) => to_index.push(f.clone()),
                Ok(false) => {}
                Err(e) => {
                    tracing::error!(path = %f, error = %e, "Failed to check if file needs indexing")
                }
            }
        }
        if to_index.is_empty() {
            tracing::info!(name = %self.name, total_files = files.len(), "All files up to date, no indexing needed");
            return Ok(());
        }
        let total = to_index.len();
        self.emit(Event::new(EventType::INDEXING_STARTED));

        // errgroup.WithContext + SetLimit: an aborting file cancels the rest.
        let gctx = ctx.child();
        let indexed = Mutex::new(0usize);
        let first_gate_err: Mutex<Option<anyhow::Error>> = Mutex::new(None);
        let mut first_err = None;
        let mut stream = futures::stream::iter(to_index)
            .map(|path| {
                let gctx = &gctx;
                let indexed = &indexed;
                let first_gate_err = &first_gate_err;
                async move {
                    ctx_err(gctx)?;
                    if let Err(e) = self.index_file(gctx, src, &path).await {
                        if is_indexing_aborted(&e) || gctx.is_cancelled() {
                            tracing::error!(path = %path, error = %e, "Aborting indexing");
                            return Err(e);
                        }
                        tracing::error!(path = %path, error = %e, "Failed to index file");
                        if is_gate_arming_transient_error(&e) {
                            first_gate_err
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get_or_insert(e);
                        }
                        return Ok(());
                    }
                    let current = {
                        let mut n = indexed.lock().unwrap_or_else(|e| e.into_inner());
                        *n += 1;
                        *n
                    };
                    self.emit(Event {
                        r#type: EventType::INDEXING_PROGRESS,
                        progress: Some(Progress { current, total }),
                        ..Default::default()
                    });
                    Ok(())
                }
            })
            .buffer_unordered(self.file_index_concurrency);
        while let Some(r) = stream.next().await {
            if let Err(e) = r {
                gctx.cancel.cancel();
                first_err.get_or_insert(e);
            }
        }
        drop(stream);
        if let Some(e) = first_err {
            self.emit(Event {
                r#type: EventType::ERROR,
                error: Some(Arc::new(anyhow!("{e}"))),
                ..Default::default()
            });
            return Err(e);
        }
        let indexed = *indexed.lock().unwrap_or_else(|e| e.into_inner());
        // Every attempted file failing with a gate-arming status means the
        // provider is down: surface it so the start backoff gate engages.
        if indexed == 0 {
            if let Some(e) = first_gate_err
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let e = wrapf!(e, "indexing failed for all {total} file(s)");
                self.emit(Event {
                    r#type: EventType::ERROR,
                    error: Some(Arc::new(anyhow!("{e}"))),
                    ..Default::default()
                });
                return Err(e);
            }
        }
        if let Err(e) = self.cleanup_orphaned_documents(ctx, &seen).await {
            tracing::error!(error = %e, "Failed to cleanup orphaned documents");
        }
        self.emit(Event::new(EventType::INDEXING_COMPLETE));
        let (t, c) = self.get_indexing_usage();
        tracing::info!(name = %self.name, total_files = files.len(), indexed, total_tokens = t, total_cost = c, "Vector store initialization completed");
        Ok(())
    }

    async fn load_existing_hashes(&self, ctx: &Context) -> Result<()> {
        let meta = self
            .db
            .get_all_file_metadata(ctx)
            .await
            .map_err(|e| wrapf!(e, "failed to get file metadata"))?;
        let mut h = self.file_hashes.lock().unwrap_or_else(|e| e.into_inner());
        for m in meta {
            if m.chunk_count == 0 {
                // Leftover of the pre-fix premature-hash bug: re-index it.
                tracing::warn!(path = %m.source_path, "File metadata has zero chunks, treating as not indexed");
                continue;
            }
            h.insert(m.source_path, m.file_hash);
        }
        Ok(())
    }

    pub(crate) async fn needs_indexing(
        &self,
        ctx: &Context,
        src: &dyn DocumentSource,
        path: &str,
    ) -> Result<bool> {
        let current = src
            .hash(path)
            .map_err(|e| wrapf!(e, "failed to hash file"))?;
        let stored = self
            .file_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned();
        if stored.as_deref() == Some(current.as_str()) {
            return Ok(false);
        }
        // Another store sharing this database may already have committed it.
        match self.db.get_file_metadata(ctx, path).await {
            Err(e) => {
                tracing::warn!(path, error = %e, "Failed to read file metadata, re-indexing");
                return Ok(true);
            }
            Ok(Some(m)) if m.chunk_count > 0 && m.file_hash == current => {
                self.file_hashes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(path.to_string(), current);
                return Ok(false);
            }
            _ => {}
        }
        Ok(true)
    }

    pub(crate) async fn index_file(
        &self,
        ctx: &Context,
        src: &dyn DocumentSource,
        path: &str,
    ) -> Result<()> {
        let file_hash = src
            .hash(path)
            .map_err(|e| wrapf!(e, "failed to hash file"))?;
        let content = src
            .read(path)
            .map_err(|e| wrapf!(e, "failed to process file"))?;
        let chunks = self
            .doc_processor
            .process(path, &content)
            .map_err(|e| wrapf!(e, "failed to process file"))?;
        let mut valid = Vec::new();
        for c in chunks {
            ctx_err(ctx)?;
            if !c.content.is_empty() {
                valid.push(c);
            }
        }
        if valid.is_empty() {
            // Nothing to keep indexed: drop the previous version.
            self.db
                .delete_documents_by_path(ctx, path)
                .await
                .map_err(|e| wrapf!(e, "failed to delete old documents"))?;
            self.file_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(path);
            return Ok(());
        }
        let inputs = self
            .build_embedding_inputs(ctx, path, &valid)
            .await
            .map_err(|e| wrapf!(e, "failed to build embedding inputs"))?;
        let (res, tokens) = self.embedder()?.embed_batch(ctx, &inputs).await;
        let cost = self.calculate_cost(ctx, tokens).await;
        self.record_usage(tokens, cost);
        let embeddings = res.map_err(|e| {
            wrapf!(
                classify_model_call_error(e),
                "failed to generate embeddings"
            )
        })?;
        if embeddings.len() != valid.len() {
            return Err(anyhow!(
                "embedding count mismatch: got {} embeddings for {} chunks",
                embeddings.len(),
                valid.len()
            ));
        }
        let docs: Vec<Document> = valid
            .iter()
            .map(|c| Document {
                id: format!("{path}_{}", c.index),
                source_path: path.into(),
                chunk_index: c.index as i64,
                content: c.content.clone(),
                file_hash: file_hash.clone(),
                created_at: String::new(),
            })
            .collect();
        let meta = FileMetadata {
            source_path: path.into(),
            file_hash: file_hash.clone(),
            last_indexed: String::new(),
            chunk_count: docs.len() as i64,
        };
        self.db
            .replace_file_documents(ctx, meta, docs, embeddings, inputs)
            .await
            .map_err(|e| wrapf!(e, "failed to replace file documents"))?;
        self.file_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_string(), file_hash);
        Ok(())
    }

    async fn build_one(
        &self,
        ctx: &Context,
        builder: &dyn EmbeddingInputBuilder,
        path: &str,
        ch: &Chunk,
    ) -> Result<String> {
        let res = builder.build_embedding_input(ctx, path, ch).await;
        let (text, err) = match res {
            Ok(t) => (t, None),
            Err(e) => {
                let e = classify_model_call_error(e);
                if is_indexing_aborted(&e) {
                    return Err(wrapf!(
                        e,
                        "failed to build embedding input for chunk {} of {path}",
                        ch.index
                    ));
                }
                (String::new(), Some(e))
            }
        };
        if err.is_some() || text.trim().is_empty() {
            tracing::warn!(strategy = %self.name, path, chunk_index = ch.index, error = ?err.as_ref().map(|e| e.to_string()),
                "Embedding input builder failed; falling back to raw chunk content");
            return Ok(ch.content.clone());
        }
        Ok(text)
    }

    /// Go `buildEmbeddingInputs`: parallel when `embedding_concurrency > 1`;
    /// cancellation joins builders already running before returning.
    pub(crate) async fn build_embedding_inputs(
        &self,
        ctx: &Context,
        path: &str,
        chunks: &[Chunk],
    ) -> Result<Vec<String>> {
        let builder = self
            .embedding_input_builder
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if self.embedding_concurrency <= 1 {
            let mut out = Vec::with_capacity(chunks.len());
            for ch in chunks {
                ctx_err(ctx)?;
                out.push(self.build_one(ctx, builder.as_ref(), path, ch).await?);
            }
            return Ok(out);
        }
        let gctx = ctx.child();
        let mut out = vec![String::new(); chunks.len()];
        let mut first_err = None;
        let mut stream = futures::stream::iter(0..chunks.len())
            .map(|i| {
                let ch = &chunks[i];
                let gctx = &gctx;
                let builder = builder.clone();
                async move {
                    ctx_err(gctx)?;
                    Ok::<_, anyhow::Error>((
                        i,
                        self.build_one(gctx, builder.as_ref(), path, ch).await?,
                    ))
                }
            })
            .buffer_unordered(self.embedding_concurrency);
        while let Some(r) = stream.next().await {
            match r {
                Ok((i, t)) => out[i] = t,
                Err(e) => {
                    gctx.cancel.cancel();
                    first_err.get_or_insert(e);
                }
            }
        }
        if let Some(e) = first_err {
            return Err(e);
        }
        ctx_err(ctx)?;
        Ok(out)
    }

    pub(crate) async fn cleanup_orphaned_documents(
        &self,
        ctx: &Context,
        seen: &HashSet<String>,
    ) -> Result<()> {
        let meta = self
            .db
            .get_all_file_metadata(ctx)
            .await
            .map_err(|e| wrapf!(e, "failed to get file metadata"))?;
        let mut deleted = 0;
        for m in meta {
            ctx_err(ctx)?;
            if seen.contains(&m.source_path) {
                continue;
            }
            tracing::info!(path = %m.source_path, "Removing embeddings of orphaned documents");
            if let Err(e) = self.db.delete_documents_by_path(ctx, &m.source_path).await {
                tracing::error!(path = %m.source_path, error = %e, "Failed to delete orphaned documents");
                continue;
            }
            self.file_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&m.source_path);
            deleted += 1;
        }
        if deleted > 0 {
            tracing::info!(strategy = %self.name, count = deleted, "Cleaned up orphaned documents");
        }
        Ok(())
    }

    async fn cleanup_orphaned_documents_from_disk(
        &self,
        ctx: &Context,
        doc_paths: &[String],
    ) -> Result<()> {
        let files = collect_files(ctx, doc_paths, &self.should_ignore)
            .map_err(|e| wrapf!(e, "failed to collect files"))?;
        let seen: HashSet<String> = files.into_iter().collect();
        self.cleanup_orphaned_documents(ctx, &seen).await
    }

    async fn process_changes(&self, ctx: &Context, doc_paths: &[String], changed: Vec<String>) {
        if changed.is_empty() {
            return;
        }
        let src = self.files(doc_paths);
        let mut to_reindex = Vec::new();
        for file in changed {
            if ctx.is_cancelled() {
                return;
            }
            match ruagent_support::fsx::matches(&file, doc_paths) {
                Err(e) => {
                    tracing::error!(file = %file, error = %e, "Failed to match path");
                    continue;
                }
                Ok(false) => continue,
                Ok(true) => {}
            }
            if self.should_ignore.as_ref().is_some_and(|f| f(&file)) {
                continue;
            }
            match self.needs_indexing(ctx, &src, &file).await {
                Ok(true) => to_reindex.push(file),
                Ok(false) => {}
                Err(e) => {
                    tracing::debug!(path = %file, error = %e, "File no longer exists or inaccessible")
                }
            }
        }
        if to_reindex.is_empty() {
            return;
        }
        let n = to_reindex.len();
        self.emit(Event {
            r#type: EventType::INDEXING_STARTED,
            message: format!("Re-indexing {n} changed file(s)"),
            ..Default::default()
        });
        for (i, file) in to_reindex.iter().enumerate() {
            if ctx.is_cancelled() {
                return;
            }
            self.emit(Event {
                r#type: EventType::INDEXING_PROGRESS,
                message: format!("Re-indexing: {}", base_name(file)),
                progress: Some(Progress {
                    current: i + 1,
                    total: n,
                }),
                ..Default::default()
            });
            if let Err(e) = self.index_file(ctx, &src, file).await {
                tracing::error!(path = %file, error = %e, "Failed to re-index file");
                let aborted = is_indexing_aborted(&e);
                self.emit(Event {
                    r#type: EventType::ERROR,
                    message: format!("Failed to re-index: {}", base_name(file)),
                    error: Some(Arc::new(e)),
                    ..Default::default()
                });
                if aborted {
                    break;
                }
            }
        }
        if let Err(e) = self
            .cleanup_orphaned_documents_from_disk(ctx, doc_paths)
            .await
        {
            tracing::error!(error = %e, "Failed to cleanup orphaned documents");
        }
        self.emit(Event {
            r#type: EventType("indexing_completed"),
            message: format!("Re-indexed {n} file(s)"),
            ..Default::default()
        });
    }

    async fn add_path_to_watcher(
        &self,
        ctx: &Context,
        watcher: &NotifyWatcher,
        path: &str,
    ) -> Result<()> {
        let files = collect_files(ctx, &[path.to_string()], &self.should_ignore)
            .map_err(|e| wrapf!(e, "failed to collect files for watching"))?;
        let mut watched = HashSet::new();
        for f in &files {
            if let Some(dir) = Path::new(f).parent() {
                let dir = dir.to_string_lossy().into_owned();
                if !watched.contains(&dir) {
                    match watcher.add(&dir) {
                        Ok(()) => {
                            watched.insert(dir);
                        }
                        Err(e) => {
                            tracing::warn!(dir = %dir, error = %e, "Failed to watch directory")
                        }
                    }
                }
            }
        }
        if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
            let mut stack = vec![std::path::PathBuf::from(path)];
            while let Some(d) = stack.pop() {
                let ds = d.to_string_lossy().into_owned();
                if !watched.contains(&ds) && watcher.add(&ds).is_ok() {
                    watched.insert(ds);
                }
                if let Ok(rd) = std::fs::read_dir(&d) {
                    for e in rd.flatten() {
                        if e.file_type().is_ok_and(|t| t.is_dir()) {
                            stack.push(e.path());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

struct VectorWatchHooks<'a> {
    store: &'a VectorStore,
    watcher: Arc<NotifyWatcher>,
    doc_paths: &'a [String],
}

#[async_trait]
impl WatchHooks for VectorWatchHooks<'_> {
    async fn add_path(&self, ctx: &Context, path: &str) -> Result<()> {
        self.store
            .add_path_to_watcher(ctx, &self.watcher, path)
            .await
    }
    async fn process(&self, ctx: &Context, files: Vec<String>) {
        self.store.process_changes(ctx, self.doc_paths, files).await
    }
    async fn rescan(&self, ctx: &Context) -> Result<()> {
        self.store
            .check_and_reindex_changed_files(ctx, self.doc_paths, &ChunkingConfig::default())
            .await
    }
    fn close_watcher(&self) -> Result<()> {
        self.watcher.close();
        Ok(())
    }
}

#[async_trait]
impl Strategy for VectorStore {
    async fn initialize(
        &self,
        ctx: &Context,
        doc_paths: &[String],
        chunking: &ChunkingConfig,
    ) -> Result<()> {
        tracing::info!(name = %self.name, doc_paths = ?doc_paths, chunk_size = chunking.size, chunk_overlap = chunking.overlap,
            code_aware = chunking.code_aware, "Starting vector store initialization");
        self.initialize_from(ctx, &self.files(doc_paths), doc_paths)
            .await
    }

    async fn query(
        &self,
        ctx: &Context,
        query: &str,
        num_results: usize,
        threshold: f64,
    ) -> Result<(Vec<SearchResult>, Usage)> {
        let res = self.embedder()?.embed(ctx, query).await;
        let tokens = res.as_ref().map(|r| r.1).unwrap_or(0);
        let usage = Usage {
            total_tokens: tokens,
            cost: self.calculate_cost(ctx, tokens).await,
            model_id: ruagent_model::modelsdev::id_string(&self.model_id),
        };
        let (emb, _) = res.map_err(|e| wrapf!(e, "failed to generate query embedding"))?;
        let results = self
            .db
            .search_similar_vectors(ctx, &emb, num_results)
            .await
            .map_err(|e| wrapf!(e, "failed to search"))?;
        let out = results
            .into_iter()
            .filter(|r| r.similarity >= threshold)
            .map(|r| SearchResult {
                document: r.document,
                similarity: r.similarity,
            })
            .collect();
        Ok((out, usage))
    }

    async fn check_and_reindex_changed_files(
        &self,
        ctx: &Context,
        doc_paths: &[String],
        _: &ChunkingConfig,
    ) -> Result<()> {
        let src = self.files(doc_paths);
        let files = src
            .list(ctx)
            .map_err(|e| wrapf!(e, "failed to collect files"))?;
        let mut seen = HashSet::new();
        for f in files {
            ctx_err(ctx)?;
            seen.insert(f.clone());
            match self.needs_indexing(ctx, &src, &f).await {
                Err(e) => {
                    tracing::error!(path = %f, error = %e, "Failed to check if file needs indexing");
                    continue;
                }
                Ok(false) => continue,
                Ok(true) => {}
            }
            tracing::info!(path = %f, "File changed, re-indexing");
            if let Err(e) = self.index_file(ctx, &src, &f).await {
                if is_indexing_aborted(&e) {
                    return Err(wrapf!(e, "failed to re-index file {f}"));
                }
                tracing::error!(path = %f, error = %e, "Failed to re-index file");
            }
        }
        if let Err(e) = self.cleanup_orphaned_documents(ctx, &seen).await {
            tracing::error!(error = %e, "Failed to cleanup orphaned documents during file watch");
        }
        Ok(())
    }

    async fn watch_files(
        &self,
        ctx: &Context,
        doc_paths: &[String],
        _: &ChunkingConfig,
    ) -> Result<()> {
        ctx_err(ctx)?;
        let (watcher, mut events, mut errors) = NotifyWatcher::new()?;
        tracing::info!(strategy = %self.name, paths = ?doc_paths, "File watcher started");
        let hooks = VectorWatchHooks {
            store: self,
            watcher,
            doc_paths,
        };
        // Go `watchLoop`.
        watch_file_changes(
            ctx,
            &mut events,
            &mut errors,
            &self.name,
            doc_paths,
            self.should_ignore.as_ref(),
            &hooks,
        )
        .await
    }

    fn close(&self) -> Result<()> {
        self.db.close()
    }

    fn as_document_indexer(&self) -> Option<&dyn DocumentIndexer> {
        Some(self)
    }
}

#[async_trait]
impl DocumentIndexer for VectorStore {
    async fn initialize_documents(
        &self,
        ctx: &Context,
        docs: &BTreeMap<String, Vec<u8>>,
        _: &ChunkingConfig,
    ) -> Result<()> {
        tracing::info!(name = %self.name, documents = docs.len(), "Starting vector store initialization from supplied documents");
        let keys: Vec<String> = docs.keys().cloned().collect();
        self.initialize_from(ctx, &MemorySource(docs.clone()), &keys)
            .await
    }
}

#[cfg(test)]
mod tests;
