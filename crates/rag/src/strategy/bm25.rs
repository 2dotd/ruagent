//! Port of `strategy/bm25.go`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::anyhow;
use async_trait::async_trait;
use ruagent_config::latest::RAGStrategyConfig;
use ruagent_core::Context;

use super::bm25_database::Bm25Database;
use super::source::{collect_files, DocumentSource, FileSource, MemorySource};
use super::vector_store::new_document_processor;
use super::watch::{watch_file_changes, NotifyWatcher, WatchHooks};
use super::{
    build_should_ignore, emit_event, get_param, merge_doc_paths, parse_chunking_config,
    resolve_database_path, BuildContext, ChunkingConfig, Config, DocumentIndexer, EventSender,
    ShouldIgnoreFn, Strategy,
};
use crate::chunk::DocumentProcessor;
use crate::database::{Document, FileMetadata, SearchResult};
use crate::errors::{ctx_err, Result};
use crate::fusion::desc;
use crate::types::{Event, EventType, Progress, Usage};
use crate::wrapf;

const STOPWORDS: &[&str] = &[
    "the", "a", "an", "and", "or", "but", "in", "on", "at", "to", "for", "of", "as", "by", "is",
    "was", "are", "were", "be", "been",
];

const REPLACED: &[char] = &[
    '.', ',', '!', '?', ';', ':', '(', ')', '[', ']', '{', '}', '"', '\'', '\n', '\t',
];

/// Opens the platform BM25 store (sqlite natively, memory on wasm).
fn new_bm25_db(db_path: &str, strategy_name: &str) -> Result<Arc<dyn Bm25Database>> {
    #[cfg(not(target_family = "wasm"))]
    {
        Ok(Arc::new(super::bm25_database::SqliteBm25Db::open(
            db_path,
            strategy_name,
        )?))
    }
    #[cfg(target_family = "wasm")]
    {
        tracing::info!(
            path = db_path,
            strategy = strategy_name,
            "BM25 database initialized in memory"
        );
        Ok(Arc::new(super::memory_database::MemoryBm25Db::new()))
    }
}

/// Go `NewBM25FromConfig`.
pub async fn new_bm25_from_config(
    _ctx: &Context,
    cfg: &RAGStrategyConfig,
    build_ctx: &BuildContext,
    events: Option<EventSender>,
) -> Result<Config> {
    let k1 = get_param(&cfg.params, "k1", 1.5);
    let b = get_param(&cfg.params, "b", 0.75);
    let threshold = get_param(&cfg.params, "threshold", 0.0);
    let docs = merge_doc_paths(&build_ctx.shared_docs, &cfg.docs, &build_ctx.parent_dir);
    let db_path = resolve_database_path(
        &cfg.database,
        &build_ctx.parent_dir,
        &format!("rag_{}_bm25.db", build_ctx.rag_name),
    )
    .map_err(|e| wrapf!(e, "invalid database config"))?;
    let db =
        new_bm25_db(&db_path, &cfg.r#type).map_err(|e| wrapf!(e, "failed to create database"))?;
    let limit = if cfg.limit == 0 {
        5
    } else {
        cfg.limit as usize
    };
    let chunking = parse_chunking_config(cfg);
    let strategy = Bm25Strategy::new(
        "bm25",
        db,
        events,
        k1,
        b,
        chunking,
        build_should_ignore(build_ctx, &cfg.params),
    );
    Ok(Config {
        name: "bm25".into(),
        strategy: Arc::new(strategy),
        docs,
        limit,
        threshold,
        chunking,
    })
}

/// Go `BM25Strategy`: keyword retrieval with TF/IDF and length normalisation.
pub struct Bm25Strategy {
    name: String,
    pub(crate) db: Arc<dyn Bm25Database>,
    doc_processor: Box<dyn DocumentProcessor>,
    file_hashes: Mutex<HashMap<String, String>>,
    events: Option<EventSender>,
    should_ignore: Option<ShouldIgnoreFn>,
    k1: f64,
    b: f64,
    pub(crate) avg_doc_length: RwLock<f64>,
    stopwords: HashSet<&'static str>,
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default()
}

impl Bm25Strategy {
    /// Go `newBM25Strategy`.
    pub fn new(
        name: &str,
        db: Arc<dyn Bm25Database>,
        events: Option<EventSender>,
        k1: f64,
        b: f64,
        chunking: ChunkingConfig,
        should_ignore: Option<ShouldIgnoreFn>,
    ) -> Self {
        Self {
            name: name.into(),
            db,
            doc_processor: new_document_processor(&chunking),
            file_hashes: Mutex::new(HashMap::new()),
            events,
            should_ignore,
            k1,
            b,
            avg_doc_length: RwLock::new(0.0),
            stopwords: STOPWORDS.iter().copied().collect(),
        }
    }

    fn emit(&self, e: Event) {
        emit_event(&self.events, e, &self.name);
    }

    fn files(&self, doc_paths: &[String]) -> FileSource {
        FileSource {
            paths: doc_paths.to_vec(),
            should_ignore: self.should_ignore.clone(),
        }
    }

    /// Lowercase, replace punctuation with spaces, split on whitespace,
    /// keep tokens longer than 2 bytes that are not stopwords.
    pub(crate) fn tokenize(&self, text: &str) -> Vec<String> {
        let lowered = text.to_lowercase();
        let replaced: String = lowered
            .chars()
            .map(|c| if REPLACED.contains(&c) { ' ' } else { c })
            .collect();
        replaced
            .split_whitespace()
            .filter(|t| t.len() > 2 && !self.stopwords.contains(t))
            .map(str::to_string)
            .collect()
    }

    fn calculate_bm25_score(
        &self,
        query_terms: &[String],
        tf: &HashMap<String, usize>,
        doc_len: f64,
        df: &HashMap<&str, usize>,
        doc_count: usize,
        avg_doc_length: f64,
    ) -> f64 {
        let mut score = 0.0;
        for term in query_terms {
            let f = *tf.get(term).unwrap_or(&0) as f64;
            if f == 0.0 {
                continue;
            }
            let term_df = *df.get(term.as_str()).unwrap_or(&0);
            if term_df == 0 {
                continue;
            }
            let idf =
                ((doc_count as f64 - term_df as f64 + 0.5) / (term_df as f64 + 0.5) + 1.0).ln();
            let numerator = f * (self.k1 + 1.0);
            let ratio = if avg_doc_length > 0.0 {
                doc_len / avg_doc_length
            } else {
                1.0
            };
            let denominator = f + self.k1 * (1.0 - self.b + self.b * ratio);
            score += idf * (numerator / denominator);
        }
        // Normalised to 0..1 for consistency with vector similarity.
        (score / query_terms.len() as f64).min(1.0)
    }

    pub(crate) async fn calculate_avg_doc_length(&self, ctx: &Context) -> Result<()> {
        let docs = self.db.get_all_documents(ctx).await?;
        let total: usize = docs.iter().map(|d| self.tokenize(&d.content).len()).sum();
        let avg = if docs.is_empty() {
            0.0
        } else {
            total as f64 / docs.len() as f64
        };
        *self
            .avg_doc_length
            .write()
            .unwrap_or_else(|e| e.into_inner()) = avg;
        tracing::debug!(strategy = %self.name, avg_length = avg, doc_count = docs.len(), "Calculated average document length");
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
            h.insert(m.source_path, m.file_hash);
        }
        Ok(())
    }

    fn needs_indexing(&self, src: &dyn DocumentSource, path: &str) -> Result<bool> {
        let current = src
            .hash(path)
            .map_err(|e| wrapf!(e, "failed to hash file"))?;
        let h = self.file_hashes.lock().unwrap_or_else(|e| e.into_inner());
        Ok(h.get(path).is_none_or_ne(&current))
    }

    async fn index_file(&self, ctx: &Context, src: &dyn DocumentSource, path: &str) -> Result<()> {
        let hash = src
            .hash(path)
            .map_err(|e| wrapf!(e, "failed to hash file"))?;
        self.db
            .delete_documents_by_path(ctx, path)
            .await
            .map_err(|e| wrapf!(e, "failed to delete old documents"))?;
        let content = src
            .read(path)
            .map_err(|e| wrapf!(e, "failed to process file"))?;
        let chunks = self
            .doc_processor
            .process(path, &content)
            .map_err(|e| wrapf!(e, "failed to process file"))?;
        let mut stored = 0;
        for c in chunks {
            ctx_err(ctx)?;
            if c.content.is_empty() {
                continue;
            }
            let doc = Document {
                id: format!("{path}_{}_{}", c.index, now_nanos()),
                source_path: path.into(),
                chunk_index: c.index as i64,
                content: c.content,
                file_hash: hash.clone(),
                created_at: String::new(),
            };
            self.db
                .add_document(ctx, doc)
                .await
                .map_err(|e| wrapf!(e, "failed to add document"))?;
            stored += 1;
        }
        self.db
            .set_file_metadata(
                ctx,
                FileMetadata {
                    source_path: path.into(),
                    file_hash: hash.clone(),
                    last_indexed: String::new(),
                    chunk_count: stored,
                },
            )
            .await
            .map_err(|e| wrapf!(e, "failed to update file metadata"))?;
        self.file_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.into(), hash);
        tracing::debug!(path, chunks = stored, "Indexed file with BM25");
        Ok(())
    }

    async fn cleanup_orphaned_documents(
        &self,
        ctx: &Context,
        seen: &HashSet<String>,
    ) -> Result<()> {
        let meta = self
            .db
            .get_all_file_metadata(ctx)
            .await
            .map_err(|e| wrapf!(e, "failed to get file metadata"))?;
        for m in meta {
            ctx_err(ctx)?;
            if seen.contains(&m.source_path) {
                continue;
            }
            if let Err(e) = self.db.delete_documents_by_path(ctx, &m.source_path).await {
                tracing::error!(path = %m.source_path, error = %e, "Failed to delete orphaned documents");
                continue;
            }
            if let Err(e) = self.db.delete_file_metadata(ctx, &m.source_path).await {
                tracing::error!(path = %m.source_path, error = %e, "Failed to delete orphaned metadata");
                continue;
            }
            self.file_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&m.source_path);
        }
        Ok(())
    }

    /// `doc_paths` is only logged; `src` decides what gets indexed.
    async fn initialize_from(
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
                self.emit(Event {
                    r#type: EventType::ERROR,
                    error: Some(Arc::new(anyhow!("{e}"))),
                    ..Default::default()
                });
                return Err(wrapf!(e, "failed to collect files"));
            }
        };
        let mut seen = HashSet::new();
        for f in &files {
            ctx_err(ctx)?;
            seen.insert(f.clone());
        }
        if let Err(e) = self.cleanup_orphaned_documents(ctx, &seen).await {
            tracing::error!(error = %e, "Failed to cleanup orphaned documents");
        }
        if files.is_empty() {
            tracing::warn!(name = %self.name, "No files found for BM25 strategy");
            return Ok(());
        }
        let mut statuses = Vec::new();
        let mut to_index = 0;
        for f in &files {
            ctx_err(ctx)?;
            match self.needs_indexing(src, f) {
                Ok(n) => {
                    statuses.push((f.clone(), n));
                    to_index += usize::from(n);
                }
                Err(e) => {
                    tracing::error!(path = %f, error = %e, "Failed to check if file needs indexing");
                    statuses.push((f.clone(), false));
                }
            }
        }
        if to_index == 0 {
            tracing::info!(name = %self.name, "All files up to date, no indexing needed");
            return Ok(());
        }
        self.emit(Event::new(EventType::INDEXING_STARTED));
        let mut indexed = 0;
        for (path, needs) in statuses {
            ctx_err(ctx)?;
            if !needs {
                continue;
            }
            indexed += 1;
            self.emit(Event {
                r#type: EventType::INDEXING_PROGRESS,
                progress: Some(Progress {
                    current: indexed,
                    total: to_index,
                }),
                ..Default::default()
            });
            if let Err(e) = self.index_file(ctx, src, &path).await {
                tracing::error!(path = %path, error = %e, "Failed to index file");
            }
        }
        if let Err(e) = self.cleanup_orphaned_documents(ctx, &seen).await {
            tracing::error!(error = %e, "Failed to cleanup orphaned documents");
        }
        if let Err(e) = self.calculate_avg_doc_length(ctx).await {
            tracing::error!(error = %e, "Failed to calculate average document length");
        }
        self.emit(Event::new(EventType::INDEXING_COMPLETE));
        tracing::info!(name = %self.name, indexed, "BM25 strategy initialization completed");
        Ok(())
    }

    async fn add_path_to_watcher(
        &self,
        ctx: &Context,
        watcher: &NotifyWatcher,
        path: &str,
    ) -> Result<()> {
        let abs = super::helpers::abs_path(path);
        let meta = match std::fs::metadata(&abs) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(wrapf!(e, "failed to stat path")),
        };
        watcher
            .add(&abs)
            .map_err(|e| wrapf!(e, "failed to add path to watcher"))?;
        if meta.is_dir() {
            let files = collect_files(ctx, &[abs], &self.should_ignore)
                .map_err(|e| wrapf!(e, "failed to collect files"))?;
            let mut visited = HashSet::new();
            for f in files {
                if let Some(dir) = Path::new(&f).parent() {
                    let d = dir.to_string_lossy().into_owned();
                    if visited.insert(d.clone()) {
                        let _ = watcher.add(&d);
                    }
                }
            }
        }
        Ok(())
    }

    async fn process_changes(&self, ctx: &Context, doc_paths: &[String], changed: Vec<String>) {
        if changed.is_empty() {
            return;
        }
        let src = self.files(doc_paths);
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
            if !matches!(self.needs_indexing(&src, &file), Ok(true)) {
                continue;
            }
            if let Err(e) = self.index_file(ctx, &src, &file).await {
                tracing::error!(path = %file, error = %e, "Failed to re-index file");
            }
        }
        let _ = self.calculate_avg_doc_length(ctx).await;
    }
}

trait NoneOrNe {
    fn is_none_or_ne(&self, v: &str) -> bool;
}

impl NoneOrNe for Option<&String> {
    fn is_none_or_ne(&self, v: &str) -> bool {
        self.is_none_or(|s| s != v)
    }
}

struct Bm25WatchHooks<'a> {
    s: &'a Bm25Strategy,
    watcher: Arc<NotifyWatcher>,
    doc_paths: &'a [String],
}

#[async_trait]
impl WatchHooks for Bm25WatchHooks<'_> {
    async fn add_path(&self, ctx: &Context, path: &str) -> Result<()> {
        self.s.add_path_to_watcher(ctx, &self.watcher, path).await
    }
    async fn process(&self, ctx: &Context, files: Vec<String>) {
        self.s.process_changes(ctx, self.doc_paths, files).await
    }
    async fn rescan(&self, ctx: &Context) -> Result<()> {
        self.s
            .check_and_reindex_changed_files(ctx, self.doc_paths, &ChunkingConfig::default())
            .await
    }
    fn close_watcher(&self) -> Result<()> {
        self.watcher.close();
        Ok(())
    }
}

#[async_trait]
impl Strategy for Bm25Strategy {
    async fn initialize(
        &self,
        ctx: &Context,
        doc_paths: &[String],
        chunking: &ChunkingConfig,
    ) -> Result<()> {
        tracing::info!(name = %self.name, doc_paths = ?doc_paths, chunk_size = chunking.size, chunk_overlap = chunking.overlap,
            "Starting BM25 strategy initialization");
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
        let terms = self.tokenize(query);
        if terms.is_empty() {
            return Err(anyhow!("query contains no valid terms"));
        }
        let all = self
            .db
            .get_all_documents(ctx)
            .await
            .map_err(|e| wrapf!(e, "failed to retrieve documents"))?;
        if all.is_empty() {
            return Ok((Vec::new(), Usage::default()));
        }
        let mut tfs = Vec::with_capacity(all.len());
        let mut lens = Vec::with_capacity(all.len());
        for d in &all {
            let tokens = self.tokenize(&d.content);
            let mut tf: HashMap<String, usize> = HashMap::with_capacity(tokens.len());
            lens.push(tokens.len() as f64);
            for t in tokens {
                *tf.entry(t).or_default() += 1;
            }
            tfs.push(tf);
        }
        // A repeated query term is counted again, as in Go.
        let mut df: HashMap<&str, usize> = HashMap::new();
        for term in &terms {
            for tf in &tfs {
                if tf.get(term).copied().unwrap_or(0) > 0 {
                    *df.entry(term.as_str()).or_default() += 1;
                }
            }
        }
        let avg = *self
            .avg_doc_length
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let mut scores: Vec<SearchResult> = Vec::new();
        for (i, d) in all.into_iter().enumerate() {
            let s = self.calculate_bm25_score(&terms, &tfs[i], lens[i], &df, tfs.len(), avg);
            if s >= threshold {
                scores.push(SearchResult {
                    document: d,
                    similarity: s,
                });
            }
        }
        scores.sort_by(|a, b| desc(a.similarity, b.similarity));
        scores.truncate(num_results);
        Ok((scores, Usage::default()))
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
            match self.needs_indexing(&src, &f) {
                Err(e) => {
                    tracing::error!(path = %f, error = %e, "Failed to check if file needs indexing")
                }
                Ok(true) => {
                    tracing::info!(path = %f, "File changed, re-indexing");
                    if let Err(e) = self.index_file(ctx, &src, &f).await {
                        tracing::error!(path = %f, error = %e, "Failed to re-index file");
                    }
                }
                Ok(false) => {}
            }
        }
        if let Err(e) = self.cleanup_orphaned_documents(ctx, &seen).await {
            tracing::error!(error = %e, "Failed to cleanup orphaned documents");
        }
        if let Err(e) = self.calculate_avg_doc_length(ctx).await {
            tracing::error!(error = %e, "Failed to recalculate average document length");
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
        let hooks = Bm25WatchHooks {
            s: self,
            watcher,
            doc_paths,
        };
        // Go `watchLoop`, shared with the vector store.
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
impl DocumentIndexer for Bm25Strategy {
    async fn initialize_documents(
        &self,
        ctx: &Context,
        docs: &BTreeMap<String, Vec<u8>>,
        chunking: &ChunkingConfig,
    ) -> Result<()> {
        tracing::info!(name = %self.name, documents = docs.len(), chunk_size = chunking.size,
            "Starting BM25 strategy initialization from supplied documents");
        let keys: Vec<String> = docs.keys().cloned().collect();
        self.initialize_from(ctx, &MemorySource(docs.clone()), &keys)
            .await
    }
}

#[cfg(test)]
mod tests;
