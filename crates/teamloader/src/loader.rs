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
//!
//! The full `Load` / `LoadWithConfig` pipeline stays blocked on the sibling
//! crates listed in `docs/port/teamloader.md`; these are the portable parts
//! of `teamloader.go`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use ruagent_config::latest::{AgentConfig, BudgetConfig, Config, ModelConfig, ProviderConfig};
use ruagent_config::versions::VersionRegistrar;
use ruagent_configload::config::requirements::{requires, Feature};
use ruagent_configload::config::{
    apply_model_overrides, load as load_config, merge_agent_hooks, merge_global_providers,
    merge_hooks, DynSource, LoadOptions as ConfigLoadOptions, RuntimeConfig,
};
use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Result};
use ruagent_model::provider::factory::Registry;
use ruagent_model::provider::options::Opt as ModelOpt;
use ruagent_platform::environment::{DynProvider, Provider};
use ruagent_platform::modelsdev::Store;
use ruagent_runtime::team::Team;

use crate::expander::{Expander, EnvExpander};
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
pub type DeferredFactory = Arc<dyn Fn() -> Box<dyn DeferredToolSet> + Send + Sync>;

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
/// Go keeps this unexported; the `Load` pipeline (same crate) will call it
/// once the sibling gaps close — tests exercise it until then.
#[allow(dead_code)]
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
/// Stops before :384 (`ResolveFirstAvailableModels` and the rest of the
/// model-resolution pipeline), which is blocked on the sibling gaps in
/// `docs/port/teamloader.md`. Deviations: Go's otel span attributes
/// (:305-310) are skipped, and the `gateway.Prefetch` kick-off (:364-366)
/// is deferred — it is a latency-only optimization whose consumer (toolset
/// creation) lives in the blocked-back half.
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

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_config::latest::{Agents, ModelConfig, Toolset};
    use ruagent_config::types::Commands;
    use ruagent_configload::config::{new_bytes_source, EncryptedConfigSource, Source};
    use ruagent_core::Context;
    use ruagent_platform::environment::MapEnvProvider;
    use std::collections::HashMap;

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
}