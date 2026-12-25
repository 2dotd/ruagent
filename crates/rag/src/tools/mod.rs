//! Port of `pkg/tools/builtin/rag` (`rag.go`, `shared.go`, `creator.go`).
//!
//! Register with the team loader as the `rag` toolset type:
//! [`creator`] builds a [`SharedToolSet`] around a per-reference
//! [`RagToolSet`]; identical definitions share one index and watcher.

mod rag;
mod shared;

pub use rag::{Backend, QueryResult, RagToolSet};
pub use shared::{shared_key_for, SharedKey, SharedRegistry, SharedToolSet};

use std::sync::Arc;

use anyhow::anyhow;
use ruagent_config::latest::Toolset;
use ruagent_core::tools::ToolSet;
use ruagent_core::Context;

use crate::builder::{new_manager, ManagersBuildConfig};
use crate::errors::{into_core, Result};
use crate::seams::RuntimeConfig;
use crate::wrapf;

/// Go `CreateToolSet`. Relative doc/database paths use the runtime working
/// directory, falling back to the config's parent directory.
pub async fn create_tool_set(ctx: &Context, toolset: &Toolset, parent_dir: &str, run_config: &Arc<RuntimeConfig>) -> Result<Arc<SharedToolSet>> {
    let rag_cfg = toolset
        .rag_config
        .as_ref()
        .ok_or_else(|| anyhow!("rag toolset requires either a rag_config block or a ref"))?;
    let rag_name = if toolset.name.is_empty() { "rag" } else { &toolset.name };
    let base_dir = if run_config.working_dir.is_empty() {
        parent_dir
    } else {
        &run_config.working_dir
    };
    let mgr = new_manager(
        ctx,
        rag_name,
        Some(rag_cfg),
        ManagersBuildConfig {
            parent_dir: base_dir.into(),
            models_gateway: run_config.models_gateway.clone(),
            env: run_config.env_provider(),
            models: run_config.models.clone(),
            providers: run_config.providers.clone(),
            runtime_config: run_config.clone(),
            documents: None,
        },
    )
    .await
    .map_err(|e| wrapf!(e, "failed to create RAG manager"))?;
    let tool_name = if mgr.tool_name().is_empty() {
        rag_name.to_string()
    } else {
        mgr.tool_name().to_string()
    };
    let timeout = std::time::Duration::from_nanos(rag_cfg.get_indexing_timeout().0.max(0) as u64);
    let own = RagToolSet::new(Some(Arc::new(mgr)), &tool_name).with_indexing_timeout(timeout);
    let key = shared_key_for(rag_name, rag_cfg, base_dir, run_config).unwrap_or_default();
    Ok(SharedToolSet::new(shared::default_registry(), key, own))
}

/// Go `Creator`: the `teamloader.ToolsetCreator` for type `rag`.
pub async fn creator(
    ctx: &Context,
    toolset: &Toolset,
    parent_dir: &str,
    run_config: &Arc<RuntimeConfig>,
    _agent_name: &str,
) -> ruagent_core::Result<Arc<dyn ToolSet>> {
    create_tool_set(ctx, toolset, parent_dir, run_config)
        .await
        .map(|t| t as Arc<dyn ToolSet>)
        .map_err(into_core)
}

#[cfg(test)]
mod tests;
