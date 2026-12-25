//! Port of `pkg/config/toolsets.go` and `toolset_defaults.go`.

use ruagent_config::latest::{self, Toolset};

use crate::error::{Error, Result};

/// Go `resolveToolsetDefinitions`: appends `use_toolsets` definitions after
/// the agent's inline toolsets. Runs before the MCP/RAG resolution so refs
/// pulled in from a definition are resolved too.
pub(crate) fn resolve_toolset_definitions(cfg: &mut latest::Config) -> Result<()> {
    for agent in cfg.agents.iter_mut() {
        for r in &agent.use_toolsets {
            let ts = cfg.toolsets.get(r).ok_or_else(|| {
                Error::msg(format!(
                    "agent '{}' references non-existent toolset '{r}'",
                    agent.name
                ))
            })?;
            agent.toolsets.push(ts.clone());
        }
    }
    Ok(())
}

/// Go `applyToolsetDefaults`: fields shared by MCP and RAG references.
pub(crate) fn apply_toolset_defaults(ts: &mut Toolset, def: &Toolset) {
    if ts.name.is_empty() {
        ts.name = def.name.clone();
    }
    if ts.instruction.is_empty() {
        ts.instruction = def.instruction.clone();
    }
    if ts.tools.is_empty() {
        ts.tools = def.tools.clone();
    }
    if ts.defer.is_empty() {
        ts.defer = def.defer.clone();
    }
}
