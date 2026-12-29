//! Port of docker-agent `pkg/acp/registry.go` (lines 1-60): the ACP
//! toolset registry — the loader's default toolset registry wrapped with
//! ACP-specific branches (client-terminal shell/environment toolsets and the
//! ACP-contained filesystem toolset).
//!
//! The filesystem branch builds the ACP [`FilesystemToolset`]
//! (filesystem_toolset.rs). Staged: `newTerminalToolset` and
//! `terminalEnvironment` (docs/port/acp.md) answer with a typed "not
//! ported" error instead of constructing toolsets.
//!
//! [`FilesystemToolset`]: crate::filesystem_toolset::FilesystemToolset `Has` and the fallback delegation are 1:1. Go has
//! no registry tests; the tests here are additive edge coverage (crate
//! convention).
//!
//! Deviation: Go's `acpToolsetRegistry` holds `agent *Agent` (registry.go:24)
//! and reads `a.clientTerminal` under `a.mu`. Rust holds a `Weak<Agent>`:
//! the agent's `load_team` closure captures this registry (`run.rs`), so a
//! strong `Arc<Agent>` here would be an Arc cycle. `CreateTool` upgrades the
//! weak handle; a dropped agent errors instead of serving toolsets.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use ruagent_config::latest::Toolset;
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Error, Result};
use ruagent_teamloader::registry::{new_default_toolset_registry, ToolsetRegistry};

use crate::agent::Agent;

/// Go `createToolsetRegistry` (registry.go:16): the default loader toolset
/// registry wrapped with the ACP branches. Takes the agent by reference and
/// stores a weak handle (see module docs).
pub fn create_toolset_registry(agent: &Arc<Agent>) -> Arc<dyn ToolsetRegistry> {
    Arc::new(AcpToolsetRegistry {
        agent: Arc::downgrade(agent),
        registry: new_default_toolset_registry(),
    })
}

/// Go `acpToolsetRegistry` (registry.go:23).
pub struct AcpToolsetRegistry {
    agent: Weak<Agent>,
    registry: Arc<dyn ToolsetRegistry>,
}

/// Go `(*acpToolsetRegistry).CreateTool` (registry.go:30). The branch order
/// matches Go: client-terminal shell, client-terminal environment,
/// filesystem, then the wrapped default registry.
#[async_trait]
impl ToolsetRegistry for AcpToolsetRegistry {
    async fn create_tool(
        &self,
        ctx: &Context,
        toolset: &Toolset,
        parent_dir: &str,
        run_config: &RuntimeConfig,
        agent_name: &str,
    ) -> Result<Arc<dyn ToolSet>> {
        // Go: r.agent.mu.Lock(); clientTerminal := r.agent.clientTerminal;
        // r.agent.mu.Unlock(). The weak upgrade replaces the nil-pointer
        // case Go cannot express (its registry only exists while the agent
        // does).
        let agent = self.agent.upgrade().ok_or_else(|| Error::Tool {
            name: "acp-toolset-registry".into(),
            message: "ACP agent dropped before toolset creation".into(),
        })?;
        let client_terminal = agent.client_terminal();
        if client_terminal && toolset.r#type == "shell" {
            // Go: newTerminalToolset(ctx, toolset, runConfig) — the terminal
            // manager layer is unported.
            return Err(not_ported("shell", "client-terminal shell toolset"));
        }
        if client_terminal && toolset.r#type == "environment" {
            // Go: &terminalEnvironment{} — unported.
            return Err(not_ported("environment", "client-terminal environment"));
        }
        if toolset.r#type == "filesystem" {
            // Go registry.go:39-54: the builtin toolset wrapped so text
            // operations go through the client, contained to the session.
            let working_dir = if run_config.working_dir.is_empty() {
                std::env::current_dir()
                    .map_err(|e| Error::Other(e.into()))?
                    .to_string_lossy()
                    .into_owned()
            } else {
                run_config.working_dir.clone()
            };
            let base = ruagent_tools::builtin::filesystem::FilesystemToolSet::new_from_config(
                toolset,
                &run_config.working_dir,
            )
            .map_err(|message| Error::Tool {
                name: "filesystem".into(),
                message,
            })?;
            return Ok(crate::filesystem_toolset::FilesystemToolset::new(
                base,
                Arc::downgrade(&agent),
                working_dir,
            ));
        }
        self.registry
            .create_tool(ctx, toolset, parent_dir, run_config, agent_name)
            .await
    }

    /// Go `Has` (registry.go:57): ACP always claims "filesystem"; every
    /// other type defers to the wrapped registry.
    fn has(&self, toolset_type: &str) -> bool {
        toolset_type == "filesystem" || self.registry.has(toolset_type)
    }
}

/// The staged error for the unported toolset branches: Go's counterpart
/// constructors (terminal manager, `filesystem.NewFromConfig`) live in
/// layers this crate has not reached yet.
fn not_ported(toolset_type: &str, what: &str) -> Error {
    Error::Tool {
        name: toolset_type.into(),
        message: format!("{what} is not ported yet (see docs/port/acp.md)"),
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod registry_tests;
