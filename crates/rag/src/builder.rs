//! Port of `pkg/rag/builder.go`.

use std::sync::Arc;

use anyhow::anyhow;
use ruagent_config::latest::{RAGConfig, RAGRerankingConfig};
use ruagent_core::provider::Provider;
use ruagent_core::Context;
use ruagent_model::config::{environment, ModelConfig};
use tokio::sync::mpsc;

use crate::documents::{bind_document_strategies, validate_documents_config, Documents};
use crate::errors::Result;
use crate::manager::{get_absolute_paths, Config, FusionConfig, Manager, RerankingConfig, ResultsConfig, ToolConfig};
use crate::rerank::{self, LlmReranker};
use crate::seams::{Models, Providers, RuntimeConfig};
use crate::strategy::{self, build_strategy, resolve_model_config, BuildContext};
use crate::types::Event;
use crate::wrapf;

/// Go `ManagersBuildConfig`.
#[derive(Clone)]
pub struct ManagersBuildConfig {
    pub parent_dir: String,
    pub models_gateway: String,
    pub env: Arc<dyn environment::Provider>,
    pub models: Models,
    pub providers: Providers,
    pub runtime_config: Arc<RuntimeConfig>,
    /// When set, replaces the filesystem: nothing is read from disk or watched.
    pub documents: Option<Documents>,
}

impl ManagersBuildConfig {
    /// Go `ManagersBuildConfig.NewProvider`.
    pub async fn new_provider(&self, ctx: &Context, cfg: &ModelConfig) -> Result<Arc<dyn Provider>> {
        self.runtime_config
            .provider_registry_or_default()
            .new_provider(ctx, cfg, self.env.clone(), &self.models_gateway, &self.providers)
            .await
    }
}

/// Go `NewManager`: one manager from a `RAGConfig`.
pub async fn new_manager(ctx: &Context, rag_name: &str, rag_cfg: Option<&RAGConfig>, build_cfg: ManagersBuildConfig) -> Result<Manager> {
    let rag_cfg = rag_cfg.ok_or_else(|| anyhow!("nil RAG config for {rag_name:?}"))?;
    if rag_cfg.strategies.is_empty() {
        return Err(anyhow!("no strategies configured for RAG {rag_name:?}"));
    }
    if build_cfg.documents.is_some() {
        validate_documents_config(rag_cfg).map_err(|e| wrapf!(e, "RAG {rag_name:?}"))?;
    }
    let build_ctx = BuildContext {
        rag_name: rag_name.into(),
        parent_dir: build_cfg.parent_dir.clone(),
        shared_docs: get_absolute_paths(&build_cfg.parent_dir, &rag_cfg.docs),
        models: build_cfg.models.clone(),
        providers: build_cfg.providers.clone(),
        env: build_cfg.env.clone(),
        models_gateway: build_cfg.models_gateway.clone(),
        // VCS ignore files apply to filesystem trees only.
        respect_vcs: rag_cfg.get_respect_vcs() && build_cfg.documents.is_none(),
        runtime_config: build_cfg.runtime_config.clone(),
    };
    let (mut configs, events) = build_strategy_configs(ctx, rag_cfg, &build_ctx, rag_name)
        .await
        .map_err(|e| wrapf!(e, "failed to build strategy configs for RAG {rag_name:?}"))?;
    if let Some(docs) = &build_cfg.documents {
        bind_document_strategies(&mut configs, &build_cfg.parent_dir, docs).map_err(|e| wrapf!(e, "RAG {rag_name:?}"))?;
    }
    let mgr_cfg = build_manager_config(ctx, rag_cfg, &build_cfg, configs)
        .await
        .map_err(|e| wrapf!(e, "failed to build manager config for RAG {rag_name:?}"))?;
    let m = Manager::new(rag_name, mgr_cfg, Some(events)).map_err(|e| wrapf!(e, "failed to create RAG manager {rag_name:?}"))?;
    tracing::debug!(name = rag_name, "Created RAG manager");
    Ok(m)
}

async fn build_manager_config(ctx: &Context, cfg: &RAGConfig, build_cfg: &ManagersBuildConfig, configs: Vec<strategy::Config>) -> Result<Config> {
    let mut results = ResultsConfig {
        limit: cfg.results.limit.max(0) as usize,
        deduplicate: cfg.results.deduplicate,
        include_score: cfg.results.include_score,
        return_full_content: cfg.results.return_full_content,
        reranking_config: None,
    };
    if let Some(r) = &cfg.results.reranking {
        results.reranking_config = Some(
            build_reranking_config(ctx, r, build_cfg, cfg.results.limit)
                .await
                .map_err(|e| wrapf!(e, "failed to build reranking config"))?,
        );
    }
    let fusion_config = build_manager_fusion_config(cfg, &configs);
    Ok(Config {
        tool: ToolConfig {
            name: cfg.tool.name.clone(),
            description: cfg.tool.description.clone(),
            instruction: cfg.tool.instruction.clone(),
        },
        docs: get_absolute_paths(&build_cfg.parent_dir, &cfg.docs),
        documents: build_cfg.documents.clone(),
        results,
        fusion_config,
        strategy_configs: configs,
    })
}

async fn build_reranking_config(ctx: &Context, r: &RAGRerankingConfig, build_cfg: &ManagersBuildConfig, global_limit: i64) -> Result<RerankingConfig> {
    if r.model.is_empty() {
        return Err(anyhow!("reranking model is required"));
    }
    let model_cfg = resolve_model_config(&r.model, &build_cfg.models).map_err(|e| wrapf!(e, "failed to resolve reranking model {:?}", r.model))?;
    let provider = build_cfg
        .new_provider(ctx, &model_cfg)
        .await
        .map_err(|e| wrapf!(e, "failed to create reranking provider"))?;
    // Default top_k to the global limit to avoid reranking unbounded sets.
    let top_k = if r.top_k <= 0 && global_limit > 0 { global_limit } else { r.top_k };
    let reranker = LlmReranker::new(rerank::Config {
        model: Some(provider),
        top_k,
        threshold: r.threshold,
        criteria: r.criteria.clone(),
    })
    .map_err(|e| wrapf!(e, "failed to create reranker"))?;
    Ok(RerankingConfig {
        reranker: Arc::new(reranker),
        top_k,
        threshold: r.threshold,
    })
}

async fn build_strategy_configs(
    ctx: &Context,
    cfg: &RAGConfig,
    build_ctx: &BuildContext,
    rag_name: &str,
) -> Result<(Vec<strategy::Config>, mpsc::Receiver<Event>)> {
    // Generous buffer so heavy indexing rarely drops events.
    let (tx, rx) = mpsc::channel(500);
    let mut out = Vec::new();
    for sc in &cfg.strategies {
        let built = build_strategy(ctx, sc, build_ctx, Some(tx.clone()))
            .await
            .map_err(|e| wrapf!(e, "failed to build strategy {:?} for RAG {rag_name:?}", sc.r#type))?;
        out.push(built);
    }
    Ok((out, rx))
}

/// `None` for a single strategy; defaults to RRF with k = 60.
fn build_manager_fusion_config(cfg: &RAGConfig, configs: &[strategy::Config]) -> Option<FusionConfig> {
    if configs.len() <= 1 {
        return None;
    }
    let mut f = FusionConfig {
        strategy: "rrf".into(),
        k: 60,
        weights: Default::default(),
    };
    if let Some(c) = &cfg.results.fusion {
        if !c.strategy.is_empty() {
            f.strategy = c.strategy.clone();
        }
        if c.k > 0 {
            f.k = c.k;
        }
        f.weights = c.weights.clone();
    }
    Some(f)
}
