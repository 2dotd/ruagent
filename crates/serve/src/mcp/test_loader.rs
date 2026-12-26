//! Test-side [`TeamLoader`]: the config-backed stand-in for Go's
//! `teamloader.Load` (NOT YET PORTED to Rust — see [`crate::mcp::serveteam`]).
//!
//! It parses the YAML through the real `ruagent-configload` pipeline (with
//! the legacy version registrar, like the Go tests' testdata) and builds a
//! minimal [`Team`]: agents carry name/instruction/description/max
//! iterations, but NO toolsets and NO models — the serve-MCP tests only
//! exercise tool listing, annotations, safety resolution and session
//! construction, none of which need a provider. That is also why the Go
//! tests' `OPENAI_API_KEY=DUMMY` has no Rust counterpart here.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::legacy;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_configload::config::source::DynSource;
use ruagent_configload::config::{LoadOptions, load};
use ruagent_core::Context;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::team::Team;

use crate::mcp::serveteam::{LoadedTeam, TeamLoader};

/// Parses the config and builds a minimal team; see module docs.
pub struct ConfigTeamLoader;

#[async_trait]
impl TeamLoader for ConfigTeamLoader {
    async fn load(
        &self,
        ctx: &Context,
        source: DynSource,
        _cfg: &RuntimeConfig,
    ) -> Result<LoadedTeam, String> {
        let config = load(
            ctx,
            source.as_ref(),
            LoadOptions::new().with_versions(Some(legacy::register)),
        )
        .await
        .map_err(|e| e.to_string())?;

        let mut agents = Vec::new();
        let mut agent_safety = BTreeMap::new();
        for ag in &config.agents.0 {
            agents.push(
                Agent::builder(ag.name.clone(), ag.instruction.clone())
                    .with_description(ag.description.clone())
                    .with_max_iterations(ag.max_iterations as i32)
                    .build(),
            );
            // Go `agent.Safety()`: plain string, "" when unset.
            agent_safety.insert(ag.name.clone(), ag.safety.0.clone());
        }

        // Go `team.RuntimeSafety()`: the config-wide runtime default; the
        // minimal loader does not model a runtime section, so "" (unset).
        Ok(LoadedTeam::new(
            Arc::new(Team::new(agents)),
            String::new(),
            agent_safety,
        ))
    }
}
