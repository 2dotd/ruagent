//! Port of `pkg/rag/manager.go`.
//!
//! Go iterates strategies in map order; here they are kept in a `BTreeMap`
//! (name order). OTel spans (`rag.initialize`, `retrieval`, …) become
//! `tracing` spans until `telemetry/genai` is ported.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::anyhow;
use futures::stream::{FuturesUnordered, StreamExt};
use ruagent_core::Context;
use tokio::sync::mpsc;
use tracing::Instrument;

use crate::database::SearchResult;
use crate::documents::Documents;
use crate::errors::{classify_model_error, ctx_err, is_context_error, Result};
use crate::fusion::{self, Fusion};
use crate::rerank::Reranker;
use crate::strategy::{self, Strategy};
use crate::types::{Event, Usage};
use crate::wrapf;

/// Go `ToolConfig`.
#[derive(Debug, Clone, Default)]
pub struct ToolConfig {
    pub name: String,
    pub description: String,
    pub instruction: String,
}

/// Go `ResultsConfig`.
#[derive(Clone, Default)]
pub struct ResultsConfig {
    /// Maximum results returned (0 = unlimited).
    pub limit: usize,
    pub deduplicate: bool,
    pub include_score: bool,
    pub return_full_content: bool,
    pub reranking_config: Option<RerankingConfig>,
}

/// Go `RerankingConfig`.
#[derive(Clone)]
pub struct RerankingConfig {
    pub reranker: Arc<dyn Reranker>,
    pub top_k: i64,
    pub threshold: f64,
}

/// Go `FusionConfig`.
#[derive(Debug, Clone, Default)]
pub struct FusionConfig {
    pub strategy: String,
    pub k: i64,
    pub weights: BTreeMap<String, f64>,
}

/// Go `rag.Config`.
#[derive(Clone, Default)]
pub struct Config {
    pub tool: ToolConfig,
    pub docs: Vec<String>,
    /// When set, full documents are read from here instead of disk.
    pub documents: Option<Documents>,
    pub results: ResultsConfig,
    pub fusion_config: Option<FusionConfig>,
    pub strategy_configs: Vec<strategy::Config>,
}

/// Go `Manager`: single or hybrid (fused) multi-strategy retrieval.
pub struct Manager {
    name: String,
    config: Config,
    pub(crate) strategies: BTreeMap<String, Arc<dyn Strategy>>,
    strategy_configs: BTreeMap<String, strategy::Config>,
    fusion: Option<Box<dyn Fusion>>,
    reranker: Option<Arc<dyn Reranker>>,
    /// Set after a non-retryable reranking error to stop doomed requests.
    pub(crate) rerank_disabled: AtomicBool,
    events: Mutex<Option<mpsc::Receiver<Event>>>,
}

impl Manager {
    /// Go `rag.New`.
    pub fn new(
        name: &str,
        config: Config,
        strategy_events: Option<mpsc::Receiver<Event>>,
    ) -> Result<Self> {
        if config.strategy_configs.is_empty() {
            return Err(anyhow!("at least one strategy required"));
        }
        let mut strategies = BTreeMap::new();
        let mut configs = BTreeMap::new();
        for sc in &config.strategy_configs {
            strategies.insert(sc.name.clone(), sc.strategy.clone());
            configs.insert(sc.name.clone(), sc.clone());
        }
        let fusion = if config.strategy_configs.len() > 1 {
            let fc = config.fusion_config.clone().unwrap_or(FusionConfig {
                strategy: "rrf".into(),
                ..Default::default()
            });
            Some(
                fusion::new(&fusion::Config {
                    strategy: fc.strategy,
                    k: fc.k,
                    weights: fc.weights,
                })
                .map_err(|e| wrapf!(e, "failed to create fusion strategy"))?,
            )
        } else {
            None
        };
        let reranker = config
            .results
            .reranking_config
            .as_ref()
            .map(|r| r.reranker.clone());
        Ok(Self {
            name: name.into(),
            config,
            strategies,
            strategy_configs: configs,
            fusion,
            reranker,
            rerank_disabled: AtomicBool::new(false),
            events: Mutex::new(strategy_events),
        })
    }

    /// Indexes every strategy in parallel. Returns on cancellation without
    /// waiting for strategies that ignore it (they finish detached).
    pub async fn initialize(&self, ctx: &Context) -> Result<()> {
        let span = tracing::debug_span!("rag.initialize", rag_name = %self.name, num_strategies = self.strategies.len());
        async {
            tracing::debug!(rag_name = %self.name, strategies = ?get_strategy_names(&self.strategies),
            "[RAG Manager] Multi-strategy query (hybrid)");
        let (tx, mut rx) = mpsc::channel(self.strategies.len());
            for (name, s) in &self.strategies {
                let cfg = &self.strategy_configs[name];
                let (s, docs, chunking, ctx, tx, name) = (s.clone(), cfg.docs.clone(), cfg.chunking, ctx.clone(), tx.clone(), name.clone());
                let rag = self.name.clone();
                tokio::spawn(async move {
                    let r = s.initialize(&ctx, &docs, &chunking).await;
                    match &r {
                        Err(e) => tracing::error!(rag_name = %rag, strategy = %name, error = %e, "[RAG Manager] Strategy initialization failed"),
                        Ok(()) => tracing::info!(rag_name = %rag, strategy = %name, "[RAG Manager] Strategy initialized successfully"),
                    }
                    let _ = tx.send(r).await;
                });
            }
            let mut first = None;
            for _ in 0..self.strategies.len() {
                tokio::select! {
                    r = rx.recv() => {
                        if let Some(Err(e)) = r {
                            first.get_or_insert(e);
                        }
                    }
                    _ = ctx.cancelled() => return ctx_err(ctx),
                }
            }
            if let Some(e) = first {
                return Err(wrapf!(e, "one or more strategies failed to initialize"));
            }
            tracing::info!(rag_name = %self.name, "[RAG Manager] Initialization complete");
            Ok(())
        }
        .instrument(span)
        .await
    }

    /// Queries every strategy; several are fused, then reranked, limited,
    /// optionally expanded to full documents and deduplicated.
    pub async fn query(&self, ctx: &Context, query: &str) -> Result<(Vec<SearchResult>, Usage)> {
        let span = tracing::debug_span!("retrieval", rag_name = %self.name);
        self.query_inner(ctx, query).instrument(span).await
    }

    async fn query_inner(&self, ctx: &Context, query: &str) -> Result<(Vec<SearchResult>, Usage)> {
        if self.strategies.len() == 1 {
            let (name, s) = self.strategies.iter().next().expect("one strategy");
            let cfg = &self.strategy_configs[name];
            let (results, usage) = s.query(ctx, query, cfg.limit, cfg.threshold).await.inspect_err(|e| {
                tracing::error!(rag_name = %self.name, strategy = %name, error = %e, "[RAG Manager] Strategy query failed");
            })?;
            return Ok((self.post_process(ctx, query, results).await, usage));
        }

        let (tx, mut rx) = mpsc::channel(self.strategies.len());
        for (name, s) in &self.strategies {
            let cfg = &self.strategy_configs[name];
            let (s, ctx, tx, name, q, limit, threshold) = (
                s.clone(),
                ctx.clone(),
                tx.clone(),
                name.clone(),
                query.to_string(),
                cfg.limit,
                cfg.threshold,
            );
            tokio::spawn(async move {
                let r = s.query(&ctx, &q, limit, threshold).await;
                let _ = tx.send((name, r)).await;
            });
        }
        let mut usage = Usage::default();
        let mut results = BTreeMap::new();
        for _ in 0..self.strategies.len() {
            let (name, r) = tokio::select! {
                r = rx.recv() => r.ok_or_else(|| anyhow!("strategy query channel closed"))?,
                _ = ctx.cancelled() => return Err(ctx_err(ctx).unwrap_err()),
            };
            match r {
                Err(e) => {
                    tracing::error!(rag_name = %self.name, strategy = %name, error = %e, "[RAG Manager] Strategy query failed");
                    return Err(wrapf!(e, "strategy {name} failed"));
                }
                Ok((res, u)) => {
                    usage.add(&u);
                    results.insert(name, res);
                }
            }
        }
        let fusion = self.fusion.as_ref().ok_or_else(|| {
            anyhow!("fusion strategy is nil but multiple strategies are configured (this is a bug)")
        })?;
        let fused = fusion
            .fuse(&results)
            .map_err(|e| wrapf!(e, "failed to fuse results"))?;
        Ok((self.post_process(ctx, query, fused).await, usage))
    }

    async fn post_process(
        &self,
        ctx: &Context,
        query: &str,
        results: Vec<SearchResult>,
    ) -> Vec<SearchResult> {
        let mut results = self.rerank(ctx, query, results).await;
        let limit = self.config.results.limit;
        if limit > 0 && results.len() > limit {
            results.truncate(limit);
        }
        if self.config.results.return_full_content {
            results = self.reconstruct_full_documents(results);
        }
        if self.config.results.deduplicate {
            results = deduplicate_results(results);
        }
        results
    }

    /// Falls back to the original results on failure; a non-retryable model
    /// error disables reranking for the manager's lifetime (docker-agent#3082).
    async fn rerank(
        &self,
        ctx: &Context,
        query: &str,
        results: Vec<SearchResult>,
    ) -> Vec<SearchResult> {
        let Some(r) = &self.reranker else {
            return results;
        };
        if self.rerank_disabled.load(Ordering::SeqCst) || results.is_empty() {
            return results;
        }
        match r.rerank(ctx, query, results.clone()).await {
            Ok(out) => out,
            Err(e) if is_context_error(&e) => results,
            Err(e) => {
                if !classify_model_error(&e).0 {
                    self.rerank_disabled.store(true, Ordering::SeqCst);
                    tracing::error!(rag_name = %self.name, error = %e,
                        "[RAG Manager] Disabling reranking after non-retryable error; check the reranking model configuration");
                } else {
                    tracing::warn!(rag_name = %self.name, error = %e, "[RAG Manager] Reranking failed, using original results");
                }
                results
            }
        }
    }

    /// Go `CheckAndReindexChangedFiles`.
    pub async fn check_and_reindex_changed_files(&self, ctx: &Context) -> Result<()> {
        for (name, s) in &self.strategies {
            let cfg = &self.strategy_configs[name];
            s.check_and_reindex_changed_files(ctx, &cfg.docs, &cfg.chunking)
                .await
                .map_err(|e| wrapf!(e, "strategy {name} failed"))?;
        }
        Ok(())
    }

    /// Watches every strategy until cancellation; a failure cancels the
    /// others and all are joined before returning. Join before [`Manager::close`].
    pub async fn watch_files(&self, ctx: &Context) -> Result<()> {
        let gctx = ctx.child();
        let mut futs: FuturesUnordered<_> = self
            .strategies
            .iter()
            .map(|(name, s)| {
                let cfg = &self.strategy_configs[name];
                let gctx = &gctx;
                async move {
                    s.watch_files(gctx, &cfg.docs, &cfg.chunking)
                        .await
                        .map_err(|e| wrapf!(e, "strategy {name} failed"))
                }
            })
            .collect();
        let mut first = None;
        while let Some(r) = futs.next().await {
            if let Err(e) = r {
                gctx.cancel.cancel();
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Takes the shared strategy event receiver (Go `Events()`); it can be
    /// handed back with [`Manager::restore_events`].
    pub fn take_events(&self) -> Option<mpsc::Receiver<Event>> {
        self.events.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub fn restore_events(&self, rx: mpsc::Receiver<Event>) {
        *self.events.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
    }

    /// Closes every strategy; `watch_files` must have returned.
    pub fn close(&self) -> Result<()> {
        let mut first = None;
        for (name, s) in &self.strategies {
            if let Err(e) = s.close() {
                tracing::error!(rag_name = %self.name, strategy = %name, error = %e, "[RAG Manager] Failed to close strategy");
                first.get_or_insert(wrapf!(e, "failed to close strategy {name}"));
            }
        }
        first.map_or(Ok(()), Err)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> &str {
        &self.config.tool.description
    }

    pub fn tool_name(&self) -> &str {
        &self.config.tool.name
    }

    pub fn tool_instruction(&self) -> &str {
        &self.config.tool.instruction
    }

    fn reconstruct_full_documents(&self, mut results: Vec<SearchResult>) -> Vec<SearchResult> {
        let mut cache: HashMap<String, String> = HashMap::new();
        for r in &mut results {
            let path = r.document.source_path.clone();
            let full = match cache.get(&path) {
                Some(c) => c.clone(),
                None => match self.read_file(&path) {
                    Ok(c) => {
                        cache.insert(path.clone(), c.clone());
                        c
                    }
                    Err(e) => {
                        tracing::warn!(rag_name = %self.name, source_path = %path, error = %e, "[RAG Manager] Failed to read full document, keeping chunk");
                        continue;
                    }
                },
            };
            r.document.content = full;
            r.document.chunk_index = 0;
        }
        results
    }

    fn read_file(&self, path: &str) -> Result<String> {
        if let Some(docs) = &self.config.documents {
            let c = docs
                .get(path)
                .ok_or_else(|| anyhow!("document {path:?} was not supplied"))?;
            return Ok(String::from_utf8_lossy(c).into_owned());
        }
        let data = std::fs::read(path).map_err(|e| wrapf!(e, "failed to read file {path}"))?;
        Ok(String::from_utf8_lossy(&data).into_owned())
    }
}

/// Keeps the first (highest-ranked) result per identical content.
/// Go `getStrategyNames` (logging only).
fn get_strategy_names<V>(strategies: &BTreeMap<String, V>) -> Vec<&str> {
    strategies.keys().map(String::as_str).collect()
}

fn deduplicate_results(results: Vec<SearchResult>) -> Vec<SearchResult> {
    let mut seen = HashSet::new();
    results
        .into_iter()
        .filter(|r| seen.insert(r.document.content.clone()))
        .collect()
}

/// Go `GetAbsolutePaths`: relative paths join `base`, or the working
/// directory when `base` is empty.
pub fn get_absolute_paths(base: &str, doc_paths: &[String]) -> Vec<String> {
    doc_paths
        .iter()
        .map(|p| strategy::make_absolute(p, base))
        .collect()
}

#[cfg(test)]
mod tests;
