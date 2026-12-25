//! Port of `pkg/config/rags.go`.

use ruagent_config::latest::{self, Toolset};

use super::toolsets::apply_toolset_defaults;
use crate::error::{Error, Result};

/// Go `resolveRAGDefinitions`: an agent `rag` toolset whose ref names a
/// top-level `rag` entry inherits its properties; toolset fields win.
pub(crate) fn resolve_rag_definitions(cfg: &mut latest::Config) -> Result<()> {
    for agent in cfg.agents.iter_mut() {
        for ts in agent.toolsets.iter_mut() {
            if ts.r#type != "rag" || ts.r#ref.is_empty() {
                continue;
            }
            let r = ts.r#ref.clone();
            let def = cfg.rag.get(&r).ok_or_else(|| {
                Error::msg(format!(
                    "agent '{}' references non-existent RAG definition '{r}'",
                    agent.name
                ))
            })?;
            apply_rag_defaults(ts, &def.0, &r);
        }
    }
    Ok(())
}

/// Go `applyRAGDefaults`. An unnamed result takes the ref key so several RAG
/// tools get distinct names.
pub(crate) fn apply_rag_defaults(ts: &mut Toolset, def: &Toolset, ref_name: &str) {
    ts.r#ref.clear();
    if ts.rag_config.is_none() {
        ts.rag_config = def.rag_config.clone();
    }
    apply_toolset_defaults(ts, def);
    if ts.name.is_empty() {
        ts.name = ref_name.to_string();
    }
}
