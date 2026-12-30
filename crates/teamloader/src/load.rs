//! Port of Go `LoadWithConfig` (teamloader.go:245-714), staged: the core path
//! that turns an agent YAML into a runnable [`Team`].
//!
//! Ported: config preparation (:271-379, `prepare_config`), model resolution
//! (:381-421, `resolve_models`), evaluator construction (:424-435), per-agent
//! options, agent cache (:495-501, `build_agent_cache`), harness agents
//! (:503-508), models, fallback/title/compaction models, toolsets
//! (`agentToolOptions` :886 → `get_tools_for_agent`), the skills half of
//! `agentToolOptions` (:911-940), the working-dir factory install
//! (:574-591), sub-agents, handoffs, force_handoff, routing, permissions and
//! the `LoadResult` assembly.
//!
//! The MCP-skills half of `agentToolOptions` (:942-951) attaches every
//! `McpSkillProvider` (`ruagent-mcp` toolsets) to the skills toolset.
//! External agent references (OCI/URL in `sub_agents`/`handoffs`/
//! `force_handoff`, Go `resolveAgentRefs`, see `external.rs`) are ported. Agents are
//! immutable in Rust, so they are built children-first; a cycle through
//! `sub_agents`/`handoffs` is rejected (Go wires them after construction).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _};
use ruagent_config::latest::{
    AgentConfig, Config, HarnessConfig, HooksConfig, SafetyMode, StreamIdleTimeout,
    StructuredOutput,
};
use ruagent_config::types::Commands;
use ruagent_configload::config::{
    auto_model_config, is_external_reference, DynSource, RuntimeConfig,
};
use ruagent_core::provider::Provider;
use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Error};
use ruagent_model::evaluator::provider as evaluator_provider;
use ruagent_model::provider::factory::Registry;
use ruagent_platform::cache::Cache;
use ruagent_platform::evaluator::Evaluator;
use ruagent_runtime::agent::{Agent, AgentBuilder, Routing, WorkingDirFactory};
use ruagent_runtime::team::Team;
use ruagent_tools::builtin::skills::SkillsToolSet;
use ruagent_tools::skills::mcp::McpSkillProvider;
use ruagent_tools::permissions::Checker;
use ruagent_tools::skills::load_with_warnings_from_dir;
use ruagent_tools::startable::{StartableOpts, StartableToolSet};

use crate::cache::build_agent_cache;
use crate::expander::Expander;
use crate::external::ExternalResolver;
use crate::loader::{
    compaction_threshold_for_agent, config_name_from_source, dispose_created_tools, evaluator_opts,
    filter_skills_by_name, fork_skill_tool_sets, get_compaction_model_for_agent,
    get_fallback_models_for_agent, get_models_for_agent, get_title_model_for_agent,
    get_tools_for_agent, inline_skills, override_with_inline_skills, prepare_config,
    resolve_models, DisposalRegistry, LoadOptions, LoadResult,
};
use crate::skill_loading::SKILL_LOADING_ENABLED;

/// Go `teamloader.LoadWithConfig`.
pub async fn load_with_config(
    ctx: &Context,
    agent_source: &DynSource,
    run_config: &RuntimeConfig,
    load_opts: LoadOptions,
) -> anyhow::Result<LoadResult> {
    // Go threads `*loadOptions` through every stage and the working-dir
    // factory closure; an Arc keeps those borrows cheap and the captured
    // factory futures Send.
    let load_opts = Arc::new(load_opts);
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

    // Go :424-435: build every evaluator client once per load, each
    // definition resolved against the merged providers. Go hands the same
    // (possibly empty, always non-nil) map to every agent and to the team,
    // so loaded agents always carry a bound evaluator scope and the runtime
    // hook lookup never falls back to the team's map for them.
    let mut evaluators: HashMap<String, Arc<dyn Evaluator>> = HashMap::new();
    for (name, def) in cfg.evaluators.iter() {
        let resolved = def
            .resolve(&cfg.providers)
            .map_err(|e| anyhow!("evaluator {name:?}: {e}"))?;
        let client = evaluator_provider::new(
            ctx,
            &resolved,
            Some(run_config.env_provider()),
            evaluator_opts(&run_config, &load_opts),
        )
        .await
        .map_err(|e| anyhow!("evaluator {name:?}: {e}"))?;
        evaluators.insert(name.clone(), client);
    }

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

    let registry = load_opts
        .provider_registry
        .clone()
        .unwrap_or_else(Registry::empty);
    // Make model definitions available to toolset creators (Go :437-442).
    run_config.config.models = Some(cfg.models.clone());
    run_config.config.providers = Some(cfg.providers.clone());
    run_config.provider_registry = Some(registry.clone());
    // The working-dir factory closures capture clones of both; Arc keeps
    // them cheap (and Send) inside the factory futures.
    let cfg = Arc::new(cfg);
    let run_config = Arc::new(run_config);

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

    // Each agent: resolve the base options once (Go `baseOpts`,
    // teamloader.go:573), create the toolsets, and install the working-dir
    // factory (Go :574-591).
    let mut builders: BTreeMap<String, AgentBuilder> = BTreeMap::new();
    for agent_cfg in cfg.agents.0.iter() {
        let instruction = expander
            .expand(ctx, &agent_cfg.instruction, &HashMap::new())
            .await;
        // The default-agent rename (external imports only) applies to the
        // built agent; `builders` stays keyed by the configured name so refs
        // inside the imported config still resolve — Go's pointer-rename
        // semantics.
        let built_name = match &rename_default {
            Some((orig, target)) if orig == &agent_cfg.name => target.clone(),
            _ => agent_cfg.name.clone(),
        };
        let mut base = AgentBase {
            built_name,
            instruction: instruction.clone(),
            description: expander
                .expand(ctx, &agent_cfg.description, &HashMap::new())
                .await,
            welcome: expander
                .expand(ctx, &agent_cfg.welcome_message, &HashMap::new())
                .await,
            add_date: agent_cfg.add_date,
            add_environment_info: agent_cfg.add_environment_info,
            add_description_parameter: agent_cfg.add_description_parameter,
            redact_secrets: agent_cfg.redact_secrets_enabled(),
            safety: agent_cfg.safety.clone(),
            prompt_files: merge_prompt_files(&agent_cfg.add_prompt_files, &load_opts.prompt_files),
            prompt_files_depth: clamp_i32(agent_cfg.add_prompt_files_depth),
            max_iterations: clamp_i32(agent_cfg.max_iterations),
            max_consecutive_tool_calls: clamp_i32(agent_cfg.max_consecutive_tool_calls),
            max_old_tool_call_tokens: clamp_i32(agent_cfg.max_old_tool_call_tokens),
            max_tool_result_tokens: clamp_i32(agent_cfg.max_tool_result_tokens),
            num_history_items: clamp_i32(agent_cfg.num_history_items),
            session_compaction: agent_cfg.session_compaction_enabled(),
            commands: expander
                .expand_commands(ctx, agent_cfg.commands.clone())
                .await,
            structured_output: agent_cfg.structured_output.clone(),
            hooks: agent_cfg.hooks.clone(),
            evaluators: evaluators.clone(),
            stream_idle_timeout: cfg.runtime.as_ref().and_then(|rt| rt.stream_idle_timeout),
            cache: None,
            harness: None,
            models: Vec::new(),
            fallback_models: Vec::new(),
            fallback_retries: 0,
            fallback_cooldown: Duration::default(),
            title_model: None,
            compaction_model: None,
            compaction_threshold: None,
            compaction_threshold_tokens: None,
        };

        // Go :495-501: per-agent response cache, resolved against parentDir.
        // The nil/disabled gate lives in `build_agent_cache` (returns None,
        // mirroring Go's `(nil, nil)`), and applies to harness agents too.
        if let Some(c) = build_agent_cache(&agent_cfg.name, agent_cfg.cache.as_ref(), &parent_dir)?
        {
            base.cache = Some(Arc::new(c));
        }

        // Go :503-508: a harness agent keeps its harness config (Model
        // defaulting to the agent-level model) and skips model resolution
        // entirely — the external CLI owns the model.
        if let Some(harness) = harness_config_for(agent_cfg) {
            base.harness = Some(harness);
        } else {
            base.models = get_models_for_agent(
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
            .context("failed to get models")?
            .into_iter()
            .map(|m| m as Arc<dyn Provider>)
            .collect();
            if !agent_cfg.get_fallback_models().is_empty() {
                base.fallback_models = get_fallback_models_for_agent(
                    ctx,
                    &cfg,
                    agent_cfg,
                    &run_config,
                    &registry,
                    &load_opts.model_opts,
                )
                .await
                .context("failed to get fallback models")?
                .into_iter()
                .map(|m| m as Arc<dyn Provider>)
                .collect();
                base.fallback_retries = clamp_i32(agent_cfg.get_fallback_retries());
                base.fallback_cooldown = agent_cfg.get_fallback_cooldown().to_std();
            }
            base.title_model = get_title_model_for_agent(
                ctx,
                &cfg,
                agent_cfg,
                &run_config,
                &registry,
                &load_opts.model_opts,
            )
            .await
            .context("failed to get title model")?
            .map(|m| m as Arc<dyn Provider>);
            base.compaction_model = get_compaction_model_for_agent(
                ctx,
                &cfg,
                agent_cfg,
                &run_config,
                &registry,
                &load_opts.model_opts,
            )
            .await
            .context("failed to get compaction model")?
            .map(|m| m as Arc<dyn Provider>);
            let (fraction, tokens) = compaction_threshold_for_agent(&cfg, agent_cfg);
            base.compaction_threshold = fraction;
            base.compaction_threshold_tokens = tokens;
        }

        // Go :574: `agentToolOptions(..., requireTools=false)`; an error is
        // wrapped with the agent name.
        let (tool_sets, owned_tool_sets, warnings) = agent_tool_options(
            ctx,
            &cfg,
            agent_cfg,
            &parent_dir,
            &run_config,
            &config_name,
            &load_opts,
            expander.as_ref(),
            false,
        )
        .await
        .with_context(|| format!("agent {}", agent_cfg.name))?;

        // Go :574-591: the working-dir factory re-runs `agentToolOptions`
        // with requireTools per workspace and reuses the base options (the
        // same provider Arcs — Go's `baseOpts` clone), so rebuilt agents
        // share provider clients with the originals. Rust agents are
        // immutable, so the factory installs itself through the OnceLock
        // holder where Go patches `rebuilt.workingDirFactory` inside
        // `Agent.ForWorkingDir` (agent/workspace.go:31).
        let holder: Arc<OnceLock<WorkingDirFactory>> = Arc::new(OnceLock::new());
        let factory: WorkingDirFactory =
            {
                let holder = holder.clone();
                let base = base.clone();
                let cfg = cfg.clone();
                let run_config = run_config.clone();
                let load_opts = load_opts.clone();
                let agent_cfg = agent_cfg.clone();
                let parent_dir = parent_dir.clone();
                let config_name = config_name.clone();
                Arc::new(move |ctx: Context, dir: String| {
                    let holder = holder.clone();
                    let base = base.clone();
                    let cfg = cfg.clone();
                    let run_config = run_config.clone();
                    let load_opts = load_opts.clone();
                    let agent_cfg = agent_cfg.clone();
                    let parent_dir = parent_dir.clone();
                    let config_name = config_name.clone();
                    Box::pin(async move {
                        // Go: `workspaceConfig := runConfig.Clone()` with the
                        // workspace dir, then a fresh expander for it.
                        let mut workspace_config = run_config.clone_config();
                        workspace_config.config.working_dir = dir;
                        let workspace_expander =
                            load_opts.new_expander.as_ref().ok_or_else(|| {
                                anyhow!("teamloader: no expander factory configured")
                            })?(workspace_config.env_provider());
                        let (tool_sets, owned_tool_sets, warnings) = agent_tool_options(
                            &ctx,
                            &cfg,
                            &agent_cfg,
                            &parent_dir,
                            &workspace_config,
                            &config_name,
                            &load_opts,
                            workspace_expander.as_ref(),
                            true,
                        )
                        .await?;
                        let factory = holder
                            .get()
                            .expect("working-dir factory installed before first use")
                            .clone();
                        Ok(base
                            .to_builder()
                            .with_tool_sets(tool_sets)
                            .with_owned_tool_sets(owned_tool_sets)
                            .with_load_time_warnings(warnings)
                            .with_working_dir_factory(factory)
                            .build())
                    })
                })
            };
        assert!(
            holder.set(factory.clone()).is_ok(),
            "factory holder accepts exactly one installation"
        );

        let b = base
            .to_builder()
            .with_tool_sets(tool_sets)
            .with_owned_tool_sets(owned_tool_sets)
            .with_load_time_warnings(warnings)
            .with_working_dir_factory(factory);

        builders.insert(agent_cfg.name.clone(), b);
    }

    // External refs load before the parents are built (Rust agents are
    // immutable, so a reference must exist first); Go's wiring loop resolves
    // them in the same file order (teamloader.go:606-656).
    let mut external = ExternalResolver::default();
    external.preload(ctx, &cfg, &run_config, &load_opts).await?;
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
    let agent_configs: HashMap<String, AgentConfig> = cfg
        .agents
        .0
        .iter()
        .map(|a| (a.name.clone(), a.clone()))
        .collect();
    let agent_budgets = cfg
        .agents
        .0
        .iter()
        .filter(|a| !a.budgets.is_empty())
        .map(|a| (a.name.clone(), a.budgets.clone()))
        .collect();
    let runtime_safety = cfg
        .runtime
        .as_ref()
        .map(|r| r.safety.clone())
        .unwrap_or_default();

    let team = Team::new(agents)
        .with_permissions(Checker::new(cfg.permissions.as_ref()))
        .with_agent_configs(agent_configs)
        .with_runtime_safety(runtime_safety)
        .with_evaluators(Some(evaluators));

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

/// Go's `baseOpts` (teamloader.go:573): everything `agent.New` receives
/// except toolset options and graph links. Resolved once per agent at load
/// time and cloned into the working-dir factory closure, so rebuilt agents
/// reuse the same provider clients (Go's `assert.Same` on models).
#[derive(Clone)]
struct AgentBase {
    built_name: String,
    instruction: String,
    description: String,
    welcome: String,
    add_date: bool,
    add_environment_info: bool,
    add_description_parameter: bool,
    redact_secrets: bool,
    safety: SafetyMode,
    prompt_files: Vec<String>,
    prompt_files_depth: i32,
    max_iterations: i32,
    max_consecutive_tool_calls: i32,
    max_old_tool_call_tokens: i32,
    max_tool_result_tokens: i32,
    num_history_items: i32,
    session_compaction: bool,
    commands: Commands,
    structured_output: Option<StructuredOutput>,
    hooks: Option<HooksConfig>,
    /// Go `agent.WithEvaluators(evaluators)` (:487): the load-wide map,
    /// always bound (non-nil even when empty), so loaded agents never fall
    /// back to the team's evaluator scope.
    evaluators: HashMap<String, Arc<dyn Evaluator>>,
    stream_idle_timeout: Option<StreamIdleTimeout>,
    cache: Option<Arc<Cache>>,
    harness: Option<HarnessConfig>,
    models: Vec<Arc<dyn Provider>>,
    fallback_models: Vec<Arc<dyn Provider>>,
    fallback_retries: i32,
    fallback_cooldown: Duration,
    title_model: Option<Arc<dyn Provider>>,
    compaction_model: Option<Arc<dyn Provider>>,
    compaction_threshold: Option<f64>,
    compaction_threshold_tokens: Option<i64>,
}

impl AgentBase {
    /// The base builder — Go's `agent.New(name, instruction, baseOpts...)`
    /// without the toolset options appended after `baseOpts`.
    fn to_builder(&self) -> AgentBuilder {
        let mut b = Agent::builder(self.built_name.clone(), self.instruction.clone())
            .with_description(self.description.clone())
            .with_welcome_message(self.welcome.clone())
            .with_add_date(self.add_date)
            .with_add_environment_info(self.add_environment_info)
            .with_add_description_parameter(self.add_description_parameter)
            .with_redact_secrets(self.redact_secrets)
            .with_safety(self.safety.clone())
            .with_add_prompt_files(self.prompt_files.clone())
            .with_add_prompt_files_depth(self.prompt_files_depth)
            .with_max_iterations(self.max_iterations)
            .with_max_consecutive_tool_calls(self.max_consecutive_tool_calls)
            .with_max_old_tool_call_tokens(self.max_old_tool_call_tokens)
            .with_max_tool_result_tokens(self.max_tool_result_tokens)
            .with_num_history_items(self.num_history_items)
            .with_session_compaction(self.session_compaction)
            .with_commands(self.commands.clone())
            .with_structured_output(self.structured_output.clone());
        if let Some(hooks) = &self.hooks {
            b = b.with_hooks(hooks.clone());
        }
        b = b.with_evaluators(self.evaluators.clone());
        b = b.with_stream_idle_timeout(self.stream_idle_timeout);
        if let Some(cache) = &self.cache {
            b = b.with_cache(Some(cache.clone()));
        }
        if let Some(harness) = &self.harness {
            b = b.with_harness(Some(harness.clone()));
        }
        for m in &self.models {
            b = b.with_model(m.clone());
        }
        if !self.fallback_models.is_empty() {
            for m in &self.fallback_models {
                b = b.with_fallback_model(m.clone());
            }
            b = b
                .with_fallback_retries(self.fallback_retries)
                .with_fallback_cooldown(self.fallback_cooldown);
        }
        if let Some(m) = &self.title_model {
            b = b.with_title_model(m.clone());
        }
        if let Some(m) = &self.compaction_model {
            b = b.with_compaction_model(m.clone());
        }
        match (self.compaction_threshold, self.compaction_threshold_tokens) {
            (_, Some(tokens)) => b = b.with_compaction_threshold_tokens(tokens),
            (Some(fraction), None) => b = b.with_compaction_threshold(fraction),
            (None, None) => {}
        }
        b
    }
}

/// Go `agentToolOptions` (:886): the single tool-option assembly shared by
/// the main path (`requireTools=false`) and the working-dir factory
/// (`requireTools=true`, warnings become an error). Wraps the toolset
/// registry in a [`DisposalRegistry`] so every created toolset keeps a
/// canonical [`StartableToolSet`] owner for rollback and final cleanup, and
/// on any error disposes the created tools (Go's defer, :891-895).
// 9 parameters mirror Go's `agentToolOptions` signature (teamloader.go:876),
// the same documented-allow pattern `get_models_for_agent` uses.
/// [`agent_tool_options`]'s inner result: created toolsets + warnings,
/// before the canonical owners are attached.
type ToolsAndWarnings = anyhow::Result<(Vec<Arc<dyn ToolSet>>, Vec<String>)>;

#[allow(clippy::too_many_arguments)]
async fn agent_tool_options(
    ctx: &Context,
    cfg: &Config,
    agent_cfg: &AgentConfig,
    parent_dir: &str,
    run_config: &RuntimeConfig,
    config_name: &str,
    load_opts: &LoadOptions,
    expander: &dyn Expander,
    require_tools: bool,
) -> anyhow::Result<(
    Vec<Arc<dyn ToolSet>>,
    Vec<Arc<StartableToolSet>>,
    Vec<String>,
)> {
    let Some(inner) = load_opts.toolset_registry.clone() else {
        // Go's `Load` always installs a registry; the ruagent builder can
        // leave it `None` via `Default`, and get_tools_for_agent reports
        // that instead of panicking like Go's nil dereference.
        let (tool_sets, warnings) = get_tools_for_agent(
            ctx,
            agent_cfg,
            parent_dir,
            run_config,
            config_name,
            load_opts,
            expander,
        )
        .await?;
        return Ok((tool_sets, Vec::new(), warnings));
    };

    // Go :887-890: `localOpts` with the disposal-wrapped registry.
    let registry = DisposalRegistry::new(inner);
    let mut local_opts = load_opts.clone();
    local_opts.toolset_registry = Some(registry.clone());

    // Go's defer (:891-895): every error path below disposes the created
    // tools before the error leaves the function.
    let outcome: ToolsAndWarnings = async {
        let (mut agent_tools, mut warnings) = get_tools_for_agent(
            ctx,
            agent_cfg,
            parent_dir,
            run_config,
            config_name,
            &local_opts,
            expander,
        )
        .await?;

        if require_tools && !warnings.is_empty() {
            bail!("workspace tool creation failed: {}", warnings.join("; "));
        }

        // Go :911-940: the skills half. Build the skills toolset from the
        // agent's configured sources plus inline definitions, then resolve
        // each fork skill's assistive toolsets from the top-level
        // `toolsets` section.
        let mut skill_set: Option<Arc<SkillsToolSet>> = None;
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
            if require_tools && !skill_warnings.is_empty() {
                bail!(
                    "workspace skill loading failed: {}",
                    skill_warnings.join("; ")
                );
            }
            warnings.extend(skill_warnings);
            let loaded = filter_skills_by_name(&loaded, &agent_cfg.skills.include);
            // Inline skills are defined in the agent config itself; they
            // are always exposed and never subject to the include filter.
            let loaded =
                override_with_inline_skills(loaded, inline_skills(&agent_cfg.skills.inline));
            if !loaded.is_empty() {
                let (fork_tool_sets, fork_warnings) = fork_skill_tool_sets(
                    ctx,
                    cfg,
                    agent_cfg,
                    &loaded,
                    parent_dir,
                    run_config,
                    config_name,
                    &local_opts,
                    expander,
                )
                .await?;
                if require_tools && !fork_warnings.is_empty() {
                    bail!(
                        "workspace fork tool creation failed: {}",
                        fork_warnings.join("; ")
                    );
                }
                warnings.extend(fork_warnings);
                let set = SkillsToolSet::new(loaded, run_config.working_dir.clone());
                if !fork_tool_sets.is_empty() {
                    set.set_fork_tool_sets(fork_tool_sets);
                }
                // Go appends the raw toolset and `WithToolSets` wraps every
                // entry in a StartableToolSet; ruagent's builder does not
                // wrap, so wrap here. The registry-created toolsets are
                // already wrapped by the disposal registry.
                agent_tools.push(StartableToolSet::new(set.clone(), StartableOpts::default())
                    as Arc<dyn ToolSet>);
                skill_set = Some(set);
            }
        }

        // Go :942-951: MCP toolsets that serve skills feed the skills
        // toolset, created empty when the agent declared none.
        if SKILL_LOADING_ENABLED && ruagent_platform::userconfig::get().mcp_skills_enabled() {
            let providers: Vec<Arc<dyn McpSkillProvider>> = agent_tools
                .iter()
                .flat_map(ruagent_tools::graph::find_all::<dyn McpSkillProvider>)
                .collect();
            if !providers.is_empty() {
                let set = match skill_set {
                    Some(set) => set,
                    None => {
                        let set = SkillsToolSet::new(Vec::new(), run_config.working_dir.clone());
                        agent_tools
                            .push(StartableToolSet::new(set.clone(), StartableOpts::default())
                                as Arc<dyn ToolSet>);
                        set
                    }
                };
                set.set_mcp_providers(providers);
            }
        }

        Ok((agent_tools, warnings))
    }
    .await;

    match outcome {
        Ok((agent_tools, warnings)) => {
            // Go :957: `WithToolSets(agentTools...)` +
            // `WithOwnedToolSets(registry.created...)` — the canonical
            // owners ride along even when a composite wrapper hides them.
            Ok((agent_tools, registry.created(), warnings))
        }
        Err(err) => {
            let mut causes: Vec<Error> = vec![err.into()];
            if let Err(cleanup) = dispose_created_tools(ctx, &registry.created()).await {
                causes.push(cleanup);
            }
            Err(anyhow::Error::new(
                ruagent_tools::errors::join(causes).expect("causes is non-empty"),
            ))
        }
    }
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
        agents.push(visit(
            &a.name,
            &by_name,
            &mut builders,
            &mut built,
            external,
            &mut stack,
        )?);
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

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "load_harness_tests.rs"]
mod harness_tests;
#[cfg(test)]
#[path = "load_evaluators_tests.rs"]
mod load_evaluators_tests;
#[cfg(test)]
#[path = "load_external_tests.rs"]
mod load_external_tests;
#[cfg(test)]
#[path = "load_skills_tests.rs"]
mod load_skills_tests;
#[cfg(test)]
#[path = "load_strict_tests.rs"]
mod load_strict_tests;
#[cfg(test)]
#[path = "load_model_resolution_tests.rs"]
mod load_model_resolution_tests;
