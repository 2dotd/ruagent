//! Port of Go `LoadWithConfig` (teamloader.go:245-714), staged: the core path
//! that turns an agent YAML into a runnable [`Team`].
//!
//! Ported: config preparation (:271-379, `prepare_config`), model resolution
//! (:381-421, `resolve_models`), per-agent options, agent cache
//! (:495-501, `build_agent_cache`), harness agents (:503-508), models,
//! fallback/title/compaction models, toolsets (`get_tools_for_agent`), the
//! skills half of `agentToolOptions` (:911-940), sub-agents, handoffs,
//! force_handoff, routing, permissions and the `LoadResult` assembly.
//!
//! Not ported yet: evaluators (:424-435) fail loudly with
//! `… is not supported yet` instead of loading a team that silently
//! behaves differently from Go. The MCP-skills half of `agentToolOptions`
//! (:942-951 — Go `pkg/skills/mcp.go` `MCPSkillProvider` has no ruagent
//! counterpart: `ruagent-mcp` implements no skill discovery, so there is
//! no provider to attach and `mcp:` skills are silently absent) is
//! BLOCKED; see `docs/port/skills.md`.
//! External agent references (OCI/URL in `sub_agents`/`handoffs`/
//! `force_handoff`, Go `resolveAgentRefs`, see `external.rs`) are ported. Agents are
//! immutable in Rust, so they are built children-first; a cycle through
//! `sub_agents`/`handoffs` is rejected (Go wires them after construction).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context as _};
use ruagent_config::latest::{AgentConfig, Config, HarnessConfig};
use ruagent_configload::config::{
    auto_model_config, is_external_reference, DynSource, RuntimeConfig,
};
use ruagent_core::provider::Provider;
use ruagent_core::tools::ToolSet;
use ruagent_core::Context;
use ruagent_model::provider::factory::Registry;
use ruagent_runtime::agent::{Agent, AgentBuilder, Routing};
use ruagent_runtime::team::Team;
use ruagent_tools::builtin::skills::SkillsToolSet;
use ruagent_tools::permissions::Checker;
use ruagent_tools::skills::load_with_warnings_from_dir;
use ruagent_tools::startable::{StartableOpts, StartableToolSet};

use crate::cache::build_agent_cache;
use crate::external::ExternalResolver;
use crate::loader::{
    compaction_threshold_for_agent, config_name_from_source, get_compaction_model_for_agent,
    get_fallback_models_for_agent, get_models_for_agent, get_title_model_for_agent,
    get_tools_for_agent, prepare_config, resolve_models, DisposalRegistry,
    dispose_created_tools, filter_skills_by_name, fork_skill_tool_sets, inline_skills,
    override_with_inline_skills, LoadOptions, LoadResult,
};
use crate::registry::ToolsetRegistry;
use crate::skill_loading::SKILL_LOADING_ENABLED;

/// Go `teamloader.LoadWithConfig`.
pub async fn load_with_config(
    ctx: &Context,
    agent_source: &DynSource,
    run_config: &RuntimeConfig,
    load_opts: LoadOptions,
) -> anyhow::Result<LoadResult> {
    let mut prepared = prepare_config(ctx, agent_source, run_config, &load_opts).await?;

    // Go wraps AutoModelConfig in a sync.OnceValue; resolving it once up front
    // keeps the injected closure synchronous.
    let auto_model = auto_model_config(
        ctx,
        &prepared.run_config.config.models_gateway,
        &prepared.env,
        prepared.run_config.config.default_model.as_ref(),
        None,
    )
    .await;
    let auto = move || auto_model.clone();
    let dmr_fallback_selectors =
        resolve_models(ctx, &mut prepared, &load_opts, &auto, None).await?;

    let mut cfg = prepared.cfg;
    let mut run_config = prepared.run_config;
    reject_unsupported(&cfg)?;

    // Go renames the imported default agent after the load (`agent.WithName`
    // in resolveAgentRefs, teamloader.go:1300); Rust agents are immutable, so
    // `external.rs` sets `rename_default_agent` and the rename happens here
    // at build time. The renamed agent moves to the front of the agent list
    // so `Team::default_agent` ("root" else first, team.go:116) still
    // selects it once the original name is gone.
    let rename_default = load_opts.rename_default_agent.as_deref().map(|target| {
        let default_name = cfg
            .agents
            .0
            .iter()
            .find(|a| a.name == "root")
            .or_else(|| cfg.agents.0.first())
            .map(|a| a.name.clone())
            .unwrap_or_default();
        (default_name, target.to_string())
    });
    if let Some((orig, target)) = &rename_default {
        if !orig.is_empty() && orig != target {
            if let Some(pos) = cfg.agents.0.iter().position(|a| a.name == *orig) {
                if pos != 0 {
                    let agent = cfg.agents.0.remove(pos);
                    cfg.agents.0.insert(0, agent);
                }
            }
        }
    }

    let registry = load_opts.provider_registry.clone().unwrap_or_else(Registry::empty);
    // Make model definitions available to toolset creators (Go :437-442).
    run_config.config.models = Some(cfg.models.clone());
    run_config.config.providers = Some(cfg.providers.clone());
    run_config.provider_registry = Some(registry.clone());

    let working_dir = run_config.config.working_dir.clone();
    let parent_dir = Some(agent_source.parent_dir())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| working_dir.clone());
    let config_name = config_name_from_source(&agent_source.name());
    let expander = load_opts
        .new_expander
        .as_ref()
        .map(|factory| factory(run_config.env_provider()))
        .ok_or_else(|| anyhow!("teamloader: no expander factory configured"))?;

    // Each agent's builder with everything except agent references.
    let mut builders: BTreeMap<String, AgentBuilder> = BTreeMap::new();
    for agent_cfg in cfg.agents.0.iter() {
        let instruction = expander.expand(ctx, &agent_cfg.instruction, &HashMap::new()).await;
        // The default-agent rename (external imports only) applies to the
        // built agent; `builders` stays keyed by the configured name so refs
        // inside the imported config still resolve — Go's pointer-rename
        // semantics.
        let built_name = match &rename_default {
            Some((orig, target)) if orig == &agent_cfg.name => target.clone(),
            _ => agent_cfg.name.clone(),
        };
        let mut b = Agent::builder(&built_name, instruction)
            .with_description(expander.expand(ctx, &agent_cfg.description, &HashMap::new()).await)
            .with_welcome_message(
                expander.expand(ctx, &agent_cfg.welcome_message, &HashMap::new()).await,
            )
            .with_add_date(agent_cfg.add_date)
            .with_add_environment_info(agent_cfg.add_environment_info)
            .with_add_description_parameter(agent_cfg.add_description_parameter)
            .with_redact_secrets(agent_cfg.redact_secrets_enabled())
            .with_safety(agent_cfg.safety.clone())
            .with_add_prompt_files(merge_prompt_files(&agent_cfg.add_prompt_files, &load_opts.prompt_files))
            .with_add_prompt_files_depth(clamp_i32(agent_cfg.add_prompt_files_depth))
            .with_max_iterations(clamp_i32(agent_cfg.max_iterations))
            .with_max_consecutive_tool_calls(clamp_i32(agent_cfg.max_consecutive_tool_calls))
            .with_max_old_tool_call_tokens(clamp_i32(agent_cfg.max_old_tool_call_tokens))
            .with_max_tool_result_tokens(clamp_i32(agent_cfg.max_tool_result_tokens))
            .with_num_history_items(clamp_i32(agent_cfg.num_history_items))
            .with_session_compaction(agent_cfg.session_compaction_enabled())
            .with_commands(expander.expand_commands(ctx, agent_cfg.commands.clone()).await)
            .with_structured_output(agent_cfg.structured_output.clone());
        if let Some(hooks) = &agent_cfg.hooks {
            b = b.with_hooks(hooks.clone());
        }
        if let Some(rt) = &cfg.runtime {
            b = b.with_stream_idle_timeout(rt.stream_idle_timeout);
        }

        // Go :495-501: per-agent response cache, resolved against parentDir.
        // The nil/disabled gate lives in `build_agent_cache` (returns None,
        // mirroring Go's `(nil, nil)`), and applies to harness agents too.
        if let Some(c) = build_agent_cache(&agent_cfg.name, agent_cfg.cache.as_ref(), &parent_dir)? {
            b = b.with_cache(Some(Arc::new(c)));
        }

        // Go :503-508: a harness agent keeps its harness config (Model
        // defaulting to the agent-level model) and skips model resolution
        // entirely — the external CLI owns the model.
        if let Some(harness) = harness_config_for(agent_cfg) {
            b = b.with_harness(Some(harness));
        } else {
            let models = get_models_for_agent(
                ctx,
                &cfg,
                agent_cfg,
                &auto,
                &dmr_fallback_selectors,
                &run_config,
                &registry,
                &load_opts.model_opts,
            )
            .await
            .context("failed to get models")?;
            for m in models {
                b = b.with_model(m as Arc<dyn Provider>);
            }
            if !agent_cfg.get_fallback_models().is_empty() {
                let fallbacks = get_fallback_models_for_agent(
                    ctx,
                    &cfg,
                    agent_cfg,
                    &run_config,
                    &registry,
                    &load_opts.model_opts,
                )
                .await
                .context("failed to get fallback models")?;
                for m in fallbacks {
                    b = b.with_fallback_model(m as Arc<dyn Provider>);
                }
                b = b
                    .with_fallback_retries(clamp_i32(agent_cfg.get_fallback_retries()))
                    .with_fallback_cooldown(agent_cfg.get_fallback_cooldown().to_std());
            }
            if let Some(m) = get_title_model_for_agent(
                ctx,
                &cfg,
                agent_cfg,
                &run_config,
                &registry,
                &load_opts.model_opts,
            )
            .await
            .context("failed to get title model")?
            {
                b = b.with_title_model(m as Arc<dyn Provider>);
            }
            if let Some(m) = get_compaction_model_for_agent(
                ctx,
                &cfg,
                agent_cfg,
                &run_config,
                &registry,
                &load_opts.model_opts,
            )
            .await
            .context("failed to get compaction model")?
            {
                b = b.with_compaction_model(m as Arc<dyn Provider>);
            }
            match compaction_threshold_for_agent(&cfg, agent_cfg) {
                (_, Some(tokens)) => b = b.with_compaction_threshold_tokens(tokens),
                (Some(fraction), None) => b = b.with_compaction_threshold(fraction),
                (None, None) => {}
            }
        }

        // Go `agentToolOptions` (teamloader.go:886-951): one disposal
        // registry per agent wraps the load options' toolset registry;
        // every toolset it creates is recorded for team shutdown and
        // disposed when this agent's options fail to build. The MCP-skills
        // half (:942-951) is not ported.
        let disposal = load_opts
            .toolset_registry
            .as_ref()
            .map(|inner| DisposalRegistry::new(inner.clone()));
        let local_opts = with_toolset_registry(
            &load_opts,
            disposal
                .as_ref()
                .map(|d| d.clone() as Arc<dyn ToolsetRegistry>),
        );

        let (mut tool_sets, mut warnings) =
            match get_tools_for_agent(
                ctx,
                agent_cfg,
                &parent_dir,
                &run_config,
                &config_name,
                &local_opts,
                expander.as_ref(),
            )
            .await
            {
                Ok(built) => built,
                Err(e) => {
                    // Go's defer joins the error with disposal of the
                    // toolsets created so far; anyhow cannot carry two
                    // sibling causes, so the disposal failure is logged
                    // and the load error still returns.
                    warn_dispose_failure(ctx, &disposal).await;
                    return Err(e.context(format!("agent {}", agent_cfg.name)));
                }
            };

        // Go :911-940: the skills half. Build the skills toolset from the
        // agent's configured sources plus inline definitions, then resolve
        // each fork skill's assistive toolsets from the top-level
        // `toolsets` section.
        if SKILL_LOADING_ENABLED && agent_cfg.skills.enabled() {
            let mut skill_dir = run_config.working_dir.clone();
            if skill_dir.is_empty() {
                // Go: `skillDir, _ = os.Getwd()` — the error is ignored.
                skill_dir = std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
            }
            let (loaded, skill_warnings) = load_with_warnings_from_dir(
                ctx,
                &agent_cfg.skills.sources,
                &run_config.env_provider(),
                &skill_dir,
            )
            .await;
            warnings.extend(skill_warnings);
            let loaded = filter_skills_by_name(&loaded, &agent_cfg.skills.include);
            // Inline skills are defined in the agent config itself; they
            // are always exposed and never subject to the include filter.
            let loaded = override_with_inline_skills(loaded, inline_skills(&agent_cfg.skills.inline));
            if !loaded.is_empty() {
                let (fork_tool_sets, fork_warnings) = match fork_skill_tool_sets(
                    ctx,
                    &cfg,
                    agent_cfg,
                    &loaded,
                    &parent_dir,
                    &run_config,
                    &config_name,
                    &local_opts,
                    expander.as_ref(),
                )
                .await
                {
                    Ok(built) => built,
                    Err(e) => {
                        warn_dispose_failure(ctx, &disposal).await;
                        return Err(e.context(format!("agent {}", agent_cfg.name)));
                    }
                };
                warnings.extend(fork_warnings);
                let skill_set = SkillsToolSet::new(loaded, run_config.working_dir.clone());
                if !fork_tool_sets.is_empty() {
                    skill_set.set_fork_tool_sets(fork_tool_sets);
                }
                // Go appends the raw toolset and `WithToolSets` wraps every
                // entry in a StartableToolSet; ruagent's builder does not
                // wrap, so wrap here. The registry-created toolsets are
                // already wrapped by the disposal registry.
                tool_sets.push(
                    StartableToolSet::new(skill_set, StartableOpts::default()) as Arc<dyn ToolSet>,
                );
            }
        }

        let owned = disposal.as_ref().map(|d| d.created()).unwrap_or_default();
        b = b
            .with_tool_sets(tool_sets)
            .with_owned_tool_sets(owned)
            .with_load_time_warnings(warnings);

        builders.insert(agent_cfg.name.clone(), b);
    }

    // External refs load before the parents are built (Rust agents are
    // immutable, so a reference must exist first); Go's wiring loop resolves
    // them in the same file order (teamloader.go:606-656).
    let mut external = ExternalResolver::default();
    external
        .preload(ctx, &cfg, &run_config, &load_opts)
        .await?;
    let mut agents = link_agents(&cfg, builders, &external)?;
    // Go appends external agents to the team's `agents` slice after the
    // locally-defined ones (teamloader.go:620-648).
    agents.extend(external.take_appended());

    let agent_default_models = cfg
        .agents
        .0
        .iter()
        .filter(|a| a.harness.is_none() && !a.model.is_empty())
        .map(|a| (a.name.clone(), a.model.clone()))
        .collect();
    let agent_configs: HashMap<String, AgentConfig> =
        cfg.agents.0.iter().map(|a| (a.name.clone(), a.clone())).collect();
    let agent_budgets = cfg
        .agents
        .0
        .iter()
        .filter(|a| !a.budgets.is_empty())
        .map(|a| (a.name.clone(), a.budgets.clone()))
        .collect();
    let runtime_safety = cfg.runtime.as_ref().map(|r| r.safety.clone()).unwrap_or_default();

    let team = Team::new(agents)
        .with_permissions(Checker::new(cfg.permissions.as_ref()))
        .with_agent_configs(agent_configs)
        .with_runtime_safety(runtime_safety);

    Ok(LoadResult {
        team: Some(Arc::new(team)),
        models: cfg.models.clone(),
        providers: cfg.providers.clone(),
        provider_registry: registry,
        agent_default_models,
        budget: cfg.budget.clone(),
        budgets: cfg.budgets.clone(),
        agent_budgets,
        encrypted_config: run_config.config.encrypted_config.clone(),
    })
}

/// Go teamloader.go:503-508: copy the agent's harness config; when its Model
/// is empty it defaults to the agent-level model.
fn harness_config_for(agent_cfg: &AgentConfig) -> Option<HarnessConfig> {
    let mut harness = agent_cfg.harness.clone()?;
    if harness.model.is_empty() {
        harness.model = agent_cfg.model.clone();
    }
    Some(harness)
}

/// Features of the full Go `Load` that this staged port does not build yet.
fn reject_unsupported(cfg: &Config) -> anyhow::Result<()> {
    if !cfg.evaluators.is_empty() {
        bail!("evaluators are not supported yet in ruagent");
    }
    let local: HashSet<&str> = cfg.agents.names().collect();
    for a in cfg.agents.0.iter() {
        let refs = a.sub_agents.iter().chain(a.handoffs.iter());
        let refs = refs.chain((!a.force_handoff.is_empty()).then_some(&a.force_handoff));
        for r in refs {
            // External refs (OCI/URL) load on demand — see `external.rs`;
            // configload validation already rejected unknown non-local refs
            // and external-name/local collisions.
            if !local.contains(r.as_str()) && !is_external_reference(r) {
                bail!(
                    "agent '{}': '{}' is not an agent in this file and not an external reference",
                    a.name,
                    r
                );
            }
        }
        if let Some(routing) = &a.routing {
            for name in &routing.allowed_agents {
                if !local.contains(name.as_str()) {
                    bail!(
                        "agent '{}': routing.allowed_agents references unknown local agent '{}'",
                        a.name,
                        name
                    );
                }
            }
        }
    }
    Ok(())
}

/// Builds every agent after the agents it references (Go :606-656 wires them
/// after construction; Rust agents are immutable once built). Externally
/// loaded agents ([`ExternalResolver`]) are looked up by reference string.
fn link_agents(
    cfg: &Config,
    mut builders: BTreeMap<String, AgentBuilder>,
    external: &ExternalResolver,
) -> anyhow::Result<Vec<Arc<Agent>>> {
    let by_name: HashMap<&str, &AgentConfig> =
        cfg.agents.0.iter().map(|a| (a.name.as_str(), a)).collect();
    let mut built: HashMap<String, Arc<Agent>> = HashMap::new();

    fn visit(
        name: &str,
        by_name: &HashMap<&str, &AgentConfig>,
        builders: &mut BTreeMap<String, AgentBuilder>,
        built: &mut HashMap<String, Arc<Agent>>,
        external: &ExternalResolver,
        stack: &mut Vec<String>,
    ) -> anyhow::Result<Arc<Agent>> {
        if let Some(a) = built.get(name) {
            return Ok(a.clone());
        }
        if stack.iter().any(|s| s == name) {
            stack.push(name.to_string());
            bail!(
                "agent references form a cycle ({}); cyclic sub_agents/handoffs are not supported yet in ruagent",
                stack.join(" -> ")
            );
        }
        let cfg = by_name[name];
        stack.push(name.to_string());
        let mut resolve = |names: &[String]| -> anyhow::Result<Vec<Arc<Agent>>> {
            // Locals build here; external refs were preloaded by
            // `ExternalResolver::preload` (Go resolves them in its wiring
            // loop). A ref that is neither is silently skipped like Go
            // (configload validation rejects those before the load starts).
            let mut out = Vec::with_capacity(names.len());
            for n in names {
                if built.contains_key(n.as_str()) || by_name.contains_key(n.as_str()) {
                    out.push(visit(n, by_name, builders, built, external, stack)?);
                } else if let Some(a) = external.lookup(n) {
                    out.push(a);
                }
            }
            Ok(out)
        };
        let subs = resolve(&cfg.sub_agents)?;
        let handoffs = resolve(&cfg.handoffs)?;
        let force = if cfg.force_handoff.is_empty() {
            None
        } else {
            // Go errors when the target does not resolve
            // (teamloader.go:637-640).
            match resolve(std::slice::from_ref(&cfg.force_handoff))?.pop() {
                Some(target) => Some(target),
                None => bail!(
                    "agent '{}': force_handoff '{}' did not resolve to an agent",
                    name,
                    cfg.force_handoff
                ),
            }
        };
        stack.pop();

        let mut b = builders
            .remove(name)
            .ok_or_else(|| anyhow!("agent '{name}' is defined more than once"))?;
        if !subs.is_empty() {
            b = b.with_sub_agents(subs);
        }
        if !handoffs.is_empty() {
            b = b.with_handoffs(handoffs);
        }
        if let Some(target) = force {
            b = b.with_force_handoff(target);
        }
        if let Some(r) = &cfg.routing {
            b = b.with_routing(Routing {
                allowed_agents: r.allowed_agents.clone(),
                default_agent: r.default_agent.clone(),
            });
        }
        let agent = b.build();
        built.insert(name.to_string(), agent.clone());
        Ok(agent)
    }

    // Team order follows the file order, like Go's `agents` slice.
    let mut agents = Vec::with_capacity(cfg.agents.0.len());
    for a in cfg.agents.0.iter() {
        let mut stack = Vec::new();
        agents.push(visit(&a.name, &by_name, &mut builders, &mut built, external, &mut stack)?);
    }
    Ok(agents)
}

/// Go `slices.Concat(agentConfig.AddPromptFiles, loadOpts.promptFiles)` with
/// first-occurrence de-duplication.
fn merge_prompt_files(agent: &[String], cli: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    agent
        .iter()
        .chain(cli)
        .filter(|f| seen.insert(f.as_str()))
        .cloned()
        .collect()
}

fn clamp_i32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Go `agentToolOptions` (teamloader.go:889-892): the per-agent shallow copy
/// of the load options with the disposal-wrapped toolset registry swapped
/// in (`localOpts := *loadOpts; localOpts.toolsetRegistry = registry`). Go
/// copies the struct; every field here is clone-cheap (strings, vecs,
/// `Arc`s, one fn pointer), and `None` keeps the caller's registry so
/// `get_tools_for_agent`'s missing-registry error still fires.
fn with_toolset_registry(
    load_opts: &LoadOptions,
    registry: Option<Arc<dyn ToolsetRegistry>>,
) -> LoadOptions {
    LoadOptions {
        working_dir: load_opts.working_dir.clone(),
        model_overrides: load_opts.model_overrides.clone(),
        prompt_files: load_opts.prompt_files.clone(),
        toolset_registry: registry.or_else(|| load_opts.toolset_registry.clone()),
        provider_registry: load_opts.provider_registry.clone(),
        source_resolver: load_opts.source_resolver.clone(),
        config_versions: load_opts.config_versions,
        new_expander: load_opts.new_expander.clone(),
        code_mode: load_opts.code_mode.clone(),
        toon: load_opts.toon.clone(),
        new_deferred: load_opts.new_deferred.clone(),
        model_opts: load_opts.model_opts.clone(),
        strict: load_opts.strict,
        features: load_opts.features.clone(),
        rename_default_agent: load_opts.rename_default_agent.clone(),
    }
}

/// Go joins the agent-options error with `disposeCreatedTools` in the
/// `agentToolOptions` defer (teamloader.go:895-899). anyhow cannot carry two
/// sibling causes, so the disposal failure is logged and the load error
/// returns.
async fn warn_dispose_failure(ctx: &Context, disposal: &Option<Arc<DisposalRegistry>>) {
    let Some(disposal) = disposal else {
        return;
    };
    if let Err(e) = dispose_created_tools(ctx, &disposal.created()).await {
        tracing::warn!(
            error = %e,
            "disposal of created toolsets failed after agent tools error"
        );
    }
}

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "load_harness_tests.rs"]
mod harness_tests;
#[cfg(test)]
#[path = "load_external_tests.rs"]
mod load_external_tests;
#[cfg(test)]
#[path = "load_skills_tests.rs"]
mod load_skills_tests;
