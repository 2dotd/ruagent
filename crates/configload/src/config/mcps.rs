//! Port of `pkg/config/mcps.go`.

use ruagent_config::latest::{self, Toolset};

use super::toolsets::apply_toolset_defaults;
use crate::error::{Error, Result};

/// Go `resolveMCPDefinitions`: an agent `mcp` toolset whose ref names a
/// top-level `mcps` entry (not a `docker:` ref) inherits its properties;
/// fields set on the toolset win.
pub(crate) fn resolve_mcp_definitions(cfg: &mut latest::Config) -> Result<()> {
    for (name, def) in &cfg.mcps {
        validate_mcp_definition(name, &def.0)?;
    }
    for agent in cfg.agents.iter_mut() {
        for ts in agent.toolsets.iter_mut() {
            if ts.r#type != "mcp" || ts.r#ref.is_empty() || ts.r#ref.starts_with("docker:") {
                continue;
            }
            let def = cfg.mcps.get(&ts.r#ref).ok_or_else(|| {
                Error::msg(format!(
                    "agent '{}' references non-existent MCP definition '{}'",
                    agent.name, ts.r#ref
                ))
            })?;
            apply_mcp_defaults(ts, &def.0);
        }
    }
    Ok(())
}

/// Go `validateMCPDefinition`: definition refs must be `docker:` refs. The
/// one-of command/remote/ref check already ran while decoding.
fn validate_mcp_definition(name: &str, def: &Toolset) -> Result<()> {
    if !def.r#ref.is_empty() && !def.r#ref.starts_with("docker:") {
        return Err(Error::msg(format!(
            "MCP definition '{name}': only docker refs are supported (e.g., 'docker:context7')"
        )));
    }
    Ok(())
}

/// Go `applyMCPDefaults`: fills empty fields from `def`; env maps merge with
/// the toolset winning on conflicts.
pub(crate) fn apply_mcp_defaults(ts: &mut Toolset, def: &Toolset) {
    // Replace the definition-name ref with the actual source.
    ts.r#ref = def.r#ref.clone();
    if ts.command.is_empty() {
        ts.command = def.command.clone();
    }
    if ts.remote.url.is_empty() {
        ts.remote = def.remote.clone();
    }
    if ts.args.is_empty() {
        ts.args = def.args.clone();
    }
    if ts.version.is_empty() {
        ts.version = def.version.clone();
    }
    if ts.config.is_null() {
        ts.config = def.config.clone();
    }
    apply_toolset_defaults(ts, def);
    if ts.allow_private_ips.is_none() {
        ts.allow_private_ips = def.allow_private_ips;
    }
    if ts.working_dir.is_empty() {
        // An explicit `working_dir: ""` is indistinguishable from omission.
        ts.working_dir = def.working_dir.clone();
    }
    if !def.env.is_empty() {
        let mut merged = def.env.clone();
        merged.extend(std::mem::take(&mut ts.env));
        ts.env = merged;
    }
}
