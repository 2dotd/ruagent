//! Port of docker-agent `pkg/internal/serveteam/load.go`: load the team and
//! resolve the serve safety policy once at startup.
//!
//! Go calls `teamloader.Load` directly; the Rust `ruagent-teamloader` crate has
//! not ported `teamloader.Load` yet (only `servesafety` + `toolsets`), so this
//! module talks to the [`TeamLoader`] seam below. The production caller (the
//! CLI `serve` command) supplies the real loader once it is ported; tests use
//! the config-backed stand-in in `test_loader.rs`.
//!
//! The seam also carries two pieces of state the Rust `runtime::Agent` /
//! `runtime::Team` do not model yet: each agent's safety mode (Go
//! `agent.Safety()`) and the config-wide runtime safety default (Go
//! `team.RuntimeSafety()`). Both are plain strings (Go `latest.SafetyMode`).

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_configload::config::source::DynSource;
use ruagent_core::Context;
use ruagent_runtime::team::Team;
use ruagent_teamloader::servesafety::{self, Resolved};

/// Go `teamloader.Load(ctx, src, cfg, loaderdefaults.Opts()...)`: build the
/// fully-loaded team (agents, toolsets, models, providers) from a resolved
/// config source. NOT YET PORTED — see module docs.
#[async_trait]
pub trait TeamLoader: Send + Sync {
    async fn load(
        &self,
        ctx: &Context,
        source: DynSource,
        cfg: &RuntimeConfig,
    ) -> std::result::Result<LoadedTeam, String>;
}

/// Go `team.StopToolSets(ctx)`: stops started toolsets. Runs once.
type StopFn = Box<dyn FnOnce(&Context) + Send>;

/// A loaded team plus the serve-side state [`load`] needs.
pub struct LoadedTeam {
    pub team: Arc<Team>,
    /// Go `team.RuntimeSafety()`: the config-wide `runtime.safety` default
    /// ("" when unset). Feeds [`servesafety::resolve`].
    pub runtime_safety: String,
    /// Agent name → safety mode (Go `agent.Safety()`); "" when unset. The Rust
    /// `Agent` has no safety field yet, so the seam carries it beside the team.
    pub agent_safety: BTreeMap<String, String>,
    stop: Option<StopFn>,
}

impl std::fmt::Debug for LoadedTeam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedTeam")
            .field("agents", &self.team.agent_names())
            .field("runtime_safety", &self.runtime_safety)
            .field("agent_safety", &self.agent_safety)
            .finish_non_exhaustive()
    }
}

impl LoadedTeam {
    /// Build a loaded team with no stop hook (seam callers and the test
    /// loader, which have no toolsets to stop).
    pub fn new(
        team: Arc<Team>,
        runtime_safety: String,
        agent_safety: BTreeMap<String, String>,
    ) -> Self {
        Self {
            team,
            runtime_safety,
            agent_safety,
            stop: None,
        }
    }

    /// Go `Loaded.Stop(ctx)`.
    pub fn stop(&mut self, ctx: &Context) {
        if let Some(stop) = self.stop.take() {
            stop(ctx);
        }
    }
}

/// Go `serveteam.Loaded`.
pub struct Loaded {
    pub team: Arc<Team>,
    pub agent_name: String,
    pub safety: Resolved,
    stop: Option<StopFn>,
}

impl Loaded {
    /// Go `Loaded.Stop(ctx)`: stop the toolsets (errors are logged, Go
    /// `slog.ErrorContext`).
    pub fn stop(&mut self, ctx: &Context) {
        if let Some(stop) = self.stop.take() {
            stop(ctx);
        }
    }
}

/// Go `serveteam.Load`: resolve the selected agent's safety policy once at
/// startup. The caller owns the toolsets until all requests have drained.
///
/// `cli_safety` is the `--safety` flag value ("" = unset, matching Go's zero
/// `session.SafetyPolicy`); `on_safety_policy` is the Go `options.OnSafetyPolicy`
/// callback. `loader` is the [`TeamLoader`] seam for Go `teamloader.Load`.
pub async fn load(
    ctx: &Context,
    filename: &str,
    agent_name: &str,
    cfg: &RuntimeConfig,
    cli_safety: &str,
    on_safety_policy: Option<&(dyn Fn(Resolved) + Send + Sync)>,
    loader: &dyn TeamLoader,
) -> std::result::Result<Loaded, String> {
    let source = ruagent_configload::config::sources::resolve(filename, None, &Default::default())
        .map_err(|e| e.to_string())?;
    let mut loaded_team = loader.load(ctx, source, cfg).await?;
    // Go `defer func() { if !ready { loaded.Stop(ctx) } }()`: on any failure
    // after the team loaded, the toolsets are stopped before returning.
    match load_inner(&loaded_team, agent_name, cli_safety, on_safety_policy) {
        Ok(mut loaded) => {
            loaded.stop = loaded_team.stop.take();
            Ok(loaded)
        }
        Err(e) => {
            loaded_team.stop(ctx);
            Err(e)
        }
    }
}

fn load_inner(
    loaded_team: &LoadedTeam,
    agent_name: &str,
    cli_safety: &str,
    on_safety_policy: Option<&(dyn Fn(Resolved) + Send + Sync)>,
) -> std::result::Result<Loaded, String> {
    let selected = loaded_team
        .team
        .agent_or_default(agent_name)
        .map_err(|e| format!("failed to get agent: {e}"))?;
    let loaded_agent_name = selected.name().to_string();
    let agent_yaml = loaded_team
        .agent_safety
        .get(&loaded_agent_name)
        .cloned()
        .unwrap_or_default();
    let safety = servesafety::resolve(cli_safety, &agent_yaml, &loaded_team.runtime_safety)
        .map_err(|e| format!("resolve serve safety policy: {e}"))?;
    if let Some(cb) = on_safety_policy {
        cb(safety);
    }
    Ok(Loaded {
        team: loaded_team.team.clone(),
        agent_name: loaded_agent_name,
        safety,
        stop: None,
    })
}