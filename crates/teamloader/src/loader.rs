//! Pure helpers ported from docker-agent `pkg/teamloader/teamloader.go` that
//! do not depend on the blocked `Load` pipeline APIs, plus the `loadOptions`
//! seam the full pipeline will build on.
//!
//! | Go | Rust |
//! |---|---|
//! | `compactionThresholdForAgent` (:876) | [`compaction_threshold_for_agent`] |
//! | `configUsesCatalogRefs` (:1216) | [`config_uses_catalog_refs`] |
//! | `configNameFromSource` (:1240) | [`config_name_from_source`] |
//! | `loadOptions` (:46) + `With*` opts + `WithExpander` | [`LoadOptions`] + `with_*` builders |
//! | `inheritOptions` (:1363) | [`inherit_options`] |
//! | `LoadResult` (:208) | [`LoadResult`] |
//! | `LoadWithConfig` front half (:271-379) | [`prepare_config`] + [`PreparedConfig`] |
//! | `getToolsForAgent` (:960), `wrapToolset` (:1158), `withToon` (:1175) | [`get_tools_for_agent`], `wrap_toolset`, `apply_toon`, [`AppFilters`] |
//! | `inlineSkills` (:1058), `overrideWithInlineSkills` (:1083), `forkSkillToolSets` (:1104), `filterSkillsByName` (:1189) | [`inline_skills`], [`override_with_inline_skills`], [`fork_skill_tool_sets`], [`filter_skills_by_name`] |
//! | `checkResolvedModels` (strict.go:17) | [`check_resolved_models`] |
//! | `disposalRegistry` (:1399) + `disposeCreatedTools` (:1415) | [`DisposalRegistry`], [`dispose_created_tools`] |
//! | `externalDepthKey`/`maxExternalDepth` (:1315, :1384), `externalDepthFromContext` (:1386), `contextWithExternalDepth` (:1393) | `ExternalDepth`, `MAX_EXTERNAL_DEPTH`, `external_depth_from_context`, `context_with_external_depth` |
//!
//! The full `Load` / `LoadWithConfig` pipeline stays blocked on the sibling
//! crates listed in `docs/port/teamloader.md`; these are the portable parts
//! of `teamloader.go`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use sha2::{Digest, Sha256};

use ruagent_config::latest::{
    parse_model_ref, AgentConfig, BudgetConfig, Config, InlineSkill, ModelConfig,
    ProviderConfig, Toolset,
};
use ruagent_config::versions::VersionRegistrar;
use ruagent_configload::config::effective::{
    effective_compaction_model_ref, effective_title_model_ref,
};
use ruagent_configload::config::requirements::{requires, Feature, Requirements};
use ruagent_configload::config::{
    apply_model_override_policy, apply_model_overrides, check_required_env_vars,
    load as load_config, merge_agent_hooks, merge_global_providers, merge_hooks,
    prefer_local_dmr_models, resolve_first_available_models, resolve_model_aliases,
    validate_context_window_caps, validate_context_windows, DmrModelLister, DynSource,
    LoadOptions as ConfigLoadOptions, RuntimeConfig,
};
use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Result};
use ruagent_tools::disposal::dispose;
use ruagent_tools::errors::deadline_exceeded;
use ruagent_model::provider::defaults::resolve_type;
use ruagent_model::provider::factory::Registry;
use ruagent_model::provider::options::Opt as ModelOpt;
use ruagent_model::provider::{options, ModelProvider};
use ruagent_platform::environment::{DynProvider, Provider};
use ruagent_platform::modelsdev::{new_id, Store};
use ruagent_runtime::team::Team;
use ruagent_tools::capabilities::{Mergeable, MergeSibling};
use ruagent_tools::graph;
use ruagent_tools::skills::Skill;
use ruagent_tools::startable::{StartableOpts, StartableToolSet};

use crate::expander::{Expander, EnvExpander};
use crate::filter::{with_no_tools_filter, with_tools_exclude_filter, with_tools_filter};
use crate::instructions::with_instructions;
use crate::model_override::with_model_override;
use crate::readonly::with_read_only_filter;
use crate::registry::{new_default_toolset_registry, ToolsetRegistry};
use crate::skill_loading::SKILL_LOADING_ENABLED;

/// Port of `filepath.Base` (teamloader.go:1241): the last path element, with
/// trailing separators stripped. `""` → `"."`, an all-separator path → `"/"`.
fn go_base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        // The path was nothing but separators ("/", "//", …).
        return "/".to_string();
    }
    match trimmed.rfind('/') {
        Some(idx) => trimmed[idx + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

/// Port of `filepath.Ext` (teamloader.go:1242): the suffix from the final dot,
/// stopping at a path separator. `""` and `"config"` have no extension; a
/// leading dot counts (`"."` → `"."`, `".gitignore"` → `".gitignore"`).
fn go_ext(base: &str) -> &str {
    for (idx, ch) in base.char_indices().rev() {
        match ch {
            '/' => break,
            '.' => return &base[idx..],
            _ => {}
        }
    }
    ""
}

/// Lowercase hex of the first four digest bytes — Go's `hex.EncodeToString(h[:4])`.
fn hex4(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Port of `configNameFromSource` (teamloader.go:1240).
///
/// The result is `"<basename>-<hash>"` where basename comes from the file name
/// (e.g. `"memory_agent"` from `"/path/to/memory_agent.yaml"`) and hash is a
/// short SHA-256 of the full source name, so identically named configs in
/// different directories do not collide. A basename of `""`, `"."` or `".."`
/// becomes `"default"`.
pub fn config_name_from_source(source_name: &str) -> String {
    let mut base = go_base(source_name);
    let ext_len = go_ext(&base).len();
    if ext_len > 0 {
        base.truncate(base.len() - ext_len);
    }
    if base.is_empty() || base == "." || base == ".." {
        base = "default".to_string();
    }
    let digest = Sha256::digest(source_name.as_bytes());
    format!("{base}-{}", hex4(&digest[..4]))
}

/// Port of `configUsesCatalogRefs` (teamloader.go:1216). Reports whether any
/// toolset in the config references an MCP catalog server (`ref: docker:…`),
/// i.e. whether loading the team will need the MCP catalog. A `None` config
/// (Go's nil `*latest.Config`) reports false.
pub fn config_uses_catalog_refs(cfg: Option<&Config>) -> bool {
    let Some(cfg) = cfg else {
        return false;
    };
    for agent in cfg.agents.0.iter() {
        if agent.toolsets.iter().any(|ts| !ts.r#ref.is_empty()) {
            return true;
        }
    }
    cfg.toolsets.values().any(|ts| !ts.r#ref.is_empty())
}

/// Port of `compactionThresholdForAgent` (teamloader.go:876). Returns
/// `(None, None)` when neither the agent nor its models set a threshold (the
/// compaction package default then applies). The threshold of the first of
/// the agent's configured models (comma-separated `model` list) that sets
/// either `compaction_threshold` or `compaction_threshold_tokens` wins — as
/// the model's own `(threshold, tokens)` pair; the agent-level values are the
/// fallback.
pub fn compaction_threshold_for_agent(
    cfg: &Config,
    agent: &AgentConfig,
) -> (Option<f64>, Option<i64>) {
    for name in agent.model.split(',') {
        let Some(model_cfg) = cfg.models.get(name) else {
            continue;
        };
        if model_cfg.compaction_threshold.is_some()
            || model_cfg.compaction_threshold_tokens.is_some()
        {
            return (
                model_cfg.compaction_threshold,
                model_cfg.compaction_threshold_tokens,
            );
        }
    }
    (agent.compaction_threshold, agent.compaction_threshold_tokens)
}

// ---- loadOptions seam (teamloader.go:46-204, expander.go:29) ---------------

/// Go `SourceResolver` (teamloader.go:139): turns an external agent reference
/// (OCI reference or URL) into a source. The full-featured implementation is
/// `pkg/config/sources.Resolve`; teamloader deliberately has no default so
/// embedders only link the source types they use.
pub type SourceResolver =
    Arc<dyn Fn(&str, Arc<dyn Provider>) -> Result<DynSource> + Send + Sync>;

/// Go `loadOptions.newExpander` factory (`func(environment.Provider)
/// Expander`, set by `WithExpander` in expander.go:29). Deviation: Go's
/// `Expander` methods are synchronous; ruagent's are async, but construction
/// stays synchronous like [`EnvExpander::new`].
pub type ExpanderFactory =
    Arc<dyn Fn(Arc<dyn Provider>) -> Box<dyn Expander> + Send + Sync>;

/// Go `WithCodeMode` wrap (teamloader.go:156): applied to an agent's
/// toolsets so the model calls them from a single JavaScript tool. Pass
/// `codemode.Wrap` from `pkg/tools/codemode`. Without it, configs asking for
/// code mode fail to load.
pub type CodeModeWrap =
    Arc<dyn Fn(Vec<Arc<dyn ToolSet>>) -> Arc<dyn ToolSet> + Send + Sync>;

/// Go `WithToon` wrap (teamloader.go:166): re-encodes matching tools' JSON
/// output in the compact TOON format. Pass `toon.Wrap` from `pkg/tools/toon`.
/// Without it, configs using `toon` fail to load.
pub type ToonWrap =
    Arc<dyn Fn(Arc<dyn ToolSet>, &str) -> Arc<dyn ToolSet> + Send + Sync>;

/// Go `DeferredToolSet` (teamloader.go:175): collects tools declared with
/// `defer` so the model discovers and activates them on demand.
pub trait DeferredToolSet: ToolSet {
    /// Go `AddSource`.
    fn add_source(&self, toolset: Arc<dyn ToolSet>, defer_all: bool, tool_names: Vec<String>);

    /// Go `HasSources`.
    fn has_sources(&self) -> bool;
}

/// Go `WithDeferredTools` factory (teamloader.go:183): constructs the
/// deferred-toolset collector for one load.
///
/// Deviation: Go's factory returns the `DeferredToolSet` interface value
/// directly; ruagent's returns `Arc<dyn DeferredToolSet>` so
/// [`get_tools_for_agent`] can append the collector to its
/// `Arc<dyn ToolSet>` list via trait upcasting — a `Box<dyn _>` cannot join
/// that list.
pub type DeferredFactory = Arc<dyn Fn() -> Arc<dyn DeferredToolSet> + Send + Sync>;

/// Port of Go `loadOptions` (teamloader.go:46).
///
/// Deviation: Go uses functional options (`Opt func(*loadOptions) error`);
/// this port uses a struct with `with_*` builder methods (the established
/// ruagent port pattern). Fields are crate-private, mirroring Go's unexported
/// struct — only the `With*` equivalents touch them.
#[derive(Default)]
pub struct LoadOptions {
    pub(crate) working_dir: Option<String>,
    pub(crate) model_overrides: Vec<String>,
    pub(crate) prompt_files: Vec<String>,
    pub(crate) toolset_registry: Option<Arc<dyn ToolsetRegistry>>,
    pub(crate) provider_registry: Option<Arc<Registry>>,
    pub(crate) source_resolver: Option<SourceResolver>,
    pub(crate) config_versions: Option<VersionRegistrar>,
    pub(crate) new_expander: Option<ExpanderFactory>,
    pub(crate) code_mode: Option<CodeModeWrap>,
    pub(crate) toon: Option<ToonWrap>,
    pub(crate) new_deferred: Option<DeferredFactory>,
    /// Go `modelOpts []options.Opt`. ruagent's `ModelOpt` is already an
    /// `Option`; `None` entries are filtered when the pipeline applies them.
    pub(crate) model_opts: Vec<ModelOpt>,
    pub(crate) strict: bool,
    pub(crate) features: Vec<Feature>,
    /// Internal per-load rename for the external-agent path only: build the
    /// team's default agent (Go `Team.DefaultAgent`, team.go:116) under this
    /// name instead of the configured one. Go applies the equivalent rename
    /// after the load (`agent.WithName` in `resolveAgentRefs`,
    /// teamloader.go:1300); Rust agents are immutable, so it happens at
    /// build time. Set only by `external.rs::load_external_agent`; never
    /// inherited (see [`inherit_options`]).
    pub(crate) rename_default_agent: Option<String>,
}

impl LoadOptions {
    /// The composition point of Go `Load` (teamloader.go:271-280): a zero
    /// `loadOptions` plus the three defaults `Load` sets before applying the
    /// caller's options — the default toolset registry, an empty provider
    /// registry, and the env expander factory.
    pub fn new() -> Self {
        Self {
            working_dir: None,
            model_overrides: Vec::new(),
            prompt_files: Vec::new(),
            toolset_registry: Some(new_default_toolset_registry()),
            provider_registry: Some(Registry::empty()),
            source_resolver: None,
            config_versions: None,
            new_expander: Some(Arc::new(|env| {
                Box::new(EnvExpander::new(env)) as Box<dyn Expander>
            })),
            code_mode: None,
            toon: None,
            new_deferred: None,
            model_opts: Vec::new(),
            strict: false,
            features: Vec::new(),
            rename_default_agent: None,
        }
    }

    /// Go `WithWorkingDir` (teamloader.go:68): overrides the working
    /// directory toolsets are built with. Callers that share one
    /// [`RuntimeConfig`] across sessions use it to root each session's shell,
    /// filesystem and git tools in that session's directory.
    pub fn with_working_dir(mut self, dir: impl Into<String>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    /// Go `WithModelOverrides` (:75): replaces the list (applied before
    /// required-env-var checks).
    pub fn with_model_overrides(mut self, overrides: Vec<String>) -> Self {
        self.model_overrides = overrides;
        self
    }

    /// Go `WithPromptFiles` (:84): adds additional prompt files to all
    /// agents; merged with any prompt files defined in the agent config.
    /// Replaces the list.
    pub fn with_prompt_files(mut self, files: Vec<String>) -> Self {
        self.prompt_files = files;
        self
    }

    /// Go `WithToolsetRegistry` (:92): a custom toolset registry instead of
    /// the default.
    pub fn with_toolset_registry(mut self, registry: Arc<dyn ToolsetRegistry>) -> Self {
        self.toolset_registry = Some(registry);
        self
    }

    /// Go `WithProviderRegistry` (:100): a custom model provider registry.
    /// `None` keeps the default (empty) registry — Go's `if registry != nil`
    /// check.
    pub fn with_provider_registry(mut self, registry: Option<Arc<Registry>>) -> Self {
        self.provider_registry = registry.or(self.provider_registry);
        self
    }

    /// Go `WithSourceResolver` (:145): enables `sub_agents`, `handoffs` and
    /// `force_handoff` entries that reference agents outside the config
    /// (OCI references, URLs). Without it such references fail to load.
    pub fn with_source_resolver(mut self, resolver: SourceResolver) -> Self {
        self.source_resolver = Some(resolver);
        self
    }

    /// Go `WithConfigVersions` (:112): enables additional config versions
    /// for this load and its external agents. The last option wins; `None`
    /// restores the latest-only default.
    pub fn with_config_versions(mut self, register: Option<VersionRegistrar>) -> Self {
        self.config_versions = register;
        self
    }

    /// Go `WithExpander` (expander.go:29): replaces the expander factory
    /// (the default builds an [`EnvExpander`]).
    pub fn with_expander(mut self, factory: ExpanderFactory) -> Self {
        self.new_expander = Some(factory);
        self
    }

    /// Go `WithCodeMode` (:156): enables `code_mode_tools` (and
    /// `RuntimeConfig.GlobalCodeMode`).
    pub fn with_code_mode(mut self, wrap: CodeModeWrap) -> Self {
        self.code_mode = Some(wrap);
        self
    }

    /// Go `WithToon` (:166): enables the `toon` toolset field.
    pub fn with_toon(mut self, wrap: ToonWrap) -> Self {
        self.toon = Some(wrap);
        self
    }

    /// Go `WithDeferredTools` (:183): enables the `defer` toolset field.
    pub fn with_deferred_tools(mut self, new_deferred: DeferredFactory) -> Self {
        self.new_deferred = Some(new_deferred);
        self
    }

    /// Go `WithModelOptions` (:129): appends caller-supplied options to
    /// every model client this load constructs — primary, fallback, title,
    /// compaction models, evaluators, and models built while loading external
    /// sub-agents. Appended after teamloader's own built-in opts, so they
    /// take precedence for any option both sides set.
    pub fn with_model_options(mut self, opts: impl IntoIterator<Item = ModelOpt>) -> Self {
        self.model_opts.extend(opts);
        self
    }

    /// Go `WithStrict` (:198): rejects configs that rely on anything the
    /// application did not enable — a model provider missing from the
    /// provider registry, a toolset type missing from the toolset registry,
    /// or a [`Feature`] not listed here. Features accumulate across calls.
    pub fn with_strict(mut self, features: impl IntoIterator<Item = Feature>) -> Self {
        self.strict = true;
        self.features.extend(features);
        self
    }
}

/// Port of Go `inheritOptions` (teamloader.go:1363): what an external agent's
/// load inherits from the parent — registries, resolvers, factories, model
/// options, strict mode and features. The caller's working directory, model
/// overrides and prompt files are deliberately *not* inherited.
///
/// `rename_default_agent` is also not inherited: each external agent is
/// renamed to its own reference's parsed name, set fresh by
/// `external.rs::load_external_agent` on every recursive load.
pub(crate) fn inherit_options(parent: &LoadOptions) -> LoadOptions {
    LoadOptions {
        working_dir: None,
        model_overrides: Vec::new(),
        prompt_files: Vec::new(),
        toolset_registry: parent.toolset_registry.clone(),
        provider_registry: parent.provider_registry.clone(),
        source_resolver: parent.source_resolver.clone(),
        config_versions: parent.config_versions,
        new_expander: parent.new_expander.clone(),
        code_mode: parent.code_mode.clone(),
        toon: parent.toon.clone(),
        new_deferred: parent.new_deferred.clone(),
        model_opts: parent.model_opts.clone(),
        strict: parent.strict,
        features: parent.features.clone(),
        rename_default_agent: None,
    }
}

/// Port of Go `LoadResult` (teamloader.go:208): the loaded team plus the
/// configuration needed for runtime model switching.
pub struct LoadResult {
    /// Go `Team *team.Team`. `None` until the `Load` pipeline constructs the
    /// team (blocked on sibling crates — see `docs/port/teamloader.md`).
    pub team: Option<Arc<Team>>,
    pub models: BTreeMap<String, ModelConfig>,
    pub providers: BTreeMap<String, ProviderConfig>,
    /// Go `ProviderRegistry`: the registry used to instantiate model
    /// providers for this load (always set in Go; defaults to empty).
    pub provider_registry: Arc<Registry>,
    /// Go `AgentDefaultModels`: agent names to their configured default
    /// model references.
    pub agent_default_models: BTreeMap<String, String>,
    /// Go `Budget`: the manifest's run-wide budget, or `None` when the
    /// manifest sets no run-wide ceiling. Per-run rather than per-agent.
    pub budget: Option<BudgetConfig>,
    /// Go `Budgets`/`AgentBudgets`: the manifest's named budget definitions
    /// and the budget names each agent declared. A name referenced by
    /// several agents is one shared pot.
    pub budgets: BTreeMap<String, BudgetConfig>,
    pub agent_budgets: BTreeMap<String, Vec<String>>,
    /// Go `EncryptedConfig`: the encrypted agent config in effect for this
    /// load — either the explicit `--encrypted-config` / env value, or the
    /// one captured from the `X-Cagent-Encrypted-Config` response header
    /// when the agent YAML was fetched from a trusted Docker URL. Empty when
    /// neither applies.
    pub encrypted_config: String,
}

// ---- prepare_config: LoadWithConfig front half (teamloader.go:271-379) -----

/// Everything the blocked-back half of Go `LoadWithConfig` (teamloader.go:384+)
/// consumes: the merged+overridden manifest, the per-load runtime config, the
/// env provider, the models.dev store, and the snapshot of `first_available`
/// selectors taken before model resolution rewrites them in place.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// lands (see `docs/port/teamloader.md`).
#[allow(dead_code)]
pub(crate) struct PreparedConfig {
    /// Go `cfg` after `MergeGlobalProviders`, `MergeAgentHooks` and
    /// `ApplyModelOverrides` — the post-:379 resolution steps mutate it.
    pub(crate) cfg: Config,
    /// The caller's config cloned (:285), with the working-dir override and
    /// any adopted encrypted config applied.
    pub(crate) run_config: RuntimeConfig,
    /// Go `env := runConfig.EnvProvider()` (:370).
    pub(crate) env: DynProvider,
    /// Go `modelsStore` (:331): `None` when the store failed to create
    /// (logged at debug level, like Go's `slog.DebugContext`).
    pub(crate) models_store: Option<Arc<Store>>,
    /// Go `firstAvailableSelectors` (:373-379): model names whose config is a
    /// `first_available` selector, snapshotted before resolution rewrites
    /// them, so DMR-local models can be preferred for fallback selectors.
    pub(crate) first_available_selectors: BTreeSet<String>,
}

/// Port of Go `LoadWithConfig` (teamloader.go:245) front half — :271-379:
/// clone the runtime config, apply the working-dir override, load the agent
/// YAML, adopt an encrypted config from the source, merge user-level
/// providers and hooks, validate evaluators/hooks, create the models.dev
/// store, apply model overrides, run the strict-mode audit, snapshot the
/// `first_available` selectors.
///
/// Continues in [`resolve_models`] (teamloader.go:381-421, the model
/// resolution stage), staged alongside it until the `Load` body lands.
/// Deviations: Go's otel span attributes (:305-310) are skipped, and the
/// `gateway.Prefetch` kick-off (:364-366) is deferred — it is a latency-only
/// optimization whose consumer (toolset creation) lives in the blocked-back
/// half.
#[allow(dead_code)]
pub(crate) async fn prepare_config(
    ctx: &Context,
    agent_source: &DynSource,
    run_config: &RuntimeConfig,
    load_opts: &LoadOptions,
) -> anyhow::Result<PreparedConfig> {
    // Loading resolves per-load state into RuntimeConfig for toolset creators.
    // Keep it isolated from the caller so concurrent loads can safely share a
    // RuntimeConfig.
    let mut run_config = run_config.clone_config();
    if let Some(dir) = &load_opts.working_dir {
        if !dir.is_empty() {
            run_config.config.working_dir = dir.clone();
        }
    }

    // Load the agent's configuration
    let mut cfg = load_config(
        ctx,
        agent_source.as_ref(),
        ConfigLoadOptions::new()
            .with_flavors(run_config.config.flavors.clone())
            .with_versions(load_opts.config_versions),
    )
    .await
    .map_err(|e| anyhow::anyhow!(e))?;

    // When the agent YAML was fetched from a trusted Docker URL that returned
    // the encrypted config in a response header, adopt it so it is forwarded
    // to the Docker models gateway on model requests. An explicit
    // --encrypted-config (or its env var) always wins.
    if run_config.config.encrypted_config.is_empty() {
        if let Some(ecs) = agent_source.as_encrypted_config_source() {
            let enc = ecs.encrypted_config();
            if !enc.is_empty() {
                run_config.config.encrypted_config = enc;
            }
        }
    }

    // Merge user-level provider definitions (seeded into the runtime config
    // from the user config file) so custom providers registered via
    // `docker agent setup` resolve in every run, including inline
    // `--model myprovider/mymodel` overrides. Agent-file definitions win.
    let no_providers = BTreeMap::new();
    merge_global_providers(
        &mut cfg,
        run_config
            .config
            .providers
            .as_ref()
            .unwrap_or(&no_providers),
    );
    merge_agent_hooks(
        &mut cfg,
        merge_hooks(
            run_config.config.global_hooks.as_ref(),
            run_config.cli_hooks().as_ref(),
        )
        .as_ref(),
    );
    cfg.validate_evaluators()
        .map_err(|e| anyhow::anyhow!(e))?;
    for a in cfg.agents.iter() {
        // Go calls `a.Hooks.Validate()` unconditionally; a nil receiver's
        // `Events()` is empty, so skipping `None` is equivalent.
        if let Some(hooks) = a.hooks.as_ref() {
            if let Err(e) = hooks.validate() {
                return Err(anyhow::anyhow!("agents.{}: {e}", a.name));
            }
        }
    }

    // Resolve model aliases (e.g., "claude-haiku-4-5" ->
    // "claude-haiku-4-5-20251001") with the models.dev store.
    let models_store = match run_config.models_dev_store() {
        Ok(store) => Some(store),
        Err(e) => {
            tracing::debug!(error = %e, "Failed to create modelsdev store for alias resolution");
            None
        }
    };

    // Apply model overrides from CLI flags before checking required env vars
    apply_model_overrides(&mut cfg, &load_opts.model_overrides)
        .map_err(|e| anyhow::anyhow!(e))?;

    // Strict mode audits the config before anything reaches the network or
    // the environment, so an unsupported provider is reported as such rather
    // than as a missing credential. Models whose provider depends on the
    // environment (first_available, auto) are checked once resolved below.
    if load_opts.strict {
        let provider_registry = load_opts
            .provider_registry
            .clone()
            .unwrap_or_else(Registry::empty);
        let toolset_registry = load_opts
            .toolset_registry
            .clone()
            .unwrap_or_else(new_default_toolset_registry);
        requires(&cfg)
            .check(
                |name| provider_registry.has(name),
                |name| toolset_registry.has(name),
                &load_opts.features,
            )
            .map_err(|e| anyhow::anyhow!(e))?;
    }
    if !SKILL_LOADING_ENABLED {
        for a in cfg.agents.iter() {
            if a.skills.enabled() {
                return Err(anyhow::anyhow!(
                    "agents.{}.skills: skill loading is not available in this build",
                    a.name
                ));
            }
        }
    }

    // Go kicks off `gateway.Prefetch(ctx)` here when the config uses catalog
    // refs (:364-366) — deferred, see the doc comment above.

    // Early check for required env vars before loading models and tools.
    let env = run_config.env_provider();

    // Snapshot which models are `first_available` selectors before resolution
    // rewrites them in place, so we can prefer locally-available DMR models
    // for any selector that falls back to Docker Model Runner.
    let mut first_available_selectors = BTreeSet::new();
    for (name, m) in &cfg.models {
        if m.is_first_available() {
            first_available_selectors.insert(name.clone());
        }
    }

    Ok(PreparedConfig {
        cfg,
        run_config,
        env,
        models_store,
        first_available_selectors,
    })
}

// ---- resolve_models (teamloader.go:381-421, the model-resolution stage) ----

/// Port of Go `LoadWithConfig`'s model-resolution stage
/// (teamloader.go:381-421): resolve `first_available` selectors into concrete
/// definitions (:384), prefer already-pulled DMR models for fallback
/// selectors (:393), resolve model aliases (:395-397), validate context
/// windows and caps (:398-403), assemble the evaluator opts (:405-409),
/// check required env vars (:410) and run the strict resolved-model check
/// (:417-421).
///
/// Returns Go's `dmrFallbackSelectors` (:393) — the selector names with no
/// usable local DMR model — consumed later by `getModelsForAgent` (:510,
/// :760), which is not ported yet.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it (see `docs/port/teamloader.md`). Deviations:
/// - Go hardcodes `dmrmodels.ListModels` at :393 and inside the `autoModel`
///   seam (:413-415); here the lister arrives as
///   `Option<&dyn DmrModelLister>` (`None` = side-effect-free, per
///   configload's injection contract). When the `Load` body lands, its call
///   site passes an adapter over
///   `ruagent_model::provider::dmr::dmrmodels::list_models`.
/// - Go's `autoModel` is a `sync.OnceValue` lazily wrapping
///   `config.AutoModelConfig`; the seam stays a plain injected closure (as
///   in `check_resolved_models`) until the call site wires it.
/// - Go's `map[string]bool` selector snapshot is held as a `BTreeSet`
///   ([`PreparedConfig`]); it is re-mapped for `check_resolved_models`'
///   committed signature.
#[allow(dead_code)]
pub(crate) async fn resolve_models(
    ctx: &Context,
    prepared: &mut PreparedConfig,
    load_opts: &LoadOptions,
    auto_model: &dyn Fn() -> ModelConfig,
    dmr_lister: Option<&dyn DmrModelLister>,
) -> anyhow::Result<BTreeSet<String>> {
    // Resolve `first_available` model selectors into concrete provider/model
    // definitions now that the environment is available, so the rest of the
    // pipeline sees regular model definitions.
    resolve_first_available_models(
        ctx,
        &mut prepared.cfg,
        &prepared.run_config.config.models_gateway,
        &prepared.env,
        &load_opts.model_opts,
    )
    .await
    .map_err(|e| anyhow::anyhow!(e))?;

    // For selectors that fell back to Docker Model Runner, prefer a model the
    // user already pulled over forcing an on-demand pull of the default.
    let dmr_fallback_selectors = prefer_local_dmr_models(
        ctx,
        &mut prepared.cfg,
        &prepared.first_available_selectors,
        dmr_lister,
    )
    .await;

    if let Some(store) = prepared.models_store.as_ref() {
        resolve_model_aliases(&mut prepared.cfg, store);
    }
    validate_context_windows(&prepared.cfg).map_err(|e| anyhow::anyhow!("{e}"))?;
    validate_context_window_caps(
        ctx,
        &prepared.cfg,
        prepared.models_store.as_deref(),
        &prepared.env,
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;

    // The evaluator opts combine the runtime gateway/encrypted-config with
    // the load and runtime evaluator options (Go :405-409).
    let mut evaluator_opts = vec![
        options::with_gateway(prepared.run_config.config.models_gateway.clone()),
        options::with_encrypted_config(prepared.run_config.config.encrypted_config.clone()),
    ];
    evaluator_opts.extend_from_slice(&load_opts.model_opts);
    evaluator_opts.extend_from_slice(&prepared.run_config.config.evaluator_options);
    check_required_env_vars(
        ctx,
        &prepared.cfg,
        &prepared.run_config.config.models_gateway,
        &prepared.env,
        &evaluator_opts,
    )
    .await
    .map_err(|e| anyhow::anyhow!(e))?;

    if load_opts.strict {
        // Go reads the `firstAvailableSelectors` map directly; the snapshot
        // is held as a BTreeSet (values unused), so re-map it for the
        // check_resolved_models signature.
        let selectors: BTreeMap<String, bool> = prepared
            .first_available_selectors
            .iter()
            .map(|name| (name.clone(), true))
            .collect();
        check_resolved_models(&prepared.cfg, &selectors, load_opts, auto_model)?;
    }

    Ok(dmr_fallback_selectors)
}

// ---- getToolsForAgent / wrapToolset / withToon (teamloader.go:960, 1158, 1175) ----

/// Go's anonymous interface `interface{ SetAppFilters(names []string, readOnly bool) }`
/// that `wrapToolset` downcasts to (teamloader.go:1159-1163). In Go only the
/// MCP toolset implements it (`pkg/tools/mcp/apps.go:39`).
///
/// ruagent's MCP toolset is not ported yet, so no Rust toolset matches this
/// downcast today and the app-filter step is a faithful no-op. Placement
/// note: unlike [`Mergeable`] (which lives in `ruagent-tools`), this trait
/// lives here because the tools crate cannot depend on teamloader; when the
/// MCP toolset is ported, move the trait to a crate visible to both.
pub trait AppFilters: Send + Sync {
    /// Go `SetAppFilters`: restricts the toolset to the named tools and marks
    /// it read-only when either the toolset or the agent asks for it.
    fn set_app_filters(&self, names: &[String], read_only: bool);
}

/// Port of Go `getToolsForAgent` (teamloader.go:960): the toolsets an agent
/// declares become wrapped, merge-grouped, deferred-collected and (optionally)
/// code-mode-wrapped toolsets. Toolset instructions support `${...}`
/// JavaScript placeholders; they are expanded here using the runtime env
/// provider.
///
/// Returns the toolsets plus per-toolset creation warnings — a toolset whose
/// creator fails is skipped and the load continues (Go :975-980).
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it (see `docs/port/teamloader.md`). Deviation: Go appends
/// `transfertask.New()` / `handoff.New()` for agents with `sub_agents` /
/// `handoffs` (:1043-1048); the ruagent-tools modules for those are
/// name-constants only, so the two appends are omitted for now.
#[allow(dead_code)]
pub(crate) async fn get_tools_for_agent(
    ctx: &Context,
    agent: &AgentConfig,
    parent_dir: &str,
    run_config: &RuntimeConfig,
    config_name: &str,
    load_opts: &LoadOptions,
    expander: &dyn Expander,
) -> anyhow::Result<(Vec<Arc<dyn ToolSet>>, Vec<String>)> {
    let mut tool_sets: Vec<Arc<dyn ToolSet>> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    // Toolsets implementing Mergeable are grouped by key and
    // combined after the loop, in first-declaration order.
    let mut merge_groups: BTreeMap<String, Vec<MergeSibling>> = BTreeMap::new();
    let mut merge_order: Vec<String> = Vec::new();

    // Go's `loadOptions.toolsetRegistry` is always set by `Load`; the ruagent
    // builder only leaves it `None` via `Default`, so fail here instead of
    // panicking like a nil dereference would.
    let Some(registry) = &load_opts.toolset_registry else {
        anyhow::bail!("load options need a toolset registry (LoadOptions::with_toolset_registry)");
    };

    let mut deferred_toolset: Option<Arc<dyn DeferredToolSet>> = None;

    for toolset in &agent.toolsets {
        let tool = match registry
            .create_tool(ctx, toolset, parent_dir, run_config, config_name)
            .await
        {
            Ok(tool) => tool,
            // Collect error but continue loading other toolsets
            Err(err) => {
                tracing::warn!(
                    toolset_type = %toolset.r#type,
                    toolset_ref = %toolset.r#ref,
                    command = %toolset.command,
                    error = %err,
                    "Toolset configuration failed; skipping"
                );
                warnings.push(format!("toolset {} failed: {err}", toolset.r#type));
                continue;
            }
        };

        let mut wrapped =
            wrap_toolset(load_opts, ctx, tool.clone(), toolset, agent.read_only, expander).await?;

        // Handle deferred tools
        if !toolset.defer.is_empty() {
            let Some(new_deferred) = &load_opts.new_deferred else {
                anyhow::bail!(
                    "toolset defer needs LoadOptions::with_deferred_tools (e.g. deferred.New from pkg/tools/builtin/deferred)"
                );
            };
            if deferred_toolset.is_none() {
                deferred_toolset = Some(new_deferred());
            }
            let deferred = deferred_toolset
                .as_ref()
                .expect("deferred toolset created just above");
            deferred.add_source(
                wrapped.clone(),
                toolset.defer.defer_all,
                toolset.defer.tools.clone(),
            );
            wrapped = if toolset.defer.defer_all {
                with_no_tools_filter(wrapped)
            } else {
                let excluded: Vec<&str> =
                    toolset.defer.tools.iter().map(String::as_str).collect();
                with_tools_exclude_filter(wrapped, &excluded)
            };
        }

        if let Some(m) = graph::as_::<dyn Mergeable>(&tool) {
            let key = m.merge_key();
            if !merge_groups.contains_key(&key) {
                merge_order.push(key.clone());
            }
            merge_groups.entry(key).or_default().push(MergeSibling {
                raw: tool.clone(),
                wrapped,
            });
            continue;
        }

        tool_sets.push(wrapped);
    }

    // A single mergeable toolset is used as-is; several sharing a key are
    // combined so the model sees one set of tools instead of duplicates.
    for key in merge_order {
        let group = &merge_groups[&key];
        if group.len() == 1 {
            tool_sets.push(group[0].wrapped.clone());
            continue;
        }
        let m = graph::as_::<dyn Mergeable>(&group[0].raw)
            .expect("merge group raw implements Mergeable");
        tool_sets.push(m.merge(group.clone()));
    }

    if let Some(deferred) = &deferred_toolset {
        if deferred.has_sources() {
            // Trait upcasting: `Arc<dyn DeferredToolSet>` → `Arc<dyn ToolSet>`.
            let as_tool_set: Arc<dyn ToolSet> = deferred.clone();
            tool_sets.push(as_tool_set);
        }
    }

    // TODO(port): Go appends `transfertask.New()` when the agent declares
    // `sub_agents` and `handoff.New()` when it declares `handoffs`
    // (teamloader.go:1043-1048). The ruagent-tools `transfertask`/`handoff`
    // modules are name-constants only; re-add once those toolsets land.

    // Wrap all tools in a single Code Mode toolset.
    // This allows the agent to call multiple tools in a single response.
    // It also allows to combine the results of multiple tools in a single response.
    if agent.code_mode_tools || run_config.global_code_mode {
        let Some(wrap) = &load_opts.code_mode else {
            anyhow::bail!(
                "code_mode_tools needs LoadOptions::with_code_mode (e.g. codemode.Wrap from pkg/tools/codemode)"
            );
        };
        tool_sets = vec![wrap(tool_sets)];
    }

    Ok((tool_sets, warnings))
}

/// Port of Go `(o *loadOptions).wrapToolset` (teamloader.go:1158): applies
/// the app filters when the toolset supports them, then layers the toolset
/// config's name filter, read-only filter, expanded instruction, TOON
/// wrapper and model override — in that order.
async fn wrap_toolset(
    load_opts: &LoadOptions,
    ctx: &Context,
    inner: Arc<dyn ToolSet>,
    cfg: &Toolset,
    agent_read_only: bool,
    expander: &dyn Expander,
) -> anyhow::Result<Arc<dyn ToolSet>> {
    if let Some(apps) = graph::as_::<dyn AppFilters>(&inner) {
        apps.set_app_filters(&cfg.tools, cfg.read_only || agent_read_only);
    }
    let tool_names: Vec<&str> = cfg.tools.iter().map(String::as_str).collect();
    let wrapped = with_tools_filter(inner, &tool_names);
    let wrapped = with_read_only_filter(wrapped, cfg.read_only || agent_read_only);
    // Go passes `nil` expansion values (:1167).
    let instruction = expander.expand(ctx, &cfg.instruction, &HashMap::new()).await;
    let wrapped = with_instructions(wrapped, &instruction);
    let wrapped = apply_toon(load_opts, wrapped, &cfg.toon)?;
    Ok(with_model_override(wrapped, &cfg.model))
}

/// Port of Go `(o *loadOptions).withToon` (teamloader.go:1175): applies the
/// configured TOON wrapper when a toolset asks for it.
fn apply_toon(
    load_opts: &LoadOptions,
    inner: Arc<dyn ToolSet>,
    spec: &str,
) -> anyhow::Result<Arc<dyn ToolSet>> {
    if spec.is_empty() {
        return Ok(inner);
    }
    match &load_opts.toon {
        Some(wrap) => Ok(wrap(inner, spec)),
        None => anyhow::bail!(
            "toolset toon needs LoadOptions::with_toon (e.g. toon.Wrap from pkg/tools/toon)"
        ),
    }
}

// ---- skills helpers (teamloader.go:1058, 1083, 1104, 1189) ----------------

/// Port of Go `inlineSkills` (teamloader.go:1058): converts inline skill
/// definitions from the agent config into [`Skill`] values. Inline skills
/// have no filesystem footprint (`file_path`/`base_dir` stay empty and
/// `local` stays false). Go returns nil for empty defs; Rust returns an
/// empty vec.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it (teamloader.go:919).
#[allow(dead_code)]
pub(crate) fn inline_skills(defs: &[InlineSkill]) -> Vec<Skill> {
    defs.iter()
        .map(|d| Skill {
            name: d.name.clone(),
            description: d.description.clone(),
            inline_content: d.instructions.clone(),
            context: d.context.clone(),
            model: d.model.clone(),
            allowed_tools: d.allowed_tools.clone(),
            toolsets: d.toolsets.clone(),
            ..Default::default()
        })
        .collect()
}

/// Port of Go `overrideWithInlineSkills` (teamloader.go:1083): folds inline
/// skills into the discovered ones, letting an inline definition win over a
/// file- or URL-loaded skill of the same name: the agent config is explicit,
/// while local skills are picked up from whatever happens to sit in the
/// search paths. Appending blindly would leave the shadowed skill advertised
/// to the model — the same name listed twice, with lookups resolving to the
/// discovered one.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it (teamloader.go:919).
#[allow(dead_code)]
pub(crate) fn override_with_inline_skills(loaded: Vec<Skill>, inline: Vec<Skill>) -> Vec<Skill> {
    if inline.is_empty() {
        return loaded;
    }

    let inlined: BTreeSet<String> = inline.iter().map(|s| s.name.clone()).collect();

    let mut merged: Vec<Skill> = Vec::with_capacity(loaded.len() + inline.len());
    for s in loaded {
        if inlined.contains(&s.name) {
            tracing::warn!(
                name = %s.name,
                path = %s.file_path,
                "Inline skill overrides a discovered skill with the same name"
            );
            continue;
        }
        merged.push(s);
    }
    merged.extend(inline);
    merged
}

/// Port of Go `filterSkillsByName` (teamloader.go:1189): returns the subset
/// of skills whose Name matches one of the include filters. When include is
/// empty, skills is returned unchanged. Skills are not reordered; each
/// matching skill keeps its original position. Any include entry that does
/// not match any loaded skill is logged as a warning.
///
/// The loaded slice may contain multiple skills with the same name (e.g. one
/// from the local filesystem and one from a remote source, which are keyed
/// separately in skills.Load). The filter must not silently drop duplicates
/// — both are included so downstream code (NewSkillsToolset) can apply its
/// own precedence rules.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it (teamloader.go:916).
#[allow(dead_code)]
pub(crate) fn filter_skills_by_name(loaded: &[Skill], include: &[String]) -> Vec<Skill> {
    if include.is_empty() {
        return loaded.to_vec();
    }
    let wanted: BTreeSet<String> = include.iter().cloned().collect();
    let mut matched: BTreeSet<String> = BTreeSet::new();
    let mut filtered: Vec<Skill> = Vec::with_capacity(loaded.len());
    for s in loaded {
        if wanted.contains(&s.name) {
            filtered.push(s.clone());
            matched.insert(s.name.clone());
        }
    }
    for name in include {
        if !matched.contains(name) {
            tracing::warn!(name = %name, "Skill filter does not match any loaded skill");
        }
    }
    filtered
}

/// Port of Go `forkSkillToolSets` (teamloader.go:1104): builds, for each
/// fork skill that declares toolsets, the list of toolsets to expose while
/// the skill runs in its sub-session. Toolset names are resolved against the
/// top-level `toolsets` section and instantiated through the same registry
/// path agents use, so they get the standard name/filter/instruction
/// wrappers. Each toolset is wrapped in a [`StartableToolSet`] so the
/// runtime gets the same lazy, single-flight start and failure-dedup
/// semantics as the agent's own toolsets. Non-fork skills and skills
/// without declared toolsets are skipped. Creation failures are collected
/// as warnings (parity with `get_tools_for_agent`) rather than aborting the
/// load.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it (teamloader.go:921). Go returns a nil map when no skill
/// declares toolsets; Rust returns an empty map. The argument count mirrors
/// Go's signature exactly, hence the lint allow.
#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) async fn fork_skill_tool_sets(
    ctx: &Context,
    cfg: &Config,
    agent: &AgentConfig,
    loaded_skills: &[Skill],
    parent_dir: &str,
    run_config: &RuntimeConfig,
    config_name: &str,
    load_opts: &LoadOptions,
    expander: &dyn Expander,
) -> anyhow::Result<(BTreeMap<String, Vec<Arc<dyn ToolSet>>>, Vec<String>)> {
    // Same defensive bail as `get_tools_for_agent` — Go's `Load` always
    // sets the registry.
    let Some(registry) = &load_opts.toolset_registry else {
        anyhow::bail!("load options need a toolset registry (LoadOptions::with_toolset_registry)");
    };
    let mut result: BTreeMap<String, Vec<Arc<dyn ToolSet>>> = BTreeMap::new();
    let mut warnings: Vec<String> = Vec::new();
    for skill in loaded_skills {
        if !skill.is_fork() || skill.toolsets.is_empty() {
            continue;
        }
        let mut built: Vec<Arc<dyn ToolSet>> = Vec::new();
        for r#ref in &skill.toolsets {
            let Some(toolset) = cfg.toolsets.get(r#ref) else {
                // Validated in configload's `validate_skill_toolset_refs`;
                // defensive only.
                warnings.push(format!(
                    "skill {} references unknown toolset {}",
                    skill.name, r#ref
                ));
                continue;
            };
            let tool = match registry
                .create_tool(ctx, toolset, parent_dir, run_config, config_name)
                .await
            {
                Ok(tool) => tool,
                Err(err) => {
                    tracing::warn!(
                        skill = %skill.name,
                        toolset = %r#ref,
                        error = %err,
                        "Skill toolset configuration failed; skipping"
                    );
                    warnings.push(format!(
                        "skill {} toolset {} failed: {err}",
                        skill.name, r#ref
                    ));
                    continue;
                }
            };
            let wrapped =
                wrap_toolset(load_opts, ctx, tool, toolset, agent.read_only, expander).await?;
            // Wrap for lazy, single-flight start + failure-dedup, matching
            // agent.WithToolSets. skillSubSessionTools calls Start() on
            // every run-loop iteration, so the toolset must tolerate
            // repeated starts.
            built.push(StartableToolSet::new(wrapped, StartableOpts::default()) as Arc<dyn ToolSet>);
        }
        if !built.is_empty() {
            result.insert(skill.name.clone(), built);
        }
    }
    Ok((result, warnings))
}

// ---- model factory cluster (teamloader.go:714-875) ------------------------

/// Go `defaultMaxTokens` (teamloader.go:44): the fallback ceiling when
/// neither the model config nor the models.dev store supplies one.
const DEFAULT_MAX_TOKENS: i64 = 32_000;

/// Bridges the platform env provider (context-aware) to the model crate's
/// mirror `environment::Provider` trait used by the provider registry —
/// same pattern as `rag::seams::PlatformEnv`.
struct ModelEnvBridge {
    ctx: Context,
    inner: DynProvider,
}

#[async_trait]
impl ruagent_model::config::environment::Provider for ModelEnvBridge {
    async fn get(&self, name: &str) -> Option<String> {
        self.inner.get(&self.ctx, name).await
    }
}

/// Port of Go `agentModelFactory` (teamloader.go:714): builds the provider
/// for one [`ModelConfig`]. Max tokens resolve from the model config, then
/// the models.dev store, then [`DEFAULT_MAX_TOKENS`]; the gateway,
/// encrypted-config, structured-output, providers, store and caller options
/// are layered on top (later options win).
///
/// Deviation: Go returns a closure; Rust exposes it as a helper fn with the
/// same parameters — an async closure borrowing `ctx` does not return
/// cleanly, and the factory captures nothing mutable, so per-call
/// evaluation is equivalent (`RuntimeConfig::models_dev_store` is
/// OnceLock-cached, so the store and its error are stable across calls).
#[allow(dead_code)]
async fn build_model_provider(
    ctx: &Context,
    cfg: &Config,
    agent: &AgentConfig,
    run_config: &RuntimeConfig,
    registry: &Arc<Registry>,
    model_opts: &[ModelOpt],
    model: &ModelConfig,
) -> anyhow::Result<Arc<dyn ModelProvider>> {
    let store = run_config.models_dev_store().ok();
    let mut max_tokens = DEFAULT_MAX_TOKENS;
    if let Some(mt) = model.max_tokens {
        max_tokens = mt;
    } else if let Some(store) = &store {
        // Go ignores store-lookup failures silently — the default stands.
        if let Ok(m) = store.get_model(&new_id(&model.provider, &model.model)) {
            max_tokens = m.limit.output;
        }
    }
    let mut opts = vec![
        options::with_gateway(run_config.models_gateway.clone()),
        options::with_encrypted_config(run_config.encrypted_config.clone()),
        options::with_structured_output(agent.structured_output.clone()),
        options::with_providers(cfg.providers.clone()),
        options::with_max_tokens(max_tokens),
    ];
    if let Some(store) = store {
        opts.push(options::with_models_dev_store(store));
    }
    opts.extend_from_slice(model_opts);
    // The registry map is a HashMap; `latest::Config` holds a BTreeMap.
    let models: HashMap<String, ModelConfig> =
        cfg.models.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let env =
        Arc::new(ModelEnvBridge {
            ctx: ctx.clone(),
            inner: run_config.env_provider(),
        }) as Arc<dyn ruagent_model::config::environment::Provider>;
    registry
        .new_with_models(ctx, model, Some(&models), env, opts)
        .await
        .map_err(anyhow::Error::new)
}

/// Port of Go `getModelsForAgent` (teamloader.go:740): the ordered provider
/// list for the agent's comma-separated `model` refs. `auto` (via
/// `auto_model_fn`) is a best-effort selection.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it. `dmr_fallback_selectors` (the first-available selectors that
/// fell back to Docker Model Runner) marks best-effort selections in Go —
/// it feeds only the `AutoModelFallbackError` wrapping noted below.
///
/// The 8-parameter signature mirrors Go `getModelsForAgent` 1:1; the
/// `too_many_arguments` lint is suppressed the same way as
/// `fork_skill_tool_sets`.
#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) async fn get_models_for_agent(
    ctx: &Context,
    cfg: &Config,
    agent: &AgentConfig,
    auto_model_fn: &dyn Fn() -> ModelConfig,
    dmr_fallback_selectors: &BTreeSet<String>,
    run_config: &RuntimeConfig,
    registry: &Arc<Registry>,
    model_opts: &[ModelOpt],
) -> anyhow::Result<Vec<Arc<dyn ModelProvider>>> {
    let mut models: Vec<Arc<dyn ModelProvider>> = Vec::new();

    for name in agent.model.split(',') {
        let mut model_cfg = match cfg.models.get(name) {
            Some(m) => m.clone(),
            None => {
                if name == "auto" {
                    auto_model_fn()
                } else {
                    anyhow::bail!("model '{name}' not found in configuration");
                }
            }
        };
        model_cfg.name = name.to_string();
        apply_model_override_policy(cfg, &agent.name, name, &mut model_cfg);
        // TODO(port): Go wraps failures of `auto` and dmr-fallback selectors
        // (`isAutoModel`) in `config.AutoModelFallbackError`
        // (pkg/config/auto.go — not ported yet; it shows concise
        // "no model is currently available" guidance from the cloud-provider
        // hints). The cause propagates unchanged until it lands.
        let _ = dmr_fallback_selectors;
        models.push(
            build_model_provider(ctx, cfg, agent, run_config, registry, model_opts, &model_cfg)
                .await?,
        );
    }

    Ok(models)
}

/// Port of Go `getFallbackModelsForAgent` (teamloader.go:784): the fallback
/// providers from the agent's fallback config, using the same resolution as
/// primary models (named model, inline provider/model format).
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it. Go returns a nil slice when no fallbacks are declared; Rust an
/// empty vec.
#[allow(dead_code)]
pub(crate) async fn get_fallback_models_for_agent(
    ctx: &Context,
    cfg: &Config,
    agent: &AgentConfig,
    run_config: &RuntimeConfig,
    registry: &Arc<Registry>,
    model_opts: &[ModelOpt],
) -> anyhow::Result<Vec<Arc<dyn ModelProvider>>> {
    let mut fallback_models: Vec<Arc<dyn ModelProvider>> = Vec::new();

    // Go `a.GetFallbackModels()` (latest/types.go:1109).
    let refs: Vec<String> = agent
        .fallback
        .as_ref()
        .map(|f| f.models.clone())
        .unwrap_or_default();
    for name in refs {
        let mut model_cfg = match cfg.models.get(&name) {
            Some(m) => m.clone(),
            None => {
                // Try parsing as inline provider/model format (e.g.
                // "openai/gpt-4o").
                match parse_model_ref(&name) {
                    Ok(parsed) => parsed,
                    Err(_) => anyhow::bail!(
                        "fallback model '{name}' not found in configuration and is not a valid provider/model format"
                    ),
                }
            }
        };
        model_cfg.name = name.clone();
        fallback_models.push(
            build_model_provider(ctx, cfg, agent, run_config, registry, model_opts, &model_cfg)
                .await
                .map_err(|e| e.context(format!("failed to create fallback model '{name}'")))?,
        );
    }

    Ok(fallback_models)
}

/// Port of Go `getTitleModelForAgent` (teamloader.go:815): the dedicated
/// title-generation model for the agent, if any. Precedence is resolved by
/// `effective_title_model_ref` (the `title_model` of the first of the
/// agent's configured models that sets it). Returns `None` when none set
/// one.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it.
#[allow(dead_code)]
pub(crate) async fn get_title_model_for_agent(
    ctx: &Context,
    cfg: &Config,
    agent: &AgentConfig,
    run_config: &RuntimeConfig,
    registry: &Arc<Registry>,
    model_opts: &[ModelOpt],
) -> anyhow::Result<Option<Arc<dyn ModelProvider>>> {
    let title_ref = effective_title_model_ref(cfg, agent);
    if title_ref.is_empty() {
        return Ok(None);
    }

    let mut model_cfg = match cfg.models.get(&title_ref) {
        Some(m) => m.clone(),
        None => match parse_model_ref(&title_ref) {
            Ok(parsed) => parsed,
            Err(_) => anyhow::bail!(
                "title model '{title_ref}' not found in configuration and is not a valid provider/model format"
            ),
        },
    };
    model_cfg.name = title_ref.clone();

    let model = build_model_provider(ctx, cfg, agent, run_config, registry, model_opts, &model_cfg)
        .await
        .map_err(|e| e.context(format!("failed to create title model '{title_ref}'")))?;
    Ok(Some(model))
}

/// Port of Go `getCompactionModelForAgent` (teamloader.go:846): the
/// dedicated compaction (summary-generation) model for an agent, if any.
/// Precedence is resolved by `effective_compaction_model_ref`: agent-level
/// wins, then model-level, then the provider-level default. Returns `None`
/// when none set one. The value may be a named model or an inline
/// "provider/model" spec.
///
/// Staged port: `pub(crate)` + `#[allow(dead_code)]` until the `Load` body
/// calls it.
#[allow(dead_code)]
pub(crate) async fn get_compaction_model_for_agent(
    ctx: &Context,
    cfg: &Config,
    agent: &AgentConfig,
    run_config: &RuntimeConfig,
    registry: &Arc<Registry>,
    model_opts: &[ModelOpt],
) -> anyhow::Result<Option<Arc<dyn ModelProvider>>> {
    let compaction_ref = effective_compaction_model_ref(cfg, agent);
    if compaction_ref.is_empty() {
        return Ok(None);
    }

    let mut model_cfg = match cfg.models.get(&compaction_ref) {
        Some(m) => m.clone(),
        None => match parse_model_ref(&compaction_ref) {
            Ok(parsed) => parsed,
            Err(_) => anyhow::bail!(
                "compaction model '{compaction_ref}' not found in configuration and is not a valid provider/model format"
            ),
        },
    };
    model_cfg.name = compaction_ref.clone();

    let model =
        build_model_provider(ctx, cfg, agent, run_config, registry, model_opts, &model_cfg)
            .await
            .map_err(|e| {
                e.context(format!("failed to create compaction model '{compaction_ref}'"))
            })?;
    Ok(Some(model))
}

/// Go `checkResolvedModels` (strict.go:17): the second half of WithStrict.
/// `config.Requires` skips models whose provider is only known once the
/// environment is consulted, so after first_available selectors are resolved
/// this checks them, and resolves each agent's `auto` model eagerly to check
/// the provider it lands on.
///
/// `auto_model` mirrors Go's `autoModel func() latest.ModelConfig` — Load
/// injects `sync.OnceValue(config.AutoModelConfig...)` (teamloader.go:413).
/// The Load call site stays deferred until configload lands
/// `AutoModelConfig`, so tests inject a deterministic closure.
#[allow(dead_code)] // Load call site deferred (AutoModelConfig gap, see ledger).
pub(crate) fn check_resolved_models(
    cfg: &Config,
    first_available_selectors: &BTreeMap<String, bool>,
    load_opts: &LoadOptions,
    auto_model: &dyn Fn() -> ModelConfig,
) -> anyhow::Result<()> {
    let mut reqs = Requirements::default();
    // Go iterates the selector names only; the bool values are unused.
    for name in first_available_selectors.keys() {
        // Go reads `cfg.Models[name]` directly: a missing name yields the
        // zero value (empty Provider), which the guard below skips.
        let m = cfg.models.get(name).cloned().unwrap_or_default();
        if m.provider.is_empty() {
            continue;
        }
        let resolved = resolve_type(&m, Some(&cfg.providers));
        let loc = format!(
            "models.{name} (first_available → {}/{})",
            m.provider, m.model
        );
        reqs.providers.entry(resolved).or_default().push(loc);
    }
    for a in cfg.agents.iter() {
        if a.harness.is_some() {
            continue;
        }
        for name in a.model.split(',') {
            if name != "auto" {
                continue;
            }
            let m = auto_model();
            let resolved = resolve_type(&m, Some(&cfg.providers));
            let loc = format!(
                "agents.{}.model (auto → {}/{})",
                a.name, m.provider, m.model
            );
            reqs.providers.entry(resolved).or_default().push(loc);
        }
    }
    let provider_registry = load_opts
        .provider_registry
        .clone()
        .unwrap_or_else(Registry::empty);
    let toolset_registry = load_opts
        .toolset_registry
        .clone()
        .unwrap_or_else(new_default_toolset_registry);
    reqs.check(
        |name| provider_registry.has(name),
        |name| toolset_registry.has(name),
        &load_opts.features,
    )
    .map_err(|e| anyhow::anyhow!(e))
}

/// Go `disposalRegistry` (teamloader.go:1399): a [`ToolsetRegistry`] wrapper
/// that retains canonical owners — [`StartableToolSet`]s built with Go's
/// `tools.NewStartable` — before any filtering or composite wrapping can
/// hide a resource from rollback or final workspace cleanup.
///
/// Staged: the only consumer is `agentToolOptions` (:887), which waits on
/// the skillstool gap; wire it when `Load` lands.
#[allow(dead_code)]
pub(crate) struct DisposalRegistry {
    inner: Arc<dyn ToolsetRegistry>,
    created: Mutex<Vec<Arc<StartableToolSet>>>,
}

#[allow(dead_code)]
impl DisposalRegistry {
    /// Wrap `inner`, recording every toolset it creates as a canonical owner.
    pub(crate) fn new(inner: Arc<dyn ToolsetRegistry>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            created: Mutex::new(Vec::new()),
        })
    }

    /// Go `registry.created`: the owners recorded so far, in creation order —
    /// the input to rollback ([`dispose_created_tools`]) and final cleanup.
    pub(crate) fn created(&self) -> Vec<Arc<StartableToolSet>> {
        self.created
            .lock()
            .expect("disposal registry mutex poisoned")
            .clone()
    }
}

#[async_trait]
#[allow(dead_code)] // staged until agentToolOptions/Load wires it
impl ToolsetRegistry for DisposalRegistry {
    async fn create_tool(
        &self,
        ctx: &Context,
        toolset: &Toolset,
        parent_dir: &str,
        run_config: &RuntimeConfig,
        agent_name: &str,
    ) -> Result<Arc<dyn ToolSet>> {
        let ts = self
            .inner
            .create_tool(ctx, toolset, parent_dir, run_config, agent_name)
            .await?;
        // Go returns (nil, err) when the inner create fails; a Rust Err
        // carries no toolset, so there is nothing to record. Go appends the
        // owner even when the inner call returns a toolset *and* an error —
        // that combination is not representable in Rust's Result.
        let owner = StartableToolSet::new(ts, StartableOpts::default());
        self.created
            .lock()
            .expect("disposal registry mutex poisoned")
            .push(owner.clone());
        Ok(owner as Arc<dyn ToolSet>)
    }

    fn has(&self, toolset_type: &str) -> bool {
        self.inner.has(toolset_type)
    }
}

/// Go `disposeCreatedTools` (:1415): dispose the recorded owners under a
/// 5-second budget on a context detached from the caller's cancellation —
/// rollback must still run when the load itself is being cancelled. Go's
/// `context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)` becomes
/// [`Context::without_cancel`] + `tokio::time::timeout`; the budget-exceeded
/// branch returns the same `DeadlineExceeded` sentinel the ported startable
/// code uses (startable.rs:451).
#[allow(dead_code)]
pub(crate) async fn dispose_created_tools(
    ctx: &Context,
    created: &[Arc<StartableToolSet>],
) -> Result<()> {
    let cleanup = ctx.without_cancel();
    let toolsets: Vec<Arc<dyn ToolSet>> = created
        .iter()
        .map(|owner| owner.clone() as Arc<dyn ToolSet>)
        .collect();
    match tokio::time::timeout(Duration::from_secs(5), dispose(&cleanup, &toolsets)).await {
        Ok(result) => result,
        Err(_elapsed) => Err(deadline_exceeded()),
    }
}

/// Go `maxExternalDepth` (:1315): the maximum nesting depth for loading
/// external agents. The consumer is `loadExternalAgent`
/// (`external.rs`, ported from teamloader.go:1313-1356).
pub(crate) const MAX_EXTERNAL_DEPTH: usize = 10;

/// Go `externalDepthKey` (:1384): the unique context key type tracking
/// external-agent loading depth. Go separates the key type from the `int`
/// value; ruagent's `Context` is keyed by `TypeId`, so this newtype plays
/// both roles.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct ExternalDepth(usize);

/// Go `externalDepthFromContext` (:1386): the depth, 0 when unset.
pub(crate) fn external_depth_from_context(ctx: &Context) -> usize {
    ctx.value::<ExternalDepth>().map(|d| d.0).unwrap_or(0)
}

/// Go `contextWithExternalDepth` (:1393). A later value of the same type
/// shadows the earlier one — the same key-shadowing `context.WithValue`
/// gives (see [`Context::with_value`]).
pub(crate) fn context_with_external_depth(ctx: &Context, depth: usize) -> Context {
    ctx.with_value(ExternalDepth(depth))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{creator, new_toolset_registry, ToolsetCreator};
    use crate::testutil::{
        all_tool_names, read_only_tool, shell_creator, tool, tool_names, MockToolSet,
    };
    use async_trait::async_trait;
    use ruagent_config::latest::{Agents, DeferConfig, ModelConfig, Toolset};
    use ruagent_config::types::Commands;
    use ruagent_configload::config::requirements::UnsupportedError;
    use ruagent_configload::config::{new_bytes_source, EncryptedConfigSource, Source};
    use ruagent_core::tools::Tool;
    use ruagent_core::Context;
    use ruagent_tools::capabilities::Closer;
    use ruagent_model::provider::providers::new_default_registry;
    use ruagent_model::provider::anthropic;
    use ruagent_model::provider::factory::adapt;
    use ruagent_platform::environment::MapEnvProvider;
    use ruagent_platform::modelsdev::{Limit, Model};
    use std::any::{Any, TypeId};
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn model(threshold: Option<f64>, tokens: Option<i64>) -> ModelConfig {
        ModelConfig {
            compaction_threshold: threshold,
            compaction_threshold_tokens: tokens,
            ..Default::default()
        }
    }

    fn agent(model_name: &str) -> AgentConfig {
        AgentConfig {
            model: model_name.to_string(),
            ..Default::default()
        }
    }

    fn cfg_with_models(models: &[(&str, ModelConfig)]) -> Config {
        // `Config` has a private field, so struct-update syntax is unavailable
        // outside the config crate; mutate the public fields instead.
        let mut cfg = Config::default();
        cfg.models = models
            .iter()
            .map(|(name, m)| ((*name).to_string(), m.clone()))
            .collect::<BTreeMap<_, _>>();
        cfg
    }

    // ---- compaction_threshold_for_agent ------------------------------------
    // Ported from teamloader_test.go TestCompactionThresholdResolution
    // (:698), driven through the helper directly (the Go version loads a team;
    // `Load` is blocked on sibling crates).

    #[test]
    fn compaction_agent_level_threshold() {
        let cfg = cfg_with_models(&[]);
        let mut a = agent("openai/gpt-4o");
        a.compaction_threshold = Some(0.75);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.75), None));
    }

    #[test]
    fn compaction_model_level_threshold() {
        let cfg = cfg_with_models(&[("primary", model(Some(0.6), None))]);
        let a = agent("primary");
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.6), None));
    }

    #[test]
    fn compaction_model_threshold_overrides_agent_level() {
        let cfg = cfg_with_models(&[("primary", model(Some(0.6), None))]);
        let mut a = agent("primary");
        a.compaction_threshold = Some(0.75);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.6), None));
    }

    #[test]
    fn compaction_unset_reports_none() {
        let cfg = cfg_with_models(&[]);
        let a = agent("openai/gpt-4o");
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (None, None));
    }

    #[test]
    fn compaction_agent_level_token_threshold() {
        let cfg = cfg_with_models(&[]);
        let mut a = agent("openai/gpt-4o");
        a.compaction_threshold_tokens = Some(50_000);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (None, Some(50_000)));
    }

    #[test]
    fn compaction_model_tokens_override_agent_fraction() {
        let cfg = cfg_with_models(&[("primary", model(None, Some(60_000)))]);
        let mut a = agent("primary");
        a.compaction_threshold = Some(0.75);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (None, Some(60_000)));
    }

    #[test]
    fn compaction_model_fraction_overrides_agent_tokens() {
        let cfg = cfg_with_models(&[("primary", model(Some(0.6), None))]);
        let mut a = agent("primary");
        a.compaction_threshold_tokens = Some(50_000);
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.6), None));
    }

    // Extra edge cases (no direct Go test; the helper's contract is the
    // "first model that sets either wins" rule over the comma-separated list).

    #[test]
    fn compaction_first_matching_model_wins() {
        let cfg = cfg_with_models(&[
            ("first", model(None, Some(10_000))),
            ("second", model(Some(0.5), None)),
        ]);
        let mut a = agent("first,second");
        a.compaction_threshold = Some(0.9);
        // "first" sets tokens → its pair wins, agent fraction ignored.
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (None, Some(10_000)));
    }

    #[test]
    fn compaction_unknown_model_skipped() {
        let cfg = cfg_with_models(&[("second", model(Some(0.5), None))]);
        let a = agent("ghost,second");
        assert_eq!(compaction_threshold_for_agent(&cfg, &a), (Some(0.5), None));
    }

    // ---- config_uses_catalog_refs ------------------------------------------

    fn toolset_with_ref(r: &str) -> Toolset {
        Toolset {
            r#ref: r.to_string(),
            ..Default::default()
        }
    }

    fn cfg_with_refs(
        agent_toolsets: Vec<Toolset>,
        top_toolsets: BTreeMap<String, Toolset>,
    ) -> Config {
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![AgentConfig {
            toolsets: agent_toolsets,
            ..Default::default()
        }]);
        cfg.toolsets = top_toolsets;
        cfg
    }

    #[test]
    fn catalog_refs_none_config() {
        assert!(!config_uses_catalog_refs(None));
    }

    #[test]
    fn catalog_refs_empty_config() {
        assert!(!config_uses_catalog_refs(Some(&Config::default())));
    }

    #[test]
    fn catalog_refs_agent_toolset_ref() {
        let cfg = cfg_with_refs(vec![toolset_with_ref("docker:gh")], BTreeMap::new());
        assert!(config_uses_catalog_refs(Some(&cfg)));
    }

    #[test]
    fn catalog_refs_agent_toolset_without_ref() {
        let cfg = cfg_with_refs(vec![toolset_with_ref("")], BTreeMap::new());
        assert!(!config_uses_catalog_refs(Some(&cfg)));
    }

    #[test]
    fn catalog_refs_top_level_toolset_ref() {
        let mut top = BTreeMap::new();
        top.insert("mcp".to_string(), toolset_with_ref("docker:everything"));
        let cfg = cfg_with_refs(vec![], top);
        assert!(config_uses_catalog_refs(Some(&cfg)));
    }

    #[test]
    fn catalog_refs_top_level_toolset_without_ref() {
        let mut top = BTreeMap::new();
        top.insert("mcp".to_string(), toolset_with_ref(""));
        let cfg = cfg_with_refs(vec![], top);
        assert!(!config_uses_catalog_refs(Some(&cfg)));
    }

    // ---- config_name_from_source -------------------------------------------

    #[test]
    fn config_name_simple_file() {
        assert_eq!(config_name_from_source("config.yaml"), "config-d8d04223");
    }

    #[test]
    fn config_name_empty_source_is_default() {
        assert_eq!(config_name_from_source(""), "default-e3b0c442");
    }

    #[test]
    fn config_name_absolute_path_uses_basename() {
        assert_eq!(
            config_name_from_source("/path/to/memory_agent.yaml"),
            "memory_agent-b08e7954"
        );
    }

    #[test]
    fn config_name_dot_is_default() {
        assert_eq!(config_name_from_source("."), "default-cdb4ee2a");
    }

    #[test]
    fn config_name_dotdot_is_default() {
        assert_eq!(config_name_from_source(".."), "default-5ec1f7e7");
    }

    #[test]
    fn config_name_no_extension_keeps_basename() {
        assert_eq!(config_name_from_source("config"), "config-b79606fb");
        // Case is preserved (Go does not lowercase).
        assert_eq!(config_name_from_source("README"), "README-2b7814d3");
    }

    #[test]
    fn config_name_deep_path() {
        assert_eq!(config_name_from_source("a/b/c.yaml"), "c-b5ad9cd0");
    }

    #[test]
    fn config_name_trailing_slash_uses_dir_basename() {
        assert_eq!(config_name_from_source("dir/"), "dir-56aa336c");
    }

    #[test]
    fn config_name_dotfile_becomes_default() {
        // filepath.Ext(".gitignore") is the whole name, so the basename strips
        // to "" and falls back to "default" — matching Go exactly.
        assert_eq!(config_name_from_source(".gitignore"), "default-bc37d034");
    }

    #[test]
    fn config_name_same_basename_different_dirs_do_not_collide() {
        let a = config_name_from_source("dirA/config.yaml");
        let b = config_name_from_source("dirB/config.yaml");
        assert_eq!(a, "config-c80712f7");
        assert_eq!(b, "config-5b812ad7");
        assert_ne!(a, b);
    }

    #[test]
    fn config_name_is_deterministic() {
        assert_eq!(
            config_name_from_source("threshold.yaml"),
            config_name_from_source("threshold.yaml")
        );
    }

    // ---- LoadOptions seam ---------------------------------------------------
    // Go has no direct tests for loadOptions (they exercise it through Load);
    // these pin the builder / inherit semantics the Load port will rely on.

    /// Distinctive expander proving `with_expander` replaced the default.
    struct RecordingExpander;

    #[async_trait::async_trait]
    impl Expander for RecordingExpander {
        async fn expand(
            &self,
            _ctx: &Context,
            _text: &str,
            _values: &std::collections::HashMap<String, String>,
        ) -> String {
            "recording".to_string()
        }

        async fn expand_commands(&self, _ctx: &Context, cmds: Commands) -> Commands {
            cmds
        }
    }

    #[test]
    fn load_options_default_is_go_zero_value() {
        let opts = LoadOptions::default();
        assert!(opts.working_dir.is_none());
        assert!(opts.model_overrides.is_empty());
        assert!(opts.prompt_files.is_empty());
        assert!(opts.toolset_registry.is_none());
        assert!(opts.provider_registry.is_none());
        assert!(opts.source_resolver.is_none());
        assert!(opts.config_versions.is_none());
        assert!(opts.new_expander.is_none());
        assert!(opts.code_mode.is_none());
        assert!(opts.toon.is_none());
        assert!(opts.new_deferred.is_none());
        assert!(opts.model_opts.is_empty());
        assert!(!opts.strict);
        assert!(opts.features.is_empty());
    }

    #[test]
    fn load_options_new_matches_go_load_defaults() {
        let opts = LoadOptions::new();
        // Go's Load sets these three before applying options
        // (teamloader.go:271-274); everything else stays zero.
        assert!(opts.toolset_registry.is_some());
        assert!(opts.provider_registry.as_ref().unwrap().types().is_empty());
        assert!(opts.new_expander.is_some());
        assert!(opts.working_dir.is_none());
        assert!(opts.model_overrides.is_empty());
        assert!(opts.prompt_files.is_empty());
        assert!(opts.source_resolver.is_none());
        assert!(opts.config_versions.is_none());
        assert!(opts.code_mode.is_none());
        assert!(opts.toon.is_none());
        assert!(opts.new_deferred.is_none());
        assert!(opts.model_opts.is_empty());
        assert!(!opts.strict);
        assert!(opts.features.is_empty());
    }

    #[tokio::test]
    async fn load_options_default_expander_is_env_expander() {
        let opts = LoadOptions::new();
        let env = Arc::new(MapEnvProvider::new([("REGION", "eu")])) as Arc<dyn Provider>;
        let expander = (opts.new_expander.unwrap())(env);
        let ctx = Context::background();
        assert_eq!(
            expander.expand(&ctx, "in ${env.REGION}", &HashMap::new()).await,
            "in eu"
        );
    }

    #[test]
    fn with_working_dir_and_replacing_lists() {
        let opts = LoadOptions::new()
            .with_working_dir("/tmp/a")
            .with_model_overrides(vec!["m1".to_string()]);
        assert_eq!(opts.working_dir.as_deref(), Some("/tmp/a"));
        // Go's With* options replace the slices.
        let opts = opts
            .with_model_overrides(vec!["m2".to_string(), "m3".to_string()])
            .with_prompt_files(vec!["AGENTS.md".to_string()]);
        assert_eq!(
            opts.model_overrides,
            vec!["m2".to_string(), "m3".to_string()]
        );
        assert_eq!(opts.prompt_files, vec!["AGENTS.md".to_string()]);
    }

    #[test]
    fn with_provider_registry_none_keeps_default() {
        // Go: `if registry != nil` — None is a no-op, the empty default stays.
        let opts = LoadOptions::new().with_provider_registry(None);
        let registry = opts.provider_registry.unwrap();
        assert!(registry.types().is_empty());
    }

    #[test]
    fn with_strict_appends_features_across_calls() {
        let opts = LoadOptions::new()
            .with_strict([Feature::CodeMode])
            .with_strict([Feature::Toon, Feature::Skills]);
        assert!(opts.strict);
        assert_eq!(
            opts.features,
            vec![Feature::CodeMode, Feature::Toon, Feature::Skills]
        );
    }

    #[test]
    fn with_model_options_appends_across_calls() {
        // ruagent ModelOpt is Option<Arc<…>>; None entries stand in for the
        // placeholders until real model opts land.
        let opts = LoadOptions::new()
            .with_model_options([None, None])
            .with_model_options([None]);
        assert_eq!(opts.model_opts.len(), 3);
    }

    #[tokio::test]
    async fn with_expander_replaces_factory() {
        let env =
            Arc::new(MapEnvProvider::new([] as [(&str, &str); 0])) as Arc<dyn Provider>;
        let opts = LoadOptions::new().with_expander(Arc::new(|_env| {
            Box::new(RecordingExpander) as Box<dyn Expander>
        }));
        let expander = (opts.new_expander.unwrap())(env);
        let ctx = Context::background();
        assert_eq!(
            expander.expand(&ctx, "anything", &HashMap::new()).await,
            "recording"
        );
    }

    #[test]
    fn inherit_options_copies_shared_fields_only() {
        let parent = LoadOptions::new()
            .with_working_dir("/tmp/session")
            .with_model_overrides(vec!["m".to_string()])
            .with_prompt_files(vec!["P.md".to_string()])
            .with_strict([Feature::Hooks]);
        let inherited = inherit_options(&parent);
        // Not inherited (Go's inheritOptions omits these three):
        assert!(inherited.working_dir.is_none());
        assert!(inherited.model_overrides.is_empty());
        assert!(inherited.prompt_files.is_empty());
        // Inherited by reference:
        assert!(Arc::ptr_eq(
            inherited.toolset_registry.as_ref().unwrap(),
            parent.toolset_registry.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            inherited.provider_registry.as_ref().unwrap(),
            parent.provider_registry.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            inherited.new_expander.as_ref().unwrap(),
            parent.new_expander.as_ref().unwrap()
        ));
        assert!(inherited.strict);
        assert_eq!(inherited.features, parent.features);
    }

    #[test]
    fn load_result_constructs_with_empty_maps() {
        let result = LoadResult {
            team: None,
            models: BTreeMap::new(),
            providers: BTreeMap::new(),
            provider_registry: Registry::empty(),
            agent_default_models: BTreeMap::new(),
            budget: None,
            budgets: BTreeMap::new(),
            agent_budgets: BTreeMap::new(),
            encrypted_config: String::new(),
        };
        assert!(result.team.is_none());
        assert!(result.models.is_empty());
        assert!(result.providers.is_empty());
        assert!(result.provider_registry.types().is_empty());
        assert!(result.encrypted_config.is_empty());
    }

    // ---- prepare_config ------------------------------------------------------
    // Go exercises the :271-379 front half through `Load` (blocked on sibling
    // crates); each test drives `prepare_config` directly with the same
    // config shapes the Go tests use.

    const MINIMAL_YAML: &str =
        "agents:\n  root:\n    model: openai/gpt-4o\n    instruction: hello\n";

    /// Go `strictYAML` (strict_test.go:19): a registered anthropic model, a
    /// registered `think` toolset, an unregistered `shell` toolset, an
    /// unregistered openai fallback model and hooks — one item of every kind
    /// strict mode audits.
    const STRICT_YAML: &str = r#"
models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: hi
    toolsets:
      - type: think
      - type: shell
    fallback:
      models: [openai/gpt-4o]
    hooks:
      pre_tool_use:
        - matcher: shell
          hooks:
            - type: command
              command: echo
"#;

    /// RuntimeConfig with a hermetic (empty) env provider, so `clone_config`
    /// never touches the real environment.
    fn test_runtime_config() -> RuntimeConfig {
        let mut rc = RuntimeConfig::default();
        rc.env_provider_for_tests = Some(
            Arc::new(MapEnvProvider::new([] as [(&str, &str); 0])) as Arc<dyn Provider>,
        );
        rc
    }

    #[tokio::test]
    async fn prepare_loads_minimal_config() {
        let ctx = Context::background();
        let source = new_bytes_source("agent.yaml", MINIMAL_YAML);
        let prepared = prepare_config(&ctx, &source, &test_runtime_config(), &LoadOptions::new())
            .await
            .expect("minimal config prepares");
        assert_eq!(prepared.cfg.agents.0.len(), 1);
        assert_eq!(prepared.cfg.agents.0[0].name, "root");
        assert_eq!(prepared.cfg.agents.0[0].model, "openai/gpt-4o");
        // The models.dev store resolves to a default store here (Go: a nil
        // store only when creation fails).
        assert!(prepared.models_store.is_some());
        assert!(prepared.first_available_selectors.is_empty());
    }

    #[tokio::test]
    async fn prepare_working_dir_override() {
        let ctx = Context::background();
        let source = new_bytes_source("agent.yaml", MINIMAL_YAML);
        let mut rc = test_runtime_config();
        rc.config.working_dir = "/orig".to_string();
        // A non-empty override wins on the clone; the caller's config is
        // untouched (Go clones at :285 before mutating).
        let opts = LoadOptions::new().with_working_dir("/tmp/session");
        let prepared = prepare_config(&ctx, &source, &rc, &opts)
            .await
            .expect("prepares");
        assert_eq!(prepared.run_config.config.working_dir, "/tmp/session");
        assert_eq!(rc.config.working_dir, "/orig");
        // Go checks `workingDir != ""`: an empty override keeps the value.
        let opts = LoadOptions::new().with_working_dir("");
        let prepared = prepare_config(&ctx, &source, &rc, &opts)
            .await
            .expect("prepares");
        assert_eq!(prepared.run_config.config.working_dir, "/orig");
    }

    /// Source that also carries an encrypted config, like a trusted Docker
    /// URL fetch (Go `config.EncryptedConfigSource`).
    struct EncryptedBytesSource {
        data: Vec<u8>,
        encrypted: String,
    }

    #[async_trait::async_trait]
    impl Source for EncryptedBytesSource {
        fn name(&self) -> String {
            "agent.yaml".to_string()
        }

        fn parent_dir(&self) -> String {
            String::new()
        }

        async fn read(&self, _ctx: &Context) -> ruagent_configload::Result<Vec<u8>> {
            Ok(self.data.clone())
        }

        fn as_encrypted_config_source(&self) -> Option<&dyn EncryptedConfigSource> {
            Some(self)
        }
    }

    impl EncryptedConfigSource for EncryptedBytesSource {
        fn encrypted_config(&self) -> String {
            self.encrypted.clone()
        }
    }

    #[tokio::test]
    async fn prepare_adopts_encrypted_config_from_source() {
        let ctx = Context::background();
        let source: DynSource = Arc::new(EncryptedBytesSource {
            data: MINIMAL_YAML.as_bytes().to_vec(),
            encrypted: "enc-blob".to_string(),
        });
        // Adopted from the response-header capture when nothing explicit is
        // set (Go teamloader.go:298-303).
        let prepared = prepare_config(&ctx, &source, &test_runtime_config(), &LoadOptions::new())
            .await
            .expect("prepares");
        assert_eq!(prepared.run_config.config.encrypted_config, "enc-blob");
        // An explicit --encrypted-config always wins.
        let mut rc = test_runtime_config();
        rc.config.encrypted_config = "explicit".to_string();
        let prepared = prepare_config(&ctx, &source, &rc, &LoadOptions::new())
            .await
            .expect("prepares");
        assert_eq!(prepared.run_config.config.encrypted_config, "explicit");
    }

    #[tokio::test]
    async fn prepare_applies_model_overrides() {
        let ctx = Context::background();
        let source = new_bytes_source("agent.yaml", MINIMAL_YAML);
        let opts = LoadOptions::new()
            .with_model_overrides(vec!["root=anthropic/claude-sonnet-4-5".to_string()]);
        let prepared = prepare_config(&ctx, &source, &test_runtime_config(), &opts)
            .await
            .expect("prepares");
        assert_eq!(
            prepared.cfg.agents.0[0].model,
            "anthropic/claude-sonnet-4-5"
        );
        // `ensure_models_exist` registered the inline spec.
        assert!(prepared.cfg.models.contains_key("anthropic/claude-sonnet-4-5"));
    }

    #[tokio::test]
    async fn prepare_strict_rejects_provider_missing_from_registry() {
        let yaml = "models:\n  main:\n    provider: openai\n    model: gpt-4o\n\
                    agents:\n  root:\n    model: main\n    instruction: hello\n";
        let ctx = Context::background();
        // Non-strict: the missing provider passes the audit.
        let source = new_bytes_source("agent.yaml", yaml);
        prepare_config(&ctx, &source, &test_runtime_config(), &LoadOptions::new())
            .await
            .expect("non-strict prepare passes");
        // Strict + the default (empty) provider registry: rejected with the
        // provider name in the message (Go strict_test.go style).
        let source = new_bytes_source("agent.yaml", yaml);
        let err = prepare_config(
            &ctx,
            &source,
            &test_runtime_config(),
            &LoadOptions::new().with_strict(std::iter::empty()),
        )
        .await
        .err()
        .expect("strict prepare rejects openai");
        let msg = err.to_string();
        assert!(msg.contains("openai"), "{msg}");
        assert!(msg.contains("models.main"), "{msg}");
    }

    /// Go `TestLoadStrict_RejectsEverythingUnsupportedAtOnce` (strict_test.go:53).
    ///
    /// Adapted (A): Go drives the full `Load`; the `Requires` audit itself
    /// runs at teamloader.go:347 — inside the ported `prepare_config` front
    /// half — so the test drives `prepare_config` directly with `strictYAML`
    /// and the two strict registries. The team build the rest of `Load` does
    /// stays deferred. Go's `require.ErrorAs` becomes an anyhow downcast to
    /// [`UnsupportedError`].
    #[tokio::test]
    async fn prepare_strict_rejects_everything_unsupported_at_once() {
        let ctx = Context::background();
        let source = new_bytes_source("agent.yaml", STRICT_YAML);
        let opts = LoadOptions::new()
            .with_strict(std::iter::empty())
            .with_provider_registry(Some(anthropic_only_registry()))
            .with_toolset_registry(think_only_toolset_registry());
        let err = prepare_config(&ctx, &source, &test_runtime_config(), &opts)
            .await
            .err()
            .expect("strict prepare rejects the unsupported items");
        assert!(
            err.downcast_ref::<UnsupportedError>().is_some(),
            "audit error, got: {err}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains("provider \"openai\" at agents.root.fallback.models[0]"),
            "{msg}"
        );
        assert!(
            msg.contains("toolset type \"shell\" at agents.root.toolsets[1]"),
            "{msg}"
        );
        assert!(msg.contains("feature \"hooks\" at agents.root.hooks"), "{msg}");
        assert!(!msg.contains("\"anthropic\""), "{msg}");
        assert!(!msg.contains("\"think\""), "{msg}");
    }

    /// Go `TestLoadStrict_PassesWhenEverythingIsEnabled` (strict_test.go:68).
    ///
    /// Adapted (A): the portable core is the audit passing — every declared
    /// item is registered or enabled. Go's `team != nil` assertion is team
    /// construction, which stays with the deferred full `Load`.
    #[tokio::test]
    async fn prepare_strict_passes_when_everything_is_enabled() {
        let ctx = Context::background();
        let source = new_bytes_source(
            "agent.yaml",
            r#"
models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: hi
    toolsets:
      - type: think
    hooks:
      pre_tool_use:
        - matcher: shell
          hooks:
            - type: command
              command: echo
"#,
        );
        let opts = LoadOptions::new()
            .with_strict([Feature::Hooks])
            .with_provider_registry(Some(anthropic_only_registry()))
            .with_toolset_registry(think_only_toolset_registry());
        prepare_config(&ctx, &source, &test_runtime_config(), &opts)
            .await
            .expect("everything registered or enabled: audit passes");
    }

    /// Go `TestLoadStrict_UnsupportedProviderWinsOverMissingCredentials`
    /// (strict_test.go:199).
    ///
    /// Adapted (A): Go's ordering guarantee — the audit (teamloader.go:347)
    /// runs before `CheckRequiredEnvVars` (:410) — is structural here: the
    /// audit lives in `prepare_config` and the credential check stays in the
    /// deferred `Load` back half. Empty env (Go `NewEnvListProvider(nil)`) +
    /// the anthropic-only registry: openai must surface as an
    /// `UnsupportedError`, never a credentials error.
    #[tokio::test]
    async fn prepare_strict_unsupported_provider_wins_over_missing_credentials() {
        let ctx = Context::background();
        let source = new_bytes_source(
            "agent.yaml",
            r#"
models:
  main:
    provider: openai
    model: gpt-4o
agents:
  root:
    model: main
    instruction: hi
"#,
        );
        let opts = LoadOptions::new()
            .with_strict(std::iter::empty())
            .with_provider_registry(Some(anthropic_only_registry()));
        let err = prepare_config(&ctx, &source, &test_runtime_config(), &opts)
            .await
            .err()
            .expect("strict prepare rejects openai");
        assert!(
            err.downcast_ref::<UnsupportedError>().is_some(),
            "must be the audit error, not a credentials error: {err}"
        );
        assert!(
            err.to_string().contains("provider \"openai\" at models.main"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn prepare_snapshots_first_available_selectors() {
        let yaml = "models:\n  smart:\n    first_available:\n      - openai/gpt-4o\n  plain:\n    provider: openai\n    model: gpt-4o\nagents:\n  root:\n    model: smart\n    instruction: hello\n";
        let ctx = Context::background();
        let source = new_bytes_source("agent.yaml", yaml);
        let prepared = prepare_config(&ctx, &source, &test_runtime_config(), &LoadOptions::new())
            .await
            .expect("prepares");
        // Only the selector is snapshotted; the concrete model is not.
        assert!(prepared.first_available_selectors.contains("smart"));
        assert!(!prepared.first_available_selectors.contains("plain"));
        assert_eq!(prepared.first_available_selectors.len(), 1);
    }

    #[tokio::test]
    async fn prepare_invalid_yaml_errors() {
        let ctx = Context::background();
        // A manifest with no agents fails at load (validate_config).
        let source = new_bytes_source("agent.yaml", "models:\n");
        let err = prepare_config(&ctx, &source, &test_runtime_config(), &LoadOptions::new())
            .await
            .err()
            .expect("empty config errors");
        assert!(
            err.to_string().contains("at least one agent"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn prepare_merges_global_providers() {
        let ctx = Context::background();
        let source = new_bytes_source("agent.yaml", MINIMAL_YAML);
        let mut rc = test_runtime_config();
        let user_provider = ProviderConfig {
            provider: "user-provider".to_string(),
            api_type: "openai_chatcompletions".to_string(),
            base_url: "https://example.com/v1".to_string(),
            ..Default::default()
        };
        rc.config.providers =
            Some(BTreeMap::from([("user-provider".to_string(), user_provider)]));
        let prepared = prepare_config(&ctx, &source, &rc, &LoadOptions::new())
            .await
            .expect("prepares");
        // The user-level provider is merged into the manifest (Go
        // teamloader.go:317 `config.MergeGlobalProviders`).
        assert!(prepared.cfg.providers.contains_key("user-provider"));
    }

    // ---- get_tools_for_agent (teamloader.go:960) ----------------------------
    // Ported from merge_test.go, teamloader_test.go
    // (TestGetToolsForAgent_ContinuesOnCreateToolError),
    // readonly_integration_test.go and deferred_integration_test.go. The LSP
    // merge tests (teamloader_test.go:1140/:1207) stay D — the `lsp` creator
    // is not ported.

    /// Go's `config.RuntimeConfig{Config: config.Config{WorkingDir: ...},
    /// EnvProviderForTests: &noEnvProvider{}}` (readonly_integration_test.go:36):
    /// hermetic empty env provider, like Go's `noEnvProvider`
    /// (teamloader_test.go:80).
    fn hermetic_run_config(working_dir: &str) -> RuntimeConfig {
        let mut rc = RuntimeConfig::default();
        rc.config.working_dir = working_dir.to_string();
        rc.env_provider_for_tests = Some(
            Arc::new(MapEnvProvider::new([] as [(&str, &str); 0])) as Arc<dyn Provider>,
        );
        rc
    }

    /// Go `mergeableSet` (merge_test.go:14): a fake whose single tool name is
    /// the declaration's `Command`; every instance shares the merge key
    /// `"fake"`.
    struct MergeableSet {
        name: String,
    }

    #[async_trait]
    impl ToolSet for MergeableSet {
        async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(vec![tool(&self.name)])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            ruagent_tools::provide_caps!(self, cap, dyn Mergeable, Self)
        }
    }

    impl Mergeable for MergeableSet {
        fn merge_key(&self) -> String {
            "fake".to_string()
        }
        fn merge(&self, siblings: Vec<MergeSibling>) -> Arc<dyn ToolSet> {
            Arc::new(MergedSet { siblings })
        }
    }

    /// Go `mergedSet` (merge_test.go:29): the result of merging sibling sets.
    struct MergedSet {
        siblings: Vec<MergeSibling>,
    }

    #[async_trait]
    impl ToolSet for MergedSet {
        async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(vec![tool("merged")])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            ruagent_tools::provide_caps!(self, cap, Self)
        }
    }

    /// Go `plainSet` (merge_test.go:37): a non-mergeable fake.
    struct PlainSet;

    #[async_trait]
    impl ToolSet for PlainSet {
        async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(vec![tool("plain")])
        }
    }

    fn mergeable_creator() -> ToolsetCreator {
        Arc::new(|_ctx, toolset, _parent_dir, _run_config, _agent_name| {
            let command = toolset.command.clone();
            Box::pin(async move {
                Ok(Arc::new(MergeableSet { name: command }) as Arc<dyn ToolSet>)
            })
        })
    }

    fn plain_creator() -> ToolsetCreator {
        Arc::new(|_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
            Box::pin(async { Ok(Arc::new(PlainSet) as Arc<dyn ToolSet>) })
        })
    }

    /// Go `merge_test.go:38` registry: `fake` (mergeable) + `plain`.
    fn merge_test_registry() -> Arc<dyn ToolsetRegistry> {
        new_toolset_registry(HashMap::from([
            ("fake".to_string(), mergeable_creator()),
            ("plain".to_string(), plain_creator()),
        ]))
    }

    /// Go `TestGetToolsForAgent_MergesSiblingMergeableToolsets` subtest
    /// `single mergeable toolset is used as-is` (merge_test.go:41).
    #[tokio::test]
    async fn get_tools_for_agent_single_mergeable_used_as_is() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            toolsets: vec![
                Toolset {
                    r#type: "fake".into(),
                    command: "a".into(),
                    ..Default::default()
                },
                Toolset {
                    r#type: "plain".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let load_opts = LoadOptions::new().with_toolset_registry(merge_test_registry());

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), 2);
        let mut names = all_tool_names(&got).await;
        names.sort();
        assert_eq!(names, vec!["a", "plain"]);
    }

    /// Go `TestGetToolsForAgent_MergesSiblingMergeableToolsets` subtest
    /// `several are merged into one` (merge_test.go:57).
    #[tokio::test]
    async fn get_tools_for_agent_mergeables_merged_into_one() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            toolsets: vec![
                Toolset {
                    r#type: "fake".into(),
                    command: "a".into(),
                    ..Default::default()
                },
                Toolset {
                    r#type: "plain".into(),
                    ..Default::default()
                },
                Toolset {
                    r#type: "fake".into(),
                    command: "b".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let load_opts = LoadOptions::new().with_toolset_registry(merge_test_registry());

        let (got, _warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert_eq!(got.len(), 2);
        assert_eq!(all_tool_names(&got).await, vec!["plain", "merged"]);
        let merged = graph::as_::<MergedSet>(&got[1]).expect("second set is the merged set");
        assert_eq!(merged.siblings.len(), 2);
        let first = graph::as_::<MergeableSet>(&merged.siblings[0].raw).expect("sibling 0 raw");
        assert_eq!(first.name, "a");
        let second = graph::as_::<MergeableSet>(&merged.siblings[1].raw).expect("sibling 1 raw");
        assert_eq!(second.name, "b");
    }

    /// Go `TestGetToolsForAgent_ContinuesOnCreateToolError`
    /// (teamloader_test.go:86).
    #[tokio::test]
    async fn get_tools_for_agent_continues_on_create_tool_error() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        // Agent with a bogus toolset type to force createTool error without
        // network access.
        let agent = AgentConfig {
            instruction: "test".into(),
            toolsets: vec![Toolset {
                r#type: "does-not-exist".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        // Go passes a zero `&toolsetRegistry{}` — no creators registered.
        let load_opts =
            LoadOptions::new().with_toolset_registry(new_toolset_registry(HashMap::new()));

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "test-config",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");

        assert!(got.is_empty());
        assert!(!warnings.is_empty());
        assert!(
            warnings[0].contains("toolset does-not-exist failed"),
            "{}",
            warnings[0]
        );
    }

    /// Go `TestLoadNonStrict_UnknownToolsetIsOnlyAWarning` (strict_test.go:94).
    ///
    /// Adapted (A): Go drives the full `Load` and drains the agent's
    /// warnings; the message itself comes from the toolset registry
    /// (`registry.go:51` "unknown toolset type: %s") and
    /// `getToolsForAgent`'s continue-on-error branch (teamloader.go:975-980)
    /// surfaces it as a warning — so the test drives `get_tools_for_agent`
    /// directly with the same think-only registry and non-strict options.
    #[tokio::test]
    async fn get_tools_for_agent_unknown_toolset_is_only_a_warning() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            name: "root".into(),
            model: "main".into(),
            toolsets: vec![Toolset {
                r#type: "shell".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new()
            .with_provider_registry(Some(anthropic_only_registry()))
            .with_toolset_registry(think_only_toolset_registry());

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "test-config",
            &load_opts,
            &expander,
        )
        .await
        .expect("non-strict load continues past the unknown toolset");

        assert!(got.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("unknown toolset type: shell"),
            "{}",
            warnings[0]
        );
    }

    /// Rust-side stand-in for Go's `testToolsetRegistry()`
    /// (registry_test.go:23), limited to the two creators the readonly
    /// integration tests need: `shell` uses the real [`shell_creator`], and
    /// `background_jobs` uses a test-local fake mirroring the real toolset's
    /// five tools and read-only annotations (backgroundjobs.go:611-641 —
    /// list/view/wait are read-only; run/stop are not), because the real
    /// backgroundjobs creator is blocked (name-constants only). The mcp /
    /// fetch / lsp creators stay unported; Go tests needing them stay D.
    fn readonly_test_registry() -> Arc<dyn ToolsetRegistry> {
        new_toolset_registry(HashMap::from([
            ("shell".to_string(), shell_creator()),
            (
                "background_jobs".to_string(),
                creator(|| async {
                    Ok(Arc::new(MockToolSet::with_tools(vec![
                        tool("run_background_job"),
                        read_only_tool("list_background_jobs", true),
                        read_only_tool("view_background_job", true),
                        tool("stop_background_job"),
                        read_only_tool("wait_background_job", true),
                    ])) as Arc<dyn ToolSet>)
                }),
            ),
        ]))
    }

    /// Go `TestGetToolsForAgent_ToolsetReadOnly`
    /// (readonly_integration_test.go:28): the toolset-level flag filters out
    /// mutating tools.
    #[tokio::test]
    async fn get_tools_for_agent_toolset_readonly() {
        let ctx = Context::background();
        let dir = tempfile::tempdir().expect("tempdir");
        let run_config = hermetic_run_config(dir.path().to_str().expect("utf8 path"));
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            instruction: "test".into(),
            toolsets: vec![Toolset {
                r#type: "background_jobs".into(),
                read_only: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new().with_toolset_registry(readonly_test_registry());

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "test-config",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), 1);

        let mut names = tool_names(&got[0]).await;
        names.sort();
        assert_eq!(
            names,
            vec!["list_background_jobs", "view_background_job", "wait_background_job"]
        );
    }

    /// Go `TestGetToolsForAgent_AgentReadOnly`
    /// (readonly_integration_test.go:53): the agent-level flag applies the
    /// read-only filter to every toolset, even though the toolset itself
    /// does not set readonly.
    #[tokio::test]
    async fn get_tools_for_agent_agent_readonly() {
        let ctx = Context::background();
        let dir = tempfile::tempdir().expect("tempdir");
        let run_config = hermetic_run_config(dir.path().to_str().expect("utf8 path"));
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            instruction: "test".into(),
            read_only: true,
            toolsets: vec![Toolset {
                r#type: "background_jobs".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new().with_toolset_registry(readonly_test_registry());

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "test-config",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), 1);

        let mut names = tool_names(&got[0]).await;
        names.sort();
        assert_eq!(
            names,
            vec!["list_background_jobs", "view_background_job", "wait_background_job"]
        );
    }

    /// Go `TestGetToolsForAgent_NoReadOnlyKeepsAllTools`
    /// (readonly_integration_test.go:78).
    #[tokio::test]
    async fn get_tools_for_agent_no_readonly_keeps_all_tools() {
        let ctx = Context::background();
        let dir = tempfile::tempdir().expect("tempdir");
        let run_config = hermetic_run_config(dir.path().to_str().expect("utf8 path"));
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            instruction: "test".into(),
            toolsets: vec![
                Toolset {
                    r#type: "shell".into(),
                    ..Default::default()
                },
                Toolset {
                    r#type: "background_jobs".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let load_opts = LoadOptions::new().with_toolset_registry(readonly_test_registry());

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "test-config",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), 2);

        let mut shell_names = tool_names(&got[0]).await;
        shell_names.sort();
        assert_eq!(shell_names, vec!["shell"]);

        let mut bg_names = tool_names(&got[1]).await;
        bg_names.sort();
        assert_eq!(
            bg_names,
            vec![
                "list_background_jobs",
                "run_background_job",
                "stop_background_job",
                "view_background_job",
                "wait_background_job",
            ]
        );
    }

    /// Test-local stand-in for Go's `deferred.New()`
    /// (pkg/tools/builtin/deferred): the real deferred toolset is blocked
    /// (name-constants only), so this fake records `add_source` calls and
    /// lists nothing, letting the defer branch of `get_tools_for_agent` be
    /// verified (adapted from deferred_integration_test.go:106/:198 — whose
    /// real-package assertions stay D).
    /// A recorded `add_source` call: (source toolset, defer_all, tool names).
    type DeferredSource = (Arc<dyn ToolSet>, bool, Vec<String>);

    struct FakeDeferred {
        sources: Mutex<Vec<DeferredSource>>,
    }

    impl DeferredToolSet for FakeDeferred {
        fn add_source(&self, toolset: Arc<dyn ToolSet>, defer_all: bool, tool_names: Vec<String>) {
            self.sources
                .lock()
                .expect("poisoned")
                .push((toolset, defer_all, tool_names));
        }
        fn has_sources(&self) -> bool {
            !self.sources.lock().expect("poisoned").is_empty()
        }
    }

    #[async_trait]
    impl ToolSet for FakeDeferred {
        async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(Vec::new())
        }
    }

    /// Factory sharing one recorder so tests can inspect what was added.
    fn deferred_factory(fake: &Arc<FakeDeferred>) -> DeferredFactory {
        let fake = fake.clone();
        Arc::new(move || fake.clone() as Arc<dyn DeferredToolSet>)
    }

    /// Go's `staticToolSet` stub (deferred_integration_test.go:174): two
    /// tools, one read-only.
    fn stub_creator() -> ToolsetCreator {
        creator(|| async {
            Ok(Arc::new(MockToolSet::with_tools(vec![
                read_only_tool("read_file", true),
                tool("write_file"),
            ])) as Arc<dyn ToolSet>)
        })
    }

    fn stub_registry() -> Arc<dyn ToolsetRegistry> {
        new_toolset_registry(HashMap::from([("stub".to_string(), stub_creator())]))
    }

    /// Adapted from Go `TestDeferredToolsSurviveSlowSourceStart`'s loader
    /// wiring (deferred_integration_test.go:106): a `defer_all` source is
    /// hidden from the model entirely and the deferred aggregator is
    /// appended. Go's real-package version (slow start, search_tool /
    /// add_tool handlers) stays D — ruagent-tools' `deferred` is
    /// name-constants only.
    #[tokio::test]
    async fn get_tools_for_agent_defer_all_hides_source_and_adds_aggregator() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let fake = Arc::new(FakeDeferred {
            sources: Mutex::new(Vec::new()),
        });
        let agent = AgentConfig {
            instruction: "test".into(),
            toolsets: vec![Toolset {
                r#type: "stub".into(),
                defer: DeferConfig {
                    defer_all: true,
                    tools: vec![],
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new()
            .with_toolset_registry(stub_registry())
            .with_deferred_tools(deferred_factory(&fake));

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "test-config",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        // Source (with all tools hidden) + deferred aggregator (Go :110).
        assert_eq!(got.len(), 2);
        assert!(tool_names(&got[0]).await.is_empty());
        assert!(tool_names(&got[1]).await.is_empty());

        let recorded = {
            let sources = fake.sources.lock().expect("poisoned");
            assert_eq!(sources.len(), 1);
            sources[0].clone()
        };
        let (raw, defer_all, names) = recorded;
        assert!(defer_all);
        assert!(names.is_empty());
        // The aggregator's source is the wrapToolset output before the defer
        // filtering is applied (Go :1004).
        assert_eq!(tool_names(&raw).await, vec!["read_file", "write_file"]);
    }

    /// Same source with a named `defer: [write_file]` (adapted from
    /// deferred_integration_test.go:198): the source lists without the
    /// deferred tool and the aggregator records the exclusion list.
    #[tokio::test]
    async fn get_tools_for_agent_named_defer_excludes_tools() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let fake = Arc::new(FakeDeferred {
            sources: Mutex::new(Vec::new()),
        });
        let agent = AgentConfig {
            instruction: "test".into(),
            toolsets: vec![Toolset {
                r#type: "stub".into(),
                defer: DeferConfig {
                    defer_all: false,
                    tools: vec!["write_file".into()],
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new()
            .with_toolset_registry(stub_registry())
            .with_deferred_tools(deferred_factory(&fake));

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "test-config",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), 2);
        assert_eq!(tool_names(&got[0]).await, vec!["read_file"]);

        let recorded = {
            let sources = fake.sources.lock().expect("poisoned");
            assert_eq!(sources.len(), 1);
            sources[0].clone()
        };
        let (raw, defer_all, names) = recorded;
        assert!(!defer_all);
        assert_eq!(names, vec!["write_file"]);
        assert_eq!(tool_names(&raw).await, vec!["read_file", "write_file"]);
    }

    /// Go's error branch (teamloader.go:1000-1002): `defer` without
    /// `WithDeferredTools` fails the load.
    #[tokio::test]
    async fn get_tools_for_agent_defer_needs_factory() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            toolsets: vec![Toolset {
                r#type: "stub".into(),
                defer: DeferConfig {
                    defer_all: true,
                    tools: vec![],
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new().with_toolset_registry(stub_registry());

        let err = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "test-config",
            &load_opts,
            &expander,
        )
        .await
        .err()
        .expect("defer without factory errors");
        assert!(
            err.to_string().contains("needs LoadOptions::with_deferred_tools"),
            "{err}"
        );
    }

    /// Go's `withToon` error branch (teamloader.go:1180-1182): `toon`
    /// without `WithToon` fails the load.
    #[tokio::test]
    async fn get_tools_for_agent_toon_needs_wrap() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            toolsets: vec![Toolset {
                r#type: "plain".into(),
                toon: "remote_.*".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new().with_toolset_registry(merge_test_registry());

        let err = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .err()
        .expect("toon without wrap errors");
        assert!(
            err.to_string().contains("needs LoadOptions::with_toon"),
            "{err}"
        );
    }

    /// Go's `withToon` happy path (teamloader.go:1183): the configured wrap
    /// receives the inner toolset and the spec.
    #[tokio::test]
    async fn get_tools_for_agent_applies_toon_wrap() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let seen_spec = Arc::new(Mutex::new(String::new()));
        let capture = seen_spec.clone();
        let toon: ToonWrap = Arc::new(move |_inner: Arc<dyn ToolSet>, spec: &str| {
            *capture.lock().expect("poisoned") = spec.to_string();
            Arc::new(MockToolSet::with_tools(vec![tool("toon-marker")])) as Arc<dyn ToolSet>
        });
        let agent = AgentConfig {
            toolsets: vec![Toolset {
                r#type: "plain".into(),
                toon: "x.*".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new()
            .with_toolset_registry(merge_test_registry())
            .with_toon(toon);

        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), 1);
        assert_eq!(tool_names(&got[0]).await, vec!["toon-marker"]);
        assert_eq!(*seen_spec.lock().expect("poisoned"), "x.*");
    }

    /// Go's error branch (teamloader.go:1054-1056): `code_mode_tools`
    /// without `WithCodeMode` fails the load.
    #[tokio::test]
    async fn get_tools_for_agent_code_mode_needs_wrap() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            code_mode_tools: true,
            toolsets: vec![Toolset {
                r#type: "plain".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new().with_toolset_registry(merge_test_registry());

        let err = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .err()
        .expect("code mode without wrap errors");
        assert!(
            err.to_string().contains("needs LoadOptions::with_code_mode"),
            "{err}"
        );
    }

    /// Go's code-mode wrap (teamloader.go:1058-1061): both the agent flag
    /// and `RuntimeConfig.GlobalCodeMode` collapse every toolset into the
    /// single wrapped set.
    #[tokio::test]
    async fn get_tools_for_agent_code_mode_wraps() {
        let ctx = Context::background();
        let code_mode: CodeModeWrap = Arc::new(|sets: Vec<Arc<dyn ToolSet>>| {
            assert_eq!(sets.len(), 1);
            Arc::new(MockToolSet::with_tools(vec![tool("code-mode")])) as Arc<dyn ToolSet>
        });

        // Agent-level flag.
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());
        let agent = AgentConfig {
            code_mode_tools: true,
            toolsets: vec![Toolset {
                r#type: "plain".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new()
            .with_toolset_registry(merge_test_registry())
            .with_code_mode(code_mode.clone());
        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), 1);
        assert_eq!(tool_names(&got[0]).await, vec!["code-mode"]);

        // Run-config-level flag.
        let mut global_rc = hermetic_run_config("");
        global_rc.config.global_code_mode = true;
        let agent = AgentConfig {
            toolsets: vec![Toolset {
                r#type: "plain".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let load_opts = LoadOptions::new()
            .with_toolset_registry(merge_test_registry())
            .with_code_mode(code_mode);
        let (got, _warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &global_rc,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert_eq!(got.len(), 1);
        assert_eq!(tool_names(&got[0]).await, vec!["code-mode"]);
    }

    /// Test-local toolset implementing the named [`AppFilters`] trait —
    /// Go's anonymous `SetAppFilters` interface (pkg/tools/mcp/apps.go:39).
    /// No ruagent toolset implements it yet (the MCP toolset is not
    /// ported), so this fake is the only way to observe the downcast in
    /// `wrap_toolset` (teamloader.go:1159-1163).
    struct AppFilterSet {
        applied: Mutex<Option<(Vec<String>, bool)>>,
    }

    impl AppFilters for AppFilterSet {
        fn set_app_filters(&self, names: &[String], read_only: bool) {
            *self.applied.lock().expect("poisoned") = Some((names.to_vec(), read_only));
        }
    }

    #[async_trait]
    impl ToolSet for AppFilterSet {
        async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(vec![tool("app_tool")])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            ruagent_tools::provide_caps!(self, cap, dyn AppFilters, Self)
        }
    }

    /// The app-filter step of `wrap_toolset` passes the declaration's tools
    /// and the combined read-only flag to toolsets that support them.
    #[tokio::test]
    async fn get_tools_for_agent_applies_app_filters() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());

        // Toolset-level readonly.
        let apps = Arc::new(AppFilterSet {
            applied: Mutex::new(None),
        });
        let capture = apps.clone();
        let creator: ToolsetCreator = Arc::new(
            move |_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
                let capture = capture.clone();
                Box::pin(async move { Ok(capture as Arc<dyn ToolSet>) })
            },
        );
        let load_opts = LoadOptions::new().with_toolset_registry(new_toolset_registry(
            HashMap::from([("apps".to_string(), creator)]),
        ));
        let agent = AgentConfig {
            toolsets: vec![Toolset {
                r#type: "apps".into(),
                tools: vec!["app_tool".into()],
                read_only: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let (got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), 1);
        assert_eq!(
            *apps.applied.lock().expect("poisoned"),
            Some((vec!["app_tool".to_string()], true))
        );

        // Agent-level readonly propagates even when the toolset does not
        // set it (Go: `cfg.ReadOnly || agentReadOnly`).
        let apps2 = Arc::new(AppFilterSet {
            applied: Mutex::new(None),
        });
        let capture2 = apps2.clone();
        let creator2: ToolsetCreator = Arc::new(
            move |_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
                let capture2 = capture2.clone();
                Box::pin(async move { Ok(capture2 as Arc<dyn ToolSet>) })
            },
        );
        let load_opts = LoadOptions::new().with_toolset_registry(new_toolset_registry(
            HashMap::from([("apps".to_string(), creator2)]),
        ));
        let agent = AgentConfig {
            read_only: true,
            toolsets: vec![Toolset {
                r#type: "apps".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let (_got, warnings) = get_tools_for_agent(
            &ctx,
            &agent,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            *apps2.applied.lock().expect("poisoned"),
            Some((vec![], true))
        );
    }

    // ---- skills helpers (teamloader.go:1058/:1083/:1104/:1189) -------------
    // Ported from skills_filter_test.go (13 tests). The `Load`-level skill
    // wiring (skills toolsets in the agent prompt, remote skill fetch) stays
    // D until the `Load` body lands.

    fn skill(name: &str) -> Skill {
        Skill {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Go `TestFilterSkillsByName_NoFilterReturnsAll`: Go distinguishes nil
    /// from an empty include but both take the same `len == 0` path, so one
    /// empty slice covers both.
    #[test]
    fn filter_skills_by_name_no_filter_returns_all() {
        let loaded = vec![skill("git"), skill("docker"), skill("kubernetes")];
        assert_eq!(filter_skills_by_name(&loaded, &[]), loaded);
    }

    /// Go `TestFilterSkillsByName_KeepsMatchingSkills`.
    #[test]
    fn filter_skills_by_name_keeps_matching_skills() {
        let loaded = vec![skill("git"), skill("docker"), skill("kubernetes")];
        let got = filter_skills_by_name(&loaded, &["git".to_string(), "kubernetes".to_string()]);
        assert_eq!(got, vec![skill("git"), skill("kubernetes")]);
    }

    /// Go `TestFilterSkillsByName_PreservesOriginalOrder`: include-list order
    /// should not reorder the filtered output.
    #[test]
    fn filter_skills_by_name_preserves_original_order() {
        let loaded = vec![skill("a"), skill("b"), skill("c")];
        let got = filter_skills_by_name(&loaded, &["c".to_string(), "a".to_string()]);
        assert_eq!(got, vec![skill("a"), skill("c")]);
    }

    /// Go `TestFilterSkillsByName_IgnoresUnknownNames`.
    #[test]
    fn filter_skills_by_name_ignores_unknown_names() {
        let loaded = vec![skill("git")];
        let got =
            filter_skills_by_name(&loaded, &["git".to_string(), "does-not-exist".to_string()]);
        assert_eq!(got, vec![skill("git")]);
    }

    /// Go `TestFilterSkillsByName_EmptyLoaded`.
    #[test]
    fn filter_skills_by_name_empty_loaded() {
        assert!(filter_skills_by_name(&[], &["git".to_string()]).is_empty());
    }

    /// Go `TestFilterSkillsByName_KeepsAllDuplicateNameMatches`: the loaded
    /// slice may contain multiple skills with the same name (local + remote
    /// are keyed separately in skills.Load); the filter must not silently
    /// drop duplicates.
    #[test]
    fn filter_skills_by_name_keeps_all_duplicate_name_matches() {
        let loaded = vec![
            Skill {
                name: "git".into(),
                description: "local".into(),
                ..Default::default()
            },
            Skill {
                name: "git".into(),
                description: "remote".into(),
                ..Default::default()
            },
            skill("docker"),
        ];
        let got = filter_skills_by_name(&loaded, &["git".to_string()]);
        assert_eq!(got, vec![loaded[0].clone(), loaded[1].clone()]);
    }

    /// Go `TestInlineSkills_Conversion`.
    #[test]
    fn inline_skills_conversion() {
        let defs = vec![InlineSkill {
            name: "triage".into(),
            description: "Triage a bug.".into(),
            instructions: "Do the triage.".into(),
            context: "fork".into(),
            model: "openai/gpt-4o-mini".into(),
            allowed_tools: vec!["read_file".into()],
            ..Default::default()
        }];

        let result = inline_skills(&defs);
        assert_eq!(result.len(), 1);

        let s = &result[0];
        assert_eq!(s.name, "triage");
        assert_eq!(s.description, "Triage a bug.");
        assert_eq!(s.inline_content, "Do the triage.");
        assert!(s.is_inline());
        assert!(s.is_fork());
        assert_eq!(s.model, "openai/gpt-4o-mini");
        assert_eq!(s.allowed_tools, vec!["read_file".to_string()]);
        // Inline skills have no filesystem footprint.
        assert!(s.file_path.is_empty());
        assert!(s.base_dir.is_empty());
        assert!(!s.local);
    }

    /// Go `TestInlineSkills_Empty`: Go returns nil, Rust an empty vec.
    #[test]
    fn inline_skills_empty() {
        assert!(inline_skills(&[]).is_empty());
    }

    /// Go `TestOverrideWithInlineSkills_NoInlineKeepsLoaded`.
    #[test]
    fn override_with_inline_skills_no_inline_keeps_loaded() {
        let loaded = vec![skill("git"), skill("docker")];
        assert_eq!(override_with_inline_skills(loaded.clone(), vec![]), loaded);
    }

    /// Go `TestOverrideWithInlineSkills_InlineWinsOverDiscovered`: a
    /// discovered skill sharing a name with an inline one must be dropped,
    /// not merely appended after it — otherwise the model sees the name
    /// twice and lookups resolve to the discovered skill.
    #[test]
    fn override_with_inline_skills_inline_wins_over_discovered() {
        let loaded = vec![
            Skill {
                name: "commit".into(),
                description: "from disk".into(),
                file_path: "/skills/commit/SKILL.md".into(),
                local: true,
                ..Default::default()
            },
            Skill {
                name: "docker".into(),
                description: "from disk".into(),
                local: true,
                ..Default::default()
            },
        ];
        let inline = vec![Skill {
            name: "commit".into(),
            description: "from config".into(),
            inline_content: "body".into(),
            ..Default::default()
        }];

        let result = override_with_inline_skills(loaded, inline);

        assert_eq!(result.len(), 2);
        assert_eq!(result[0].name, "docker");
        assert_eq!(result[1].name, "commit");
        assert_eq!(result[1].description, "from config");
        assert!(result[1].is_inline());
    }

    /// Go `TestOverrideWithInlineSkills_DropsEveryShadowedDuplicate`: local
    /// and remote skills are keyed separately in skills.Load, so the same
    /// name can appear more than once; an inline definition must displace
    /// all of them.
    #[test]
    fn override_with_inline_skills_drops_every_shadowed_duplicate() {
        let loaded = vec![
            Skill {
                name: "git".into(),
                description: "local".into(),
                local: true,
                ..Default::default()
            },
            Skill {
                name: "git".into(),
                description: "remote".into(),
                ..Default::default()
            },
        ];
        let inline = vec![Skill {
            name: "git".into(),
            description: "inline".into(),
            inline_content: "body".into(),
            ..Default::default()
        }];

        let result = override_with_inline_skills(loaded, inline);

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].description, "inline");
    }

    /// Go `TestOverrideWithInlineSkills_DisjointNamesAreConcatenated`.
    #[test]
    fn override_with_inline_skills_disjoint_names_are_concatenated() {
        let loaded = vec![Skill {
            name: "git".into(),
            local: true,
            ..Default::default()
        }];
        let inline = vec![Skill {
            name: "changelog".into(),
            inline_content: "body".into(),
            ..Default::default()
        }];

        let result = override_with_inline_skills(loaded, inline);

        assert_eq!(result.len(), 2);
        assert_eq!(result[0].name, "git");
        assert_eq!(result[1].name, "changelog");
    }

    /// Go `TestOverrideWithInlineSkills_NoLoadedSkills`.
    #[test]
    fn override_with_inline_skills_no_loaded_skills() {
        let inline = vec![Skill {
            name: "changelog".into(),
            inline_content: "body".into(),
            ..Default::default()
        }];
        assert_eq!(
            override_with_inline_skills(vec![], inline.clone()),
            inline
        );
    }

    /// Adapted coverage for `forkSkillToolSets` (teamloader.go:1104) — no
    /// direct Go teamloader test exists (it is only exercised through
    /// `Load`): a fork skill's declared toolsets build the startable-wrapped
    /// list, unknown refs and creation failures become warnings in
    /// declaration order, and non-fork / toolset-less skills are skipped.
    #[tokio::test]
    async fn fork_skill_tool_sets_builds_wraps_and_warns() {
        let ctx = Context::background();
        let run_config = hermetic_run_config("");
        let expander = EnvExpander::new(run_config.env_provider());

        // `Config` has private fields, so build via Default and mutate.
        let mut cfg = Config::default();
        cfg.toolsets = BTreeMap::from([
            (
                "t1".to_string(),
                Toolset {
                    r#type: "plain".into(),
                    ..Default::default()
                },
            ),
            (
                "t2".to_string(),
                Toolset {
                    r#type: "does-not-exist".into(),
                    ..Default::default()
                },
            ),
        ]);
        let skills = vec![
            Skill {
                name: "triage".into(),
                context: "fork".into(),
                toolsets: vec!["t1".into(), "t2".into(), "missing".into()],
                ..Default::default()
            },
            // Non-fork skill declaring toolsets: skipped entirely.
            Skill {
                name: "inline-skill".into(),
                toolsets: vec!["t1".into()],
                ..Default::default()
            },
            // Fork skill without declared toolsets: skipped.
            Skill {
                name: "no-toolsets".into(),
                context: "fork".into(),
                ..Default::default()
            },
        ];
        let load_opts = LoadOptions::new().with_toolset_registry(merge_test_registry());

        let (result, warnings) = fork_skill_tool_sets(
            &ctx,
            &cfg,
            &AgentConfig::default(),
            &skills,
            ".",
            &run_config,
            "cfg",
            &load_opts,
            &expander,
        )
        .await
        .expect("loads");

        // Declaration order: the create failure (t2) before the unknown ref
        // (missing).
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0].contains("skill triage toolset t2 failed"),
            "{}",
            warnings[0]
        );
        assert!(
            warnings[1].contains("skill triage references unknown toolset missing"),
            "{}",
            warnings[1]
        );
        assert_eq!(result.len(), 1);
        let built = &result["triage"];
        assert_eq!(built.len(), 1);
        // Each built set is startable-wrapped around the raw toolset (Go:
        // `tools.NewStartable`), so the runtime gets lazy single-flight
        // start semantics.
        let startable =
            graph::as_::<StartableToolSet>(&built[0]).expect("built set is startable-wrapped");
        assert_eq!(tool_names(startable.inner()).await, vec!["plain"]);
    }

    // ---- model factory cluster (teamloader.go:714-875) --------------------

    fn cluster_env() -> DynProvider {
        Arc::new(MapEnvProvider::new([
            ("OPENAI_API_KEY", "dummy"),
            ("ANTHROPIC_API_KEY", "dummy"),
        ]))
    }

    fn cluster_run_config(store: Option<Arc<Store>>) -> RuntimeConfig {
        let mut rc = RuntimeConfig::default();
        rc.env_provider_override = Some(cluster_env());
        rc.models_dev_store_override = store;
        rc
    }

    fn cluster_cfg(yaml: &str) -> Config {
        serde_yaml::from_str(yaml).expect("latest config yaml")
    }

    /// `modelsdev.NewDatabaseStore` with `openai/known` capped at 8192 output
    /// tokens (Go teamloader_test.go:268-270).
    fn cluster_store() -> Arc<Store> {
        Arc::new(
            Store::new().with_model(
                new_id("openai", "known"),
                Model {
                    limit: Limit {
                        output: 8192,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
        )
    }

    /// Go `TestAgentModelTokenLimits` (teamloader_test.go:252).
    ///
    /// Adapted (A): Go drives the full `Load` and reads the wired agent's
    /// models; the Rust port drives the cluster fns directly and reads each
    /// provider's base config. Go's `assert.Same(store, ...)` becomes
    /// `models_dev_store().is_some()` — the 8192 assertions already prove
    /// the test store is the one threaded through the options.
    #[tokio::test]
    async fn agent_model_token_limits() {
        let data = r#"models:
  primary:
    provider: openai
    model: known
    max_tokens: 0
    title_model: openai/unknown
    compaction_model: openai/known
agents:
  root:
    model: primary
    fallback:
      models: [openai/known]
"#;
        let store = cluster_store();
        for with_override in [false, true] {
            let cfg = cluster_cfg(data);
            let agent = cfg.agents.lookup("root").unwrap().clone();
            let run_config = cluster_run_config(Some(store.clone()));
            let registry = new_default_registry();
            let model_opts: Vec<ModelOpt> = if with_override {
                vec![options::with_max_tokens(42)]
            } else {
                vec![]
            };
            let want: Vec<i64> = if with_override {
                vec![42, 42, 42, 42]
            } else {
                // primary (max_tokens: 0), fallback (store 8192),
                // title (absent from store -> default), compaction (store).
                vec![0, 8192, 32_000, 8192]
            };

            let ctx = Context::background();
            let mut models: Vec<Arc<dyn ModelProvider>> = get_models_for_agent(
                &ctx,
                &cfg,
                &agent,
                // No "auto" ref in the config; the fn is never called.
                &|| ModelConfig::default(),
                &BTreeSet::new(),
                &run_config,
                &registry,
                &model_opts,
            )
            .await
            .expect("primary models");
            let fallbacks =
                get_fallback_models_for_agent(&ctx, &cfg, &agent, &run_config, &registry, &model_opts)
                    .await
                    .expect("fallback models");
            assert_eq!(fallbacks.len(), 1);
            models.extend(fallbacks);
            models.push(
                get_title_model_for_agent(&ctx, &cfg, &agent, &run_config, &registry, &model_opts)
                    .await
                    .expect("title model build")
                    .expect("title model present"),
            );
            models.push(
                get_compaction_model_for_agent(
                    &ctx,
                    &cfg,
                    &agent,
                    &run_config,
                    &registry,
                    &model_opts,
                )
                .await
                .expect("compaction model build")
                .expect("compaction model present"),
            );
            assert_eq!(models.len(), 4);
            for (i, m) in models.iter().enumerate() {
                let opts = &m.base_config().model_options;
                assert_eq!(opts.max_tokens(), want[i], "model {i}, override={with_override}");
                assert!(
                    opts.models_dev_store().is_some(),
                    "store threaded through, model {i}, override={with_override}"
                );
            }
        }
    }

    /// Go `TestTitleModelResolution/named title model`
    /// (teamloader_test.go:299).
    ///
    /// Adapted (A): the `root.TitleModels(ctx)` ordering assertions (title
    /// model first, agent model as fallback) belong to the AgentBuilder
    /// wiring and stay deferred; this test covers `getTitleModelForAgent`
    /// resolution and construction only.
    #[tokio::test]
    async fn title_model_named() {
        let cfg = cluster_cfg(
            r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    title_model: fast
  fast:
    provider: openai
    model: gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let title = get_title_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("title model")
        .expect("dedicated title model");
        assert_eq!(title.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestTitleModelResolution/inline title model`
    /// (teamloader_test.go:322).
    #[tokio::test]
    async fn title_model_inline() {
        let cfg = cluster_cfg(
            r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    title_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let title = get_title_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("title model")
        .expect("dedicated title model");
        assert_eq!(title.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestTitleModelResolution/no title model`
    /// (teamloader_test.go:372). The `TitleModels` len-1 fallback assertion
    /// is AgentBuilder wiring and stays deferred (see `title_model_named`).
    #[tokio::test]
    async fn title_model_none() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: openai/gpt-4o
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let title = get_title_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("no title model resolves cleanly");
        assert!(title.is_none());
    }

    /// New edge coverage (no direct Go test): an invalid title ref that is
    /// neither a named model nor `provider/model` fails resolution.
    #[tokio::test]
    async fn title_model_invalid_ref_bails() {
        let cfg = cluster_cfg(
            r#"models:
  primary:
    provider: openai
    model: gpt-4o
    title_model: typo
agents:
  root:
    model: primary
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let err = get_title_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .err()
        .expect("expected failure");
        assert!(
            err.to_string()
                .contains("title model 'typo' not found in configuration and is not a valid provider/model format"),
            "{err}"
        );
    }

    /// Go `TestCompactionModelResolution/named compaction model`
    /// (teamloader_test.go:476). The `root.Model()` independence assertion
    /// is AgentBuilder wiring and stays deferred.
    #[tokio::test]
    async fn compaction_model_named() {
        let cfg = cluster_cfg(
            r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_model: fast
  fast:
    provider: openai
    model: gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("compaction model")
        .expect("dedicated compaction model");
        assert_eq!(compaction.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestCompactionModelResolution/inline compaction model`
    /// (teamloader_test.go:499).
    #[tokio::test]
    async fn compaction_model_inline() {
        let cfg = cluster_cfg(
            r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("compaction model")
        .expect("dedicated compaction model");
        assert_eq!(compaction.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestCompactionModelResolution/agent-level compaction model`
    /// (teamloader_test.go:522).
    #[tokio::test]
    async fn compaction_model_agent_level() {
        let cfg = cluster_cfg(
            r#"models:
  fast:
    provider: openai
    model: gpt-4o-mini
agents:
  root:
    model: anthropic/claude-sonnet-5-5
    compaction_model: fast
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("compaction model")
        .expect("dedicated compaction model");
        assert_eq!(compaction.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestCompactionModelResolution/agent-level inline compaction model`
    /// (teamloader_test.go:543).
    #[tokio::test]
    async fn compaction_model_agent_level_inline() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: anthropic/claude-sonnet-5-5
    compaction_model: openai/gpt-4o-mini
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("compaction model")
        .expect("dedicated compaction model");
        assert_eq!(compaction.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestCompactionModelResolution/unknown agent-level compaction model
    /// fails the load` (teamloader_test.go:564). Adapted (A): Go asserts the
    /// error surfaces from `Load`; the port drives the resolver directly.
    #[tokio::test]
    async fn compaction_model_unknown_bails() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: anthropic/claude-sonnet-5-5
    compaction_model: typo
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let err = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .err()
        .expect("expected failure");
        assert!(
            err.to_string().contains("compaction model 'typo' not found"),
            "{err}"
        );
    }

    /// Go `TestCompactionModelResolution/agent-level compaction model
    /// overrides model-level` (teamloader_test.go:576).
    #[tokio::test]
    async fn compaction_model_agent_overrides_model() {
        let cfg = cluster_cfg(
            r#"models:
  primary:
    provider: anthropic
    model: claude-sonnet-5-5
    compaction_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    compaction_model: openai/gpt-4o
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("compaction model")
        .expect("dedicated compaction model");
        assert_eq!(compaction.id().to_string(), "openai/gpt-4o");
    }

    /// Go `TestCompactionModelResolution/provider-level compaction model is
    /// the default` (teamloader_test.go:599).
    #[tokio::test]
    async fn compaction_model_provider_level_default() {
        let cfg = cluster_cfg(
            r#"providers:
  myanthropic:
    provider: anthropic
    compaction_model: openai/gpt-4o-mini
models:
  primary:
    provider: myanthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: primary
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("compaction model")
        .expect("dedicated compaction model");
        assert_eq!(compaction.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestCompactionModelResolution/provider-level compaction model
    /// referencing a named model` (teamloader_test.go:622).
    #[tokio::test]
    async fn compaction_model_provider_level_named() {
        let cfg = cluster_cfg(
            r#"providers:
  myanthropic:
    provider: anthropic
    compaction_model: fast
models:
  primary:
    provider: myanthropic
    model: claude-sonnet-5-5
  fast:
    provider: openai
    model: gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("compaction model")
        .expect("dedicated compaction model");
        assert_eq!(compaction.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestCompactionModelResolution/model-level compaction model
    /// overrides provider-level` (teamloader_test.go:653).
    #[tokio::test]
    async fn compaction_model_model_overrides_provider() {
        let cfg = cluster_cfg(
            r#"providers:
  myanthropic:
    provider: anthropic
    compaction_model: openai/gpt-4o
models:
  primary:
    provider: myanthropic
    model: claude-sonnet-5-5
    compaction_model: openai/gpt-4o-mini
agents:
  root:
    model: primary
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("compaction model")
        .expect("dedicated compaction model");
        assert_eq!(compaction.id().to_string(), "openai/gpt-4o-mini");
    }

    /// Go `TestCompactionModelResolution/no compaction model`
    /// (teamloader_test.go:676).
    #[tokio::test]
    async fn compaction_model_none() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: openai/gpt-4o
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let compaction = get_compaction_model_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("no compaction model resolves cleanly");
        assert!(compaction.is_none());
    }

    /// New edge coverage (no direct Go test): an unknown primary model name
    /// fails with the Go message.
    #[tokio::test]
    async fn models_for_agent_unknown_model_bails() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: typo
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let err = get_models_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &|| ModelConfig::default(),
            &BTreeSet::new(),
            &run_config,
            &registry,
            &[],
        )
        .await
        .err()
        .expect("expected failure");
        assert!(
            err.to_string().contains("model 'typo' not found in configuration"),
            "{err}"
        );
    }

    /// New edge coverage (no direct Go test): `auto` resolves through
    /// `auto_model_fn` (Go teamloader.go:750-753).
    #[tokio::test]
    async fn models_for_agent_auto_uses_auto_model_fn() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: auto
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let models = get_models_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &|| ModelConfig {
                provider: "openai".to_string(),
                model: "gpt-4o-mini".to_string(),
                ..Default::default()
            },
            &BTreeSet::new(),
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("auto models");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id().to_string(), "openai/gpt-4o-mini");
    }

    /// New edge coverage (no direct Go test): a comma-separated model list
    /// builds one provider per ref, in order (Go teamloader.go:747).
    #[tokio::test]
    async fn models_for_agent_comma_list() {
        let cfg = cluster_cfg(
            r#"models:
  primary:
    provider: openai
    model: gpt-4o-mini
  second:
    provider: openai
    model: gpt-5
agents:
  root:
    model: primary,second
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let models = get_models_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &|| ModelConfig::default(),
            &BTreeSet::new(),
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("models");
        let ids: Vec<String> = models.iter().map(|m| m.id().to_string()).collect();
        assert_eq!(ids, vec!["openai/gpt-4o-mini", "openai/gpt-5"]);
    }

    /// New edge coverage (no direct Go test): an unparseable fallback ref
    /// fails with the Go message.
    #[tokio::test]
    async fn fallback_model_invalid_ref_bails() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: openai/gpt-4o
    fallback:
      models: [typo]
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let err = get_fallback_models_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .err()
        .expect("expected failure");
        assert!(
            err.to_string().contains(
                "fallback model 'typo' not found in configuration and is not a valid provider/model format"
            ),
            "{err}"
        );
    }

    /// New edge coverage (no direct Go test): no fallback config yields an
    /// empty list (Go returns a nil slice; see ledger deviation).
    #[tokio::test]
    async fn fallback_models_empty_without_config() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: openai/gpt-4o
    instruction: test
"#,
        );
        let agent = cfg.agents.lookup("root").unwrap().clone();
        let run_config = cluster_run_config(None);
        let registry = new_default_registry();

        let models = get_fallback_models_for_agent(
            &Context::background(),
            &cfg,
            &agent,
            &run_config,
            &registry,
            &[],
        )
        .await
        .expect("fallback models");
        assert!(models.is_empty());
    }

    /// Go `TestIsThinkingBudgetDisabled` (teamloader_test.go:998, 9 table
    /// cases).
    ///
    /// Adapted (A): the Go test lives in the teamloader package but
    /// exercises the config crate's method. Go's nil receiver becomes
    /// `budget_is_disabled(None)` — the exact `budget == nil ||
    /// budget.IsDisabled()` call-site pattern `ruagent-model` mirrors.
    #[test]
    fn is_thinking_budget_disabled() {
        use ruagent_config::latest::ThinkingBudget;
        use ruagent_model::config::budget_is_disabled;

        let cases: Vec<(&str, Option<ThinkingBudget>, bool)> = vec![
            ("nil budget", None, false),
            (
                "Tokens=0 (disabled)",
                Some(ThinkingBudget {
                    tokens: 0,
                    ..Default::default()
                }),
                true,
            ),
            (
                "Effort=none (disabled)",
                Some(ThinkingBudget {
                    effort: "none".into(),
                    ..Default::default()
                }),
                true,
            ),
            (
                "Tokens=8192 (enabled)",
                Some(ThinkingBudget {
                    tokens: 8192,
                    ..Default::default()
                }),
                false,
            ),
            (
                "Effort=medium (enabled)",
                Some(ThinkingBudget {
                    effort: "medium".into(),
                    ..Default::default()
                }),
                false,
            ),
            (
                "Effort=high (enabled)",
                Some(ThinkingBudget {
                    effort: "high".into(),
                    ..Default::default()
                }),
                false,
            ),
            (
                "Effort=low (enabled)",
                Some(ThinkingBudget {
                    effort: "low".into(),
                    ..Default::default()
                }),
                false,
            ),
            (
                "Tokens=-1 (dynamic)",
                Some(ThinkingBudget {
                    tokens: -1,
                    ..Default::default()
                }),
                false,
            ),
            (
                "Tokens=0 with Effort=medium",
                Some(ThinkingBudget {
                    tokens: 0,
                    effort: "medium".into(),
                }),
                false,
            ),
        ];
        for (name, budget, expected) in cases {
            assert_eq!(budget_is_disabled(budget.as_ref()), expected, "{name}");
        }
    }

    // ---- check_resolved_models ---------------------------------------------

    /// anthropic-only registry mirroring Go `strictTestOpts`
    /// (strict_test.go:41): `provider.NewRegistry(map[string]provider.Factory
    /// {"anthropic": provider.Adapt(anthropic.NewClient)})`.
    fn anthropic_only_registry() -> Arc<Registry> {
        Registry::new(HashMap::from([(
            "anthropic".to_string(),
            adapt(anthropic::new_client),
        )]))
    }

    /// Go `strictTestOpts` (strict_test.go:41) toolset half: a registry with
    /// only the `think` creator. Go wires the real `think.CreateToolSet`;
    /// the strict audit only consults `Has`, and the creator never runs in
    /// these tests, so the test-local stub stands in.
    fn think_only_toolset_registry() -> Arc<dyn ToolsetRegistry> {
        new_toolset_registry(HashMap::from([("think".to_string(), stub_creator())]))
    }

    /// Go `TestLoadStrict_ResolvesAutoModelProvider` (strict_test.go:118).
    ///
    /// Adapted (A): Go drives the full `Load` with only OPENAI_API_KEY set so
    /// `auto` lands on openai, which the anthropic-only registry cannot
    /// serve. Here the fn is driven directly with the injected `auto_model`
    /// closure (Go's own injection seam, teamloader.go:413 — Go wraps the
    /// `AutoModelConfig` call in a `sync.OnceValue`; `auto_model_config` has
    /// since landed in configload, and the seam stays a plain closure until
    /// the `Load` call site wires it).
    #[test]
    fn check_resolved_models_rejects_auto_landing_on_unregistered_provider() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: auto
    instruction: hi
"#,
        );
        let load_opts =
            LoadOptions::new().with_provider_registry(Some(anthropic_only_registry()));
        let auto = || ModelConfig {
            provider: "openai".to_string(),
            model: "gpt-4o-mini".to_string(),
            ..Default::default()
        };

        let err = check_resolved_models(&cfg, &BTreeMap::new(), &load_opts, &auto)
            .expect_err("expected rejection");
        assert!(
            err.to_string().contains(
                "provider \"openai\" at agents.root.model (auto → openai/gpt-4o-mini)"
            ),
            "{err}"
        );
    }

    /// Go `TestLoadStrict_ChecksResolvedFirstAvailable` (strict_test.go:221,
    /// 2 subtests).
    ///
    /// Adapted (A): drives the fn directly with the post-resolution model
    /// entry — Load expands first_available selectors before this check runs
    /// (teamloader.go:419). Subtest 1's selector lands on anthropic
    /// (registered → passes); subtest 2's lands on openai (unregistered →
    /// rejected with the first_available location).
    #[test]
    fn check_resolved_models_checks_resolved_first_available() {
        let mut cfg = cluster_cfg(
            r#"models:
  pick:
    first_available:
      - openai/gpt-4o
      - anthropic/claude-sonnet-5-5
agents:
  root:
    model: pick
    instruction: hi
"#,
        );
        let selectors = BTreeMap::from([("pick".to_string(), true)]);
        let load_opts =
            LoadOptions::new().with_provider_registry(Some(anthropic_only_registry()));
        let auto = || ModelConfig::default();

        // "selector landing on a registered provider passes" (:236).
        cfg.models
            .get_mut("pick")
            .expect("pick model")
            .provider = "anthropic".to_string();
        cfg.models
            .get_mut("pick")
            .expect("pick model")
            .model = "claude-sonnet-5-5".to_string();
        assert!(check_resolved_models(&cfg, &selectors, &load_opts, &auto).is_ok());

        // "selector landing on an unregistered provider is rejected" (:245).
        let pick = cfg.models.get_mut("pick").expect("pick model");
        pick.provider = "openai".to_string();
        pick.model = "gpt-4o".to_string();
        let err = check_resolved_models(&cfg, &selectors, &load_opts, &auto)
            .expect_err("expected rejection");
        assert!(
            err.to_string()
                .contains("provider \"openai\" at models.pick (first_available → openai/gpt-4o)"),
            "{err}"
        );
    }

    /// New edge coverage (no direct Go test): agents with a harness skip the
    /// auto resolution entirely (strict.go:35-37); the injected closure must
    /// never run. `LoadOptions::new()` carries an empty provider registry, so
    /// any recorded requirement would be rejected — a pass proves the skip.
    #[test]
    fn check_resolved_models_skips_harness_agents() {
        let cfg = cluster_cfg(
            r#"agents:
  root:
    model: auto
    harness:
      type: claude-code
    instruction: hi
"#,
        );
        let load_opts = LoadOptions::new();
        let auto = || -> ModelConfig {
            panic!("auto_model must not resolve harness agents")
        };

        assert!(check_resolved_models(&cfg, &BTreeMap::new(), &load_opts, &auto).is_ok());
    }

    /// New edge coverage (no direct Go test): a first_available name with no
    /// provider set — including a name missing from `models` entirely, where
    /// Go's map read yields the zero value (strict.go:24-27) — is skipped.
    #[test]
    fn check_resolved_models_skips_providerless_first_available() {
        let mut cfg = Config::default();
        cfg.models =
            [("empty".to_string(), ModelConfig::default())]
                .into_iter()
                .collect();
        let selectors = BTreeMap::from([
            ("empty".to_string(), true),
            ("ghost".to_string(), true),
        ]);
        let load_opts = LoadOptions::new();
        let auto = || ModelConfig::default();

        assert!(check_resolved_models(&cfg, &selectors, &load_opts, &auto).is_ok());
    }

    /// New edge coverage (no direct Go test): every `auto` occurrence in a
    /// comma-separated model list records its own location (strict.go:37-45),
    /// while non-auto names contribute nothing.
    #[test]
    fn check_resolved_models_records_each_auto_occurrence() {
        let load_opts = LoadOptions::new();
        let auto = || ModelConfig {
            provider: "openai".to_string(),
            model: "gpt-4o-mini".to_string(),
            ..Default::default()
        };

        let plain = cluster_cfg(
            r#"agents:
  root:
    model: openai/gpt-4o
    instruction: hi
"#,
        );
        assert!(
            check_resolved_models(&plain, &BTreeMap::new(), &load_opts, &auto).is_ok(),
            "non-auto model names contribute no provider requirement"
        );

        let doubled = cluster_cfg(
            r#"agents:
  root:
    model: "auto,auto"
    instruction: hi
"#,
        );
        let err = check_resolved_models(&doubled, &BTreeMap::new(), &load_opts, &auto)
            .expect_err("expected rejection");
        let loc = "agents.root.model (auto → openai/gpt-4o-mini)";
        assert_eq!(err.to_string().matches(loc).count(), 2, "{err}");
    }

    // ---- resolve_models (teamloader.go:381-421, the model-resolution stage) ----
    //
    // Go has no direct tests for this stage — every Go test drives it through
    // `Load` (ledgered deferred). These adaptations drive the staged fn
    // directly with hermetic inputs: one per leg, plus the ordering
    // guarantees the stage provides.

    /// Assemble the `PreparedConfig` `resolve_models` consumes: hermetic
    /// empty env, no models.dev store (the nil-store path skips alias
    /// resolution, like Go), and the given selector snapshot.
    fn prepared_stage(cfg_yaml: &str, selectors: &[&str]) -> PreparedConfig {
        let run_config = test_runtime_config();
        let env = run_config.env_provider();
        PreparedConfig {
            cfg: cluster_cfg(cfg_yaml),
            run_config,
            env,
            models_store: None,
            first_available_selectors: selectors.iter().map(|name| (*name).to_string()).collect(),
        }
    }

    /// Stub for Go's `dmrmodels.ListModels` behind the `DmrModelLister` seam
    /// (Go wires the real lister at teamloader.go:393; the stub keeps these
    /// tests from shelling out to `docker model`).
    struct StubDmrLister(Vec<String>);

    #[async_trait]
    impl DmrModelLister for StubDmrLister {
        async fn list(&self, _ctx: &Context) -> Result<Vec<String>> {
            Ok(self.0.clone())
        }
    }

    /// A plain config with no selectors: nothing resolves, nothing is
    /// preferred local, context windows are valid, and the only model has a
    /// custom base URL so no credential is needed (the same shape Go's
    /// context_window_test.go uses for its passing subtests).
    #[tokio::test]
    async fn resolve_models_happy_path_changes_nothing() {
        let ctx = Context::background();
        let mut prepared = prepared_stage(
            r#"models:
  m:
    provider: openai
    model: custom
    base_url: https://provider.example.test/v1
agents:
  root:
    model: m
    instruction: hi
"#,
            &[],
        );
        let load_opts = LoadOptions::new();
        let auto = || ModelConfig::default();
        let fallbacks = resolve_models(&ctx, &mut prepared, &load_opts, &auto, None)
            .await
            .expect("plain config resolves");
        assert!(fallbacks.is_empty());
        // The models section is untouched: no selector, no DMR preference.
        assert_eq!(
            prepared.cfg.models.get("m").expect("model m").model,
            "custom"
        );
    }

    /// Go teamloader.go:388-393 — a selector that fell back to DMR prefers a
    /// model the user already pulled (here under a non-default tag, matched
    /// on the repository) over forcing an on-demand pull of the default.
    #[tokio::test]
    async fn resolve_models_prefers_pulled_dmr_model() {
        let ctx = Context::background();
        let mut prepared = prepared_stage(
            r#"models:
  pick:
    provider: dmr
    model: ai/qwen3
agents:
  root:
    model: pick
    instruction: hi
"#,
            &["pick"],
        );
        let lister = StubDmrLister(vec!["ai/qwen3:Q4_K_M".to_string()]);
        let load_opts = LoadOptions::new();
        let auto = || ModelConfig::default();
        let fallbacks = resolve_models(&ctx, &mut prepared, &load_opts, &auto, Some(&lister))
            .await
            .expect("DMR preference resolves");
        assert!(fallbacks.is_empty(), "{fallbacks:?}");
        assert_eq!(
            prepared.cfg.models.get("pick").expect("pick").model,
            "ai/qwen3:Q4_K_M"
        );
    }

    /// The returned set names selectors with no usable local model (Go
    /// teamloader.go:390-392), so a later initialization failure surfaces a
    /// "no model available" fallback rather than an opaque pull error; the
    /// configured default is kept.
    #[tokio::test]
    async fn resolve_models_reports_dmr_selectors_without_local_model() {
        let ctx = Context::background();
        let mut prepared = prepared_stage(
            r#"models:
  pick:
    provider: dmr
    model: ai/qwen3
agents:
  root:
    model: pick
    instruction: hi
"#,
            &["pick"],
        );
        let lister = StubDmrLister(Vec::new());
        let load_opts = LoadOptions::new();
        let auto = || ModelConfig::default();
        let fallbacks = resolve_models(&ctx, &mut prepared, &load_opts, &auto, Some(&lister))
            .await
            .expect("empty local list resolves");
        assert_eq!(fallbacks, BTreeSet::from(["pick".to_string()]));
        assert_eq!(
            prepared.cfg.models.get("pick").expect("pick").model,
            "ai/qwen3"
        );
    }

    /// Go teamloader.go:398 — context windows are validated inside the
    /// stage; a model-level `context_size` on a non-DMR provider is rejected
    /// before any provider is built (Go context_window_test.go's shapes
    /// drive the same validation through `Load`).
    #[tokio::test]
    async fn resolve_models_rejects_invalid_context_window() {
        let ctx = Context::background();
        let mut prepared = prepared_stage(
            r#"models:
  m:
    provider: openai
    model: custom
    base_url: https://provider.example.test/v1
    provider_opts:
      context_size: 8192
agents:
  root:
    model: m
    instruction: hi
"#,
            &[],
        );
        let load_opts = LoadOptions::new();
        let auto = || ModelConfig::default();
        let err = resolve_models(&ctx, &mut prepared, &load_opts, &auto, None)
            .await
            .expect_err("expected context-window rejection");
        assert!(
            err.to_string().contains("only used by the dmr provider"),
            "{err}"
        );
    }

    /// Go teamloader.go:410 — `CheckRequiredEnvVars` runs inside the stage
    /// before the strict resolved-model check (:419), so a missing
    /// credential surfaces here. (The fn itself is covered by the configload
    /// port; this pins the stage wiring.)
    #[tokio::test]
    async fn resolve_models_rejects_missing_model_credentials() {
        let ctx = Context::background();
        let mut prepared = prepared_stage(
            r#"models:
  main:
    provider: openai
    model: gpt-4o
agents:
  root:
    model: main
    instruction: hi
"#,
            &[],
        );
        let load_opts = LoadOptions::new();
        let auto = || ModelConfig::default();
        let err = resolve_models(&ctx, &mut prepared, &load_opts, &auto, None)
            .await
            .expect_err("expected missing-credential failure");
        assert!(err.to_string().contains("OPENAI_API_KEY"), "{err}");
    }

    /// Go `TestLoadStrict_ResolvesAutoModelProvider` (strict_test.go:118) at
    /// stage level: only the anthropic registry is registered and `auto`
    /// lands on openai, so the strict resolved-model check (:419) rejects —
    /// and everything before it passes (`auto` contributes no env
    /// requirement), pinning the stage ordering.
    #[tokio::test]
    async fn resolve_models_strict_check_runs_after_env_check() {
        let ctx = Context::background();
        let mut prepared = prepared_stage(
            r#"agents:
  root:
    model: auto
    instruction: hi
"#,
            &[],
        );
        let load_opts = LoadOptions::new()
            .with_provider_registry(Some(anthropic_only_registry()))
            .with_strict(std::iter::empty());
        let auto = || ModelConfig {
            provider: "openai".to_string(),
            model: "gpt-4o-mini".to_string(),
            ..Default::default()
        };
        let err = resolve_models(&ctx, &mut prepared, &load_opts, &auto, None)
            .await
            .expect_err("expected strict rejection");
        assert!(
            err.to_string()
                .contains("provider \"openai\" at agents.root.model (auto → openai/gpt-4o-mini)"),
            "{err}"
        );
    }

    // ---- DisposalRegistry / dispose_created_tools ---------------------------
    //
    // Go has no direct tests for `disposalRegistry`/`disposeCreatedTools`
    // (workspace_disposal_test.go and workspace_failure_test.go drive them
    // through `Load`, ledgered deferred); these are extra edge coverage for
    // the staged seam.

    /// Inner registry that creates `MockToolSet`s, records agent names, and
    /// optionally fails.
    #[derive(Default)]
    struct RecordingRegistry {
        calls: Mutex<Vec<String>>,
        fail: bool,
    }

    #[async_trait]
    impl ToolsetRegistry for RecordingRegistry {
        async fn create_tool(
            &self,
            _ctx: &Context,
            _toolset: &Toolset,
            _parent_dir: &str,
            _run_config: &RuntimeConfig,
            agent_name: &str,
        ) -> Result<Arc<dyn ToolSet>> {
            self.calls.lock().expect("calls mutex").push(agent_name.to_string());
            if self.fail {
                return Err(anyhow::anyhow!("creation failed").into());
            }
            Ok(Arc::new(MockToolSet::with_tools(Vec::new())))
        }

        fn has(&self, toolset_type: &str) -> bool {
            toolset_type == "mock"
        }
    }

    /// A `Closer` toolset counting `close` calls (Go's dispose closes
    /// `Closer` toolsets — disposal.rs:290).
    #[derive(Default)]
    struct CountingCloser(std::sync::atomic::AtomicUsize);

    #[async_trait]
    impl ToolSet for CountingCloser {
        async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(Vec::new())
        }

        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            ruagent_tools::provide_caps!(self, cap, dyn Closer)
        }
    }

    #[async_trait]
    impl Closer for CountingCloser {
        async fn close(&self) -> Result<()> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    fn disposal_toolset() -> Toolset {
        Toolset {
            r#type: "mock".to_string(),
            ..Default::default()
        }
    }

    /// Go `disposalRegistry.CreateTool` (:1405): wraps the created toolset in
    /// a `NewStartable` owner, records it, returns the owner; `Has` delegates
    /// to the inner registry.
    #[tokio::test]
    async fn disposal_registry_wraps_and_records_owners() {
        let inner = Arc::new(RecordingRegistry::default());
        let registry = DisposalRegistry::new(inner.clone());

        let created_tool = registry
            .create_tool(
                &Context::background(),
                &disposal_toolset(),
                "",
                &RuntimeConfig::default(),
                "root",
            )
            .await
            .expect("create");
        let owner = graph::as_::<StartableToolSet>(&created_tool).expect("owner is startable");
        let recorded = registry.created();
        assert_eq!(recorded.len(), 1);
        assert!(Arc::ptr_eq(&recorded[0], &owner), "returned owner is recorded");

        assert!(registry.has("mock"));
        assert!(!registry.has("shell"));
        assert_eq!(
            inner.calls.lock().expect("calls mutex").as_slice(),
            ["root"]
        );
    }

    /// Go (:1406): an inner creation failure propagates and records nothing.
    #[tokio::test]
    async fn disposal_registry_propagates_creation_error() {
        let registry = DisposalRegistry::new(Arc::new(RecordingRegistry {
            fail: true,
            ..Default::default()
        }));

        match registry
            .create_tool(
                &Context::background(),
                &disposal_toolset(),
                "",
                &RuntimeConfig::default(),
                "root",
            )
            .await
        {
            Err(e) => assert!(e.to_string().contains("creation failed"), "{e}"),
            Ok(_) => panic!("expected failure"),
        }
        assert!(registry.created().is_empty());
    }

    /// Go `disposeCreatedTools` (:1415): every recorded owner is disposed —
    /// each `Closer` toolset behind an owner is closed exactly once.
    #[tokio::test]
    async fn dispose_created_tools_closes_every_owner() {
        let first = Arc::new(CountingCloser::default());
        let second = Arc::new(CountingCloser::default());
        let created = vec![
            StartableToolSet::new(first.clone(), StartableOpts::default()),
            StartableToolSet::new(second.clone(), StartableOpts::default()),
        ];

        dispose_created_tools(&Context::background(), &created)
            .await
            .expect("dispose");
        use std::sync::atomic::Ordering;
        assert_eq!(first.0.load(Ordering::SeqCst), 1);
        assert_eq!(second.0.load(Ordering::SeqCst), 1);
    }

    /// Go (:1421): an empty owner list disposes cleanly (rollback with no
    /// creations recorded).
    #[tokio::test]
    async fn dispose_created_tools_empty_is_ok() {
        dispose_created_tools(&Context::background(), &[])
            .await
            .expect("dispose");
    }

    // ---- external-agent depth context ---------------------------------------

    /// Go `TestExternalDepthContext` (teamloader_test.go:1225, 3 assertions).
    ///
    /// Ported 1:1 (P): a pure context round-trip — no `Load`, no
    /// `loadExternalAgent`. Go's nested-override case relies on context-key
    /// shadowing; [`Context::with_value`] is documented "a later value of
    /// the same type shadows the earlier one" — same semantics.
    #[test]
    fn external_depth_context() {
        // Default depth is 0
        let ctx = Context::background();
        assert_eq!(external_depth_from_context(&ctx), 0);

        // Setting depth works
        let ctx = context_with_external_depth(&ctx, 3);
        assert_eq!(external_depth_from_context(&ctx), 3);

        // Nested overrides
        let ctx = context_with_external_depth(&ctx, 7);
        assert_eq!(external_depth_from_context(&ctx), 7);
    }
}