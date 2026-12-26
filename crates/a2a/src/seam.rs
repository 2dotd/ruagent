//! Seams for upstream APIs that are not ported yet (or not yet exposed).
//! Each trait mirrors the Go signature exactly; when the upstream crate
//! lands, the seam is dropped and callers wire the real implementation.
//!
//! Tracked in docs/port/a2a.md:
//! - [`TeamSource`] — Go `serveteam.Load` → `teamloader.Load` (qw-a1 owns
//!   the teamloader port; `crates/teamloader` currently has only
//!   servesafety/toolsets).
//! - [`SessionStoreExt`] — Go `session.Store.GetSessionByOrigin` (qw-d1
//!   owns the runtime Store trait; will add the method there).
//! - [`httpsec`] — Go `pkg/httpsec` (ParseOrigins/OriginMatcher/BearerAuth):
//!   landed in `ruagent-support` (qw-c3); the provisional seam collapsed to
//!   a re-export of the support crate below.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::Result as CoreResult;
use ruagent_runtime::session::{SafetyPolicy, Session};
use ruagent_runtime::team::Team;
use ruagent_teamloader::servesafety::{self, Resolved};

/// Go `serveteam.Loaded`.
pub struct LoadedTeam {
    pub team: Arc<Team>,
    /// Name of the selected agent (after `AgentOrDefault`).
    pub agent_name: String,
    pub safety: Resolved,
}

impl LoadedTeam {
    /// Go `Loaded.Stop`: stops the team's toolsets. `Team::stop_toolsets`
    /// is not ported yet, so this is a no-op placeholder.
    pub fn stop(&self) {
        // TODO(qw-a1): wire team toolset shutdown when Team grows it.
    }
}

/// Go `serveteam.Load(ctx, filename, agentName, cfg, cliSafety, onSafety)`.
#[async_trait]
pub trait TeamSource: Send + Sync {
    /// Load the agent team from `filename`, selecting `agent_name` (empty =
    /// team default). `cli_safety` is the CLI flag policy; `on_safety` is
    /// invoked once with the resolved serve safety policy.
    async fn load(
        &self,
        filename: &str,
        agent_name: &str,
        run_config: &RuntimeConfig,
        cli_safety: SafetyPolicy,
        on_safety: Option<Arc<dyn Fn(Resolved) + Send + Sync>>,
    ) -> CoreResult<LoadedTeam>;

    /// Go `Loaded.Stop`.
    fn stop(&self);
}

/// Go `session.Store.GetSessionByOrigin(ctx, id, origin)`.
#[async_trait]
pub trait SessionStoreExt: Send + Sync {
    async fn get_session_by_origin(&self, id: &str, origin: &str) -> CoreResult<Session>;
}

/// Go `errors.Is(err, session.ErrNotFound)`. The runtime store surfaces
/// not-found as `CoreError::Other` with the `err_not_found` message, so the
/// chain is matched by text (same convention as the rest of the workspace).
pub fn is_session_not_found(err: &anyhow::Error) -> bool {
    err.to_string().contains("session not found")
}

/// Go `pkg/httpsec` (ParseOrigins/OriginMatcher/BearerAuth/validateOrigin):
/// landed in `ruagent-support` (qw-c3). The provisional seam (`HttpSec`
/// trait + `FallbackHttpSec` + local `OriginMatcher`) is gone; the server
/// wires the support crate directly. Re-exported here so seams and server
/// wiring share one import path (same pattern as [`resolve_safety`]).
pub use ruagent_support::httpsec;

/// Resolve a serve safety policy (Go `servesafety.Resolve` re-export so
/// seams and server wiring share one import path).
pub fn resolve_safety(
    cli: &str,
    agent_yaml: &str,
    runtime_yaml: &str,
) -> Result<Resolved, String> {
    servesafety::resolve(cli, agent_yaml, runtime_yaml)
}
