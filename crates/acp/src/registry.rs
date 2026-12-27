//! Port of docker-agent `pkg/acp/registry.go` (lines 1-60): the ACP
//! toolset registry — the loader's default toolset registry wrapped with
//! ACP-specific branches (client-terminal shell/environment toolsets and the
//! ACP-contained filesystem toolset).
//!
//! Staged: `newTerminalToolset`, `terminalEnvironment` and the
//! `FilesystemToolset` wrapper (filesystem.go's `filesystem.NewFromConfig`
//! with agent/session containment) are unported layers (docs/port/acp.md),
//! so their branches answer with a typed "not ported" error instead of
//! constructing toolsets. `Has` and the fallback delegation are 1:1. Go has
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
            // Go: filesystem.NewFromConfig + the FilesystemToolset wrap
            // (agent/session containment) — unported. Delegating to the
            // inner registry instead would serve an UNcontained filesystem
            // toolset, a security deviation, so the branch errors.
            return Err(not_ported("filesystem", "ACP-contained filesystem toolset"));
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
