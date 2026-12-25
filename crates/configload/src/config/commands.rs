//! Port of `pkg/config/commands.go`.

use ruagent_config::latest;

use crate::error::{Error, Result};

/// Go `resolveCommandDefinitions`: merges `use_commands` groups into each
/// agent's commands; inline commands win on name conflicts.
pub(crate) fn resolve_command_definitions(cfg: &mut latest::Config) -> Result<()> {
    for agent in cfg.agents.iter_mut() {
        for r in &agent.use_commands {
            let group = cfg.commands.get(r).ok_or_else(|| {
                Error::msg(format!(
                    "agent '{}' references non-existent command group '{r}'",
                    agent.name
                ))
            })?;
            for (name, cmd) in &group.0 {
                agent.commands.0.entry(name.clone()).or_insert_with(|| cmd.clone());
            }
        }
    }
    Ok(())
}
