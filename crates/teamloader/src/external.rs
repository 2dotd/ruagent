//! Port of Go `resolveAgentRefs` (teamloader.go:1259-1311) and
//! `loadExternalAgent` (:1313-1356): external agent references (OCI or URL)
//! in `sub_agents`, `handoffs` and `force_handoff`.
//!
//! Deviations:
//! - Go wires references onto already-built agents (teamloader.go:606-656)
//!   and renames the imported default agent with `agent.WithName` after the
//!   load. Rust agents are immutable, so the rename is applied at build time
//!   instead (see `rename_default_agent` in `load.rs`), and external refs are
//!   resolved in a pre-pass over the file-ordered agents — the same order as
//!   Go's wiring loop — before `link_agents` builds the parents.
//! - Go joins the dispose error into a routed-import rejection
//!   (`errors.Join`); ruagent logs a dispose failure and returns the import
//!   error.
//! - Go's resolver-missing error names `teamloader.WithSourceResolver`; the
//!   ruagent message names the equivalent builder.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{anyhow, bail};
use ruagent_config::latest::Config;
use ruagent_configload::config::{
    is_digest_reference, is_external_reference, is_oci_reference, parse_external_agent_ref,
    DynSource, RuntimeConfig,
};
use ruagent_core::Context;
use ruagent_runtime::agent::Agent;

use crate::loader::{
    context_with_external_depth, external_depth_from_context, inherit_options, LoadOptions,
    MAX_EXTERNAL_DEPTH,
};

/// Per-load external-agent caches: Go `externalAgents` (teamloader.go:611)
/// plus the external half of `agentsByName` (:1305).
#[derive(Default)]
pub(crate) struct ExternalResolver {
    /// Keyed by the original reference string, so the same reference is
    /// loaded once per load (Go `externalAgents`).
    by_ref: HashMap<String, Arc<Agent>>,
    /// Go registers each external agent in `agentsByName` under its parsed
    /// name (:1306). Kept separate from the local names so an external can
    /// never shadow a locally-defined agent — the collision check in
    /// [`ExternalResolver::resolve_refs`] enforces that.
    by_name: HashMap<String, Arc<Agent>>,
    /// Go appends external agents to the team's `agents` slice after the
    /// locally-defined ones (:1304).
    appended: Vec<Arc<Agent>>,
}

impl ExternalResolver {
    /// Port of the Go wiring loop's reference resolution
    /// (teamloader.go:618-641): walk the file-ordered agents and resolve
    /// every non-local ref in `sub_agents`, `handoffs`, `force_handoff`
    /// order. Local refs and cached refs are left to `link_agents` / the
    /// caches; only refs that need a load are processed here.
    pub(crate) async fn preload(
        &mut self,
        ctx: &Context,
        cfg: &Config,
        run_config: &RuntimeConfig,
        load_opts: &LoadOptions,
    ) -> anyhow::Result<()> {
        let local: HashSet<&str> = cfg.agents.names().collect();
        for agent_cfg in cfg.agents.0.iter() {
            let name = &agent_cfg.name;
            if !agent_cfg.sub_agents.is_empty() {
                self.resolve_refs(ctx, run_config, load_opts, &local, &agent_cfg.sub_agents)
                    .await
                    .map_err(|e| anyhow!("agent '{name}': resolving sub-agents: {e}"))?;
            }
            if !agent_cfg.handoffs.is_empty() {
                self.resolve_refs(ctx, run_config, load_opts, &local, &agent_cfg.handoffs)
                    .await
                    .map_err(|e| anyhow!("agent '{name}': resolving handoffs: {e}"))?;
            }
            if !agent_cfg.force_handoff.is_empty() {
                self.resolve_refs(
                    ctx,
                    run_config,
                    load_opts,
                    &local,
                    std::slice::from_ref(&agent_cfg.force_handoff),
                )
                .await
                .map_err(|e| anyhow!("agent '{name}': resolving force_handoff: {e}"))?;
            }
        }
        Ok(())
    }

    /// Port of `resolveAgentRefs` (teamloader.go:1259) over one ref list.
    /// Resolution order mirrors Go: `agentsByName[ref]` (locals, then
    /// externals registered under their parsed name), then
    /// `externalAgents[ref]`, then the `IsExternalReference` gate.
    async fn resolve_refs(
        &mut self,
        ctx: &Context,
        run_config: &RuntimeConfig,
        load_opts: &LoadOptions,
        local: &HashSet<&str>,
        refs: &[String],
    ) -> anyhow::Result<()> {
        for r in refs {
            // Locals resolve through `link_agents`; never load for them.
            if local.contains(r.as_str()) {
                continue;
            }
            // Already loaded under this ref or under a parsed name.
            if self.by_ref.contains_key(r) || self.by_name.contains_key(r) {
                continue;
            }
            if !is_external_reference(r) {
                // Go silently skips (teamloader.go:1284); configload
                // validation rejects such refs before the load starts.
                continue;
            }

            let (agent_name, external_ref) = parse_external_agent_ref(r);

            // Check for name collisions before loading the external agent
            // (teamloader.go:1291). Local collisions are rejected earlier by
            // configload validation; the check is kept for parity.
            if self.by_name.contains_key(&agent_name) || local.contains(agent_name.as_str()) {
                bail!(
                    "external agent {r:?} resolves to name {agent_name:?} which conflicts with agent {agent_name:?}"
                );
            }

            let a = load_external_agent(ctx, &external_ref, run_config, load_opts, &agent_name)
                .await
                .map_err(|e| anyhow!("loading {external_ref:?}: {e}"))?;

            self.by_ref.insert(r.clone(), a.clone());
            self.by_name.insert(agent_name, a.clone());
            self.appended.push(a);
        }
        Ok(())
    }

    /// The external agent registered under `r`, by full reference or by
    /// parsed name (Go's `agentsByName` then `externalAgents` lookup).
    pub(crate) fn lookup(&self, r: &str) -> Option<Arc<Agent>> {
        self.by_name
            .get(r)
            .or_else(|| self.by_ref.get(r))
            .cloned()
    }

    /// The externally-loaded agents in encounter order (Go's `*agents`
    /// append), to extend the team's agent list after the local ones.
    pub(crate) fn take_appended(&mut self) -> Vec<Arc<Agent>> {
        std::mem::take(&mut self.appended)
    }
}

/// Port of `loadExternalAgent` (teamloader.go:1319): resolve the reference,
/// load its config under inherited options, and return the default agent
/// renamed to `agent_name`.
async fn load_external_agent(
    ctx: &Context,
    external_ref: &str,
    run_config: &RuntimeConfig,
    load_opts: &LoadOptions,
    agent_name: &str,
) -> anyhow::Result<Arc<Agent>> {
    let depth = external_depth_from_context(ctx);
    if depth >= MAX_EXTERNAL_DEPTH {
        bail!(
            "maximum external agent nesting depth ({}) exceeded — check for circular references",
            MAX_EXTERNAL_DEPTH
        );
    }

    // Tag references (including the implicit ":latest") are re-resolved
    // against the registry every time the config is loaded; digest-pinned
    // references are served from the local cache with no network call
    // (teamloader.go:1327-1334).
    if is_oci_reference(external_ref) && !is_digest_reference(external_ref) {
        // Go's slog field is "ref"; `ref` is a Rust keyword, so the
        // structured field is named `external_ref` instead.
        tracing::warn!(
            external_ref,
            "External agent reference uses a tag, not a digest; it is re-resolved against the registry on every run. Pin it to a digest (ref@sha256:...) to avoid the per-run registry lookup."
        );
    }

    let Some(resolver) = load_opts.source_resolver.clone() else {
        bail!("external agent references need a source resolver: pass LoadOptions::with_source_resolver");
    };
    let source: DynSource = resolver(external_ref, run_config.env_provider())?;

    // inheritOptions (teamloader.go:1363): capability options carry over;
    // per-load inputs (working dir, model overrides, prompt files) do not.
    let mut child_opts = inherit_options(load_opts);
    // Go renames the imported default agent after the load
    // (`agent.WithName`, :1300); ruagent applies the rename at build time.
    child_opts.rename_default_agent = Some(agent_name.to_string());
    let ctx = context_with_external_depth(ctx, depth + 1);
    // Boxed: the load → preload → load_external_agent → load recursion would
    // otherwise build an infinitely-sized future (Go's heap-growing
    // goroutine stacks have no such constraint).
    let result =
        Box::pin(crate::load::load_with_config(&ctx, &source, run_config, child_opts)).await?;

    let team = result
        .team
        .as_ref()
        .ok_or_else(|| anyhow!("external agent {external_ref:?}: loaded result carries no team"))?;
    // Go `result.DefaultAgent()` (team.go:116): the agent named "root" if
    // present, else the first agent declared.
    let imported = team.default_agent()?;

    // Route targets live in the imported configuration and are not part of
    // the importing team, so they could resolve to an unrelated agent of the
    // same name (teamloader.go:1348-1354).
    if !imported.routing().allowed_agents.is_empty() {
        // Go joins `result.Dispose(context.WithoutCancel(ctx))` into the
        // failure; ruagent returns the import error and logs a dispose miss.
        if let Err(e) = team.dispose(&ctx.without_cancel()).await {
            tracing::warn!(error = %e, "disposing the imported team failed");
        }
        bail!(
            "agent {:?} declares routing.allowed_agents; routed agents cannot be imported because their route targets are not part of the importing team",
            imported.name()
        );
    }
    Ok(imported)
}