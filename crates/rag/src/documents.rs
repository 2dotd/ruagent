//! Port of `pkg/rag/documents.go`: documents supplied in memory by the host.

use std::collections::BTreeMap;
use std::path::MAIN_SEPARATOR;
use std::sync::Arc;

use anyhow::anyhow;
use async_trait::async_trait;
use ruagent_config::latest::RAGConfig;
use ruagent_core::Context;
use ruagent_support::fsx;

use crate::database::SearchResult;
use crate::errors::Result;
use crate::manager::get_absolute_paths;
use crate::strategy::{self, ChunkingConfig, Strategy};
use crate::types::Usage;

/// Documents keyed by logical path. A manager built with them indexes the
/// ones its docs select instead of reading the filesystem, and never watches.
/// Values are owned, so the map is already a snapshot (Go `clone`).
pub type Documents = BTreeMap<String, Vec<u8>>;

/// Go `validateDocumentsConfig`: explicit `respect_vcs: true` needs a tree.
pub(crate) fn validate_documents_config(cfg: &RAGConfig) -> Result<()> {
    if cfg.respect_vcs == Some(true) {
        return Err(anyhow!("respect_vcs: true does not apply to supplied documents"));
    }
    for sc in &cfg.strategies {
        if sc.params.get("respect_vcs").and_then(|v| v.as_bool()) == Some(true) {
            return Err(anyhow!("strategy {}: respect_vcs: true does not apply to supplied documents", sc.r#type));
        }
    }
    Ok(())
}

/// Go `documentStrategy`: change checks and watching are no-ops.
pub(crate) struct DocumentStrategy {
    inner: Arc<dyn Strategy>,
    pub(crate) docs: BTreeMap<String, Vec<u8>>,
}

#[async_trait]
impl Strategy for DocumentStrategy {
    async fn initialize(&self, ctx: &Context, _: &[String], chunking: &ChunkingConfig) -> Result<()> {
        let idx = self
            .inner
            .as_document_indexer()
            .ok_or_else(|| anyhow!("strategy cannot index supplied documents"))?;
        idx.initialize_documents(ctx, &self.docs, chunking).await
    }
    async fn query(&self, ctx: &Context, q: &str, n: usize, t: f64) -> Result<(Vec<SearchResult>, Usage)> {
        self.inner.query(ctx, q, n, t).await
    }
    async fn check_and_reindex_changed_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    async fn watch_files(&self, _: &Context, _: &[String], _: &ChunkingConfig) -> Result<()> {
        Ok(())
    }
    fn close(&self) -> Result<()> {
        self.inner.close()
    }
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

/// Go `bindDocumentStrategies`: on failure every built strategy is closed.
pub(crate) fn bind_document_strategies(configs: &mut [strategy::Config], parent_dir: &str, docs: &Documents) -> Result<()> {
    for i in 0..configs.len() {
        match new_document_strategy(&configs[i], parent_dir, docs) {
            Ok(b) => configs[i].strategy = Arc::new(b),
            Err(e) => {
                for sc in configs.iter() {
                    if let Err(ce) = sc.strategy.close() {
                        tracing::warn!(strategy = %sc.name, error = %ce, "Failed to close strategy");
                    }
                }
                return Err(e);
            }
        }
    }
    Ok(())
}

pub(crate) fn new_document_strategy(cfg: &strategy::Config, parent_dir: &str, docs: &Documents) -> Result<DocumentStrategy> {
    if cfg.strategy.as_document_indexer().is_none() {
        return Err(anyhow!("strategy {} cannot index supplied documents", cfg.name));
    }
    let selected = select_documents(parent_dir, &cfg.docs, docs).map_err(|e| crate::wrapf!(e, "docs"))?;
    Ok(DocumentStrategy {
        inner: cfg.strategy.clone(),
        docs: selected,
    })
}

/// Go `SelectDocuments`: a doc path selects the document at that path, every
/// document under that directory, or those matching it as a glob. A path
/// selecting nothing is an error.
pub fn select_documents(parent_dir: &str, doc_paths: &[String], docs: &Documents) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut selected = BTreeMap::new();
    for doc_path in doc_paths {
        let matches = document_matcher(doc_path)?;
        let mut matched = false;
        for (key, content) in docs {
            let abs = get_absolute_paths(parent_dir, std::slice::from_ref(key)).remove(0);
            if matches(&strategy::clean_path(&abs)) {
                selected.insert(key.clone(), content.clone());
                matched = true;
            }
        }
        if !matched {
            let keys: Vec<&str> = docs.keys().map(String::as_str).collect();
            return Err(anyhow!("{doc_path:?} selects none of the supplied documents [{}]", keys.join(" ")));
        }
    }
    Ok(selected)
}

type Matcher = Box<dyn Fn(&str) -> bool>;

fn document_matcher(doc_path: &str) -> Result<Matcher> {
    if fsx::has_glob(doc_path) {
        let g = fsx::compile_glob(doc_path).map_err(|_| anyhow!("invalid glob pattern {doc_path:?}: syntax error in pattern"))?;
        return Ok(Box::new(move |p| g.is_match(p.replace('\\', "/"))));
    }
    let clean = strategy::clean_path(doc_path);
    let mut dir = clean.clone();
    if !dir.ends_with(MAIN_SEPARATOR) {
        dir.push(MAIN_SEPARATOR);
    }
    Ok(Box::new(move |p| p == clean || p.starts_with(&dir)))
}
