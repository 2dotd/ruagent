//! Port of docker-agent `pkg/agent/{agent,opts}.go`.
//!
//! Deviations (Rust ownership):
//! - Go builds the agent graph with mutable pointers (`WithSubAgents` also
//!   sets the child's parents). Here agents are `Arc<Agent>`; parents are
//!   `Weak` back-references recorded when a parent is built.
//! - Functional `Opt`s become [`AgentBuilder`] `with_*` methods with the
//!   same names and defaults.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use futures::future::BoxFuture;
use rand::Rng;
use ruagent_core::provider::Provider;
use ruagent_core::tools::{Tool, ToolSet, as_cap};
use ruagent_core::{Context, Result};
use ruagent_platform::evaluator::Evaluator;

use crate::compaction::Threshold;
use ruagent_config::latest::{
    HarnessConfig, HooksConfig, SafetyMode, StreamIdleTimeout, StructuredOutput,
};
use ruagent_config::types::Commands;
use ruagent_platform::cache::Cache;
use ruagent_tools::builtin::structuredoutput::OutputTool;
use ruagent_tools::capabilities::Catalog;
use ruagent_tools::graph::as_;
use ruagent_tools::named::describe_toolset;
use ruagent_tools::start_coordinator::{StartOutcome, StartOutcomeKind};
use ruagent_tools::startable::{DEFAULT_START_TIMEOUT, StartableOpts, StartableToolSet};

mod workspace;

#[cfg(test)]
mod agent_test;
#[cfg(test)]
mod catalog_test;
#[cfg(test)]
mod opts_test;
#[cfg(test)]
mod runnable_test;

/// Shared, swappable per-session model list (pointer identity is the CAS token).
type OverrideModels = Arc<Vec<Arc<dyn Provider>>>;

/// Go's working-dir factory (`agent.go:68`): builds a fresh agent for a
/// workspace directory. Async so teamloader's toolset creation can await;
/// the `'static` future takes an owned `Context` (cheap `Arc` clone).
pub type WorkingDirFactory =
    Arc<dyn Fn(Context, String) -> BoxFuture<'static, Result<Arc<Agent>>> + Send + Sync>;

/// Go `agent.Routing` (agent.go:762): the routing targets of an agent's
/// `before_agent_run` / `after_agent_complete` control hooks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Routing {
    pub allowed_agents: Vec<String>,
    pub default_agent: String,
}

impl Routing {
    /// Go `Routing.Allows`: exact membership in `AllowedAgents`.
    pub fn allows(&self, name: &str) -> bool {
        self.allowed_agents.iter().any(|a| a == name)
    }
}

pub struct Agent {
    name: String,
    description: String,
    welcome_message: String,
    instruction: String,
    /// Go `toolsets []*tools.StartableToolSet`: every entry behind its
    /// lifecycle owner ([`startable_owner`], Go `WithToolSets`).
    toolsets: RwLock<Vec<Arc<StartableToolSet>>>,
    /// Go `reportedCollisions` (guarded by `collisionsMu`).
    reported_collisions: Mutex<HashSet<String>>,
    models: Vec<Arc<dyn Provider>>,
    fallback_models: Vec<Arc<dyn Provider>>,
    fallback_retries: i32,
    fallback_cooldown: Duration,
    compaction_threshold: f64,
    compaction_threshold_tokens: i64,
    session_compaction_off: bool,
    model_overrides: RwLock<Option<OverrideModels>>,
    // Go holds these as plain fields mutated through pointers, which makes
    // graph cycles free. Rust agents are immutable behind `Arc`, so the
    // links live behind locks: `Team::for_working_dir` replaces them in
    // place (see `Agent::relink_workspace_graph`) without uniqueness or
    // clone-rebuild games that cycles would defeat.
    sub_agents: RwLock<Vec<Arc<Agent>>>,
    handoffs: RwLock<Vec<Arc<Agent>>>,
    force_handoff: RwLock<Option<Arc<Agent>>>,
    routing: RwLock<Routing>,
    parents: RwLock<Vec<Weak<Agent>>>,
    add_date: bool,
    add_environment_info: bool,
    add_description_parameter: bool,
    max_iterations: i32,
    max_consecutive_tool_calls: i32,
    max_old_tool_call_tokens: i32,
    max_tool_result_tokens: i32,
    num_history_items: i32,
    tools: Vec<Tool>,
    hooks: Option<HooksConfig>,
    /// Go `evaluators map[string]evaluator.Evaluator` (agent.go): `None` =
    /// unbound — team-level evaluators may apply; `Some(map)` = a bound
    /// (possibly empty) scope that disables team fallback (see
    /// [`Agent::has_evaluator_scope`]).
    evaluators: Option<HashMap<String, Arc<dyn Evaluator>>>,
    pending_warnings: std::sync::Mutex<Vec<String>>,
    title_model: Option<Arc<dyn Provider>>,
    compaction_model: Option<Arc<dyn Provider>>,
    redact_secrets: bool,
    stream_idle_timeout: Option<StreamIdleTimeout>,
    safety: SafetyMode,
    add_prompt_files: Vec<String>,
    add_prompt_files_depth: i32,
    commands: Commands,
    harness: Option<HarnessConfig>,
    // Go `atomic.Pointer[string]` (agent.go:64); Mutex is the Rust stand-in.
    harness_effort: std::sync::Mutex<Option<String>>,
    structured_output: Option<StructuredOutput>,
    /// Go `structuredOutputTool` (`sync.OnceValues`): the tool-mode output
    /// tool compiled on first use. Opts apply before `build`, so every built
    /// agent starts with an empty cache (Go's reset in `WithStructuredOutput`).
    structured_output_tool: OnceLock<std::result::Result<Option<Arc<OutputTool>>, String>>,
    cache: Option<Arc<Cache>>,
    // Go `workingDirFactory` (agent.go:68); W4a is sync, W4b migrates to async.
    working_dir_factory: Option<WorkingDirFactory>,
    // Go `ownedToolsets` (agent.go:32): lazily started toolsets owned for
    // disposal, not listed as agent tools.
    owned_toolsets: Vec<Arc<StartableToolSet>>,
}

impl std::fmt::Debug for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Agent")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Go `ModelOverrideSnapshot`: identity of the stored override for CAS restore.
#[derive(Clone, Default)]
pub struct ModelOverrideSnapshot(Option<Arc<Vec<Arc<dyn Provider>>>>);

impl ModelOverrideSnapshot {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Go `snapshot == other`: identity of the stored override.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        same_ptr(&self.0, &other.0)
    }
}

fn same_ptr(
    a: &Option<Arc<Vec<Arc<dyn Provider>>>>,
    b: &Option<Arc<Vec<Arc<dyn Provider>>>>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        _ => false,
    }
}

impl Agent {
    /// Go `agent.New(name, prompt, opts...)`.
    pub fn builder(name: impl Into<String>, instruction: impl Into<String>) -> AgentBuilder {
        AgentBuilder::new(name.into(), instruction.into())
    }

    pub fn new(name: impl Into<String>, instruction: impl Into<String>) -> Arc<Agent> {
        Self::builder(name, instruction).build()
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn welcome_message(&self) -> &str {
        &self.welcome_message
    }
    pub fn instruction(&self) -> &str {
        &self.instruction
    }
    pub fn add_date(&self) -> bool {
        self.add_date
    }
    pub fn add_environment_info(&self) -> bool {
        self.add_environment_info
    }
    pub fn add_description_parameter(&self) -> bool {
        self.add_description_parameter
    }
    pub fn max_iterations(&self) -> i32 {
        self.max_iterations
    }
    pub fn max_consecutive_tool_calls(&self) -> i32 {
        self.max_consecutive_tool_calls
    }
    pub fn max_old_tool_call_tokens(&self) -> i32 {
        self.max_old_tool_call_tokens
    }
    pub fn max_tool_result_tokens(&self) -> i32 {
        self.max_tool_result_tokens
    }
    pub fn num_history_items(&self) -> i32 {
        self.num_history_items
    }
    pub fn redact_secrets(&self) -> bool {
        self.redact_secrets
    }
    pub fn stream_idle_timeout(&self) -> Option<StreamIdleTimeout> {
        self.stream_idle_timeout
    }
    pub fn safety(&self) -> SafetyMode {
        self.safety.clone()
    }
    pub fn add_prompt_files(&self) -> &[String] {
        &self.add_prompt_files
    }
    pub fn add_prompt_files_depth(&self) -> i32 {
        self.add_prompt_files_depth
    }
    pub fn commands(&self) -> &Commands {
        &self.commands
    }
    /// Go `Harness` (agent.go:420): the config with the runtime effort
    /// override applied. Go shares the stored pointer when no override is
    /// set; the Rust getter hands out a clone.
    pub fn harness(&self) -> Option<HarnessConfig> {
        let base = self.harness.as_ref()?;
        let effort = self.harness_effort.lock().unwrap();
        let mut cfg = base.clone();
        if let Some(e) = effort.as_ref() {
            cfg.effort = e.clone();
        }
        Some(cfg)
    }
    /// Go `SetHarnessEffort` (agent.go:434).
    pub fn set_harness_effort(&self, effort: String) {
        *self.harness_effort.lock().unwrap() = Some(effort);
    }
    /// Go `HasHarness` (agent.go:441).
    pub fn has_harness(&self) -> bool {
        self.harness.is_some()
    }
    /// Go `HarnessType` (agent.go:444): empty when not harness-backed.
    pub fn harness_type(&self) -> &str {
        self.harness
            .as_ref()
            .map(|h| h.r#type.as_str())
            .unwrap_or("")
    }
    pub fn title_model(&self) -> Option<Arc<dyn Provider>> {
        self.title_model.clone()
    }
    pub fn compaction_model(&self) -> Option<Arc<dyn Provider>> {
        self.compaction_model.clone()
    }
    /// Go `StructuredOutput` (agent.go:475).
    pub fn structured_output(&self) -> Option<&StructuredOutput> {
        self.structured_output.as_ref()
    }
    /// Go `StructuredOutputTool` (agent.go:483): the compiled tool-mode
    /// output tool, built once and shared; `None` without tool-mode
    /// structured output. A schema compile error is cached and returned on
    /// every call.
    pub fn structured_output_tool(&self) -> Result<Option<Arc<OutputTool>>> {
        self.structured_output_tool
            .get_or_init(|| {
                if !StructuredOutput::tool_mode(self.structured_output.as_ref()) {
                    return Ok(None);
                }
                OutputTool::new(self.structured_output.as_ref()).map(|t| Some(Arc::new(t)))
            })
            .clone()
            .map_err(|e| ruagent_core::Error::Other(anyhow::anyhow!(e)))
    }
    pub fn cache(&self) -> Option<&Cache> {
        self.cache.as_deref()
    }
    /// Go `SubAgents` (agent.go:186): Go hands out the slice (shared
    /// backing); the Rust getter clones the `Arc` handles — cheap, and the
    /// rebind replaces the whole vector behind the lock.
    pub fn sub_agents(&self) -> Vec<Arc<Agent>> {
        self.sub_agents.read().unwrap().clone()
    }
    pub fn has_sub_agents(&self) -> bool {
        !self.sub_agents.read().unwrap().is_empty()
    }
    /// Go `Handoffs` (agent.go:191): clone semantics as [`Agent::sub_agents`].
    pub fn handoffs(&self) -> Vec<Arc<Agent>> {
        self.handoffs.read().unwrap().clone()
    }
    /// Go `ForceHandoff` (agent.go:198).
    pub fn force_handoff(&self) -> Option<Arc<Agent>> {
        self.force_handoff.read().unwrap().clone()
    }
    /// Go `Routing` (agent.go:203): Go returns the struct by value (the
    /// `AllowedAgents` slice header shared); the Rust getter clones the
    /// vector so callers can never write through to the stored routing.
    pub fn routing(&self) -> Routing {
        self.routing.read().unwrap().clone()
    }
    pub fn parents(&self) -> Vec<Arc<Agent>> {
        self.parents
            .read()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }
    pub fn hooks(&self) -> Option<&HooksConfig> {
        self.hooks.as_ref()
    }
    /// Go `Agent.Evaluator` (agent.go:460): the agent-scoped client for
    /// `name`, when the scope binds one.
    pub fn evaluator(&self, name: &str) -> Option<Arc<dyn Evaluator>> {
        self.evaluators.as_ref()?.get(name).cloned()
    }
    /// Go `Agent.HasEvaluatorScope` (agent.go:467): distinguishes a bound
    /// (possibly empty) source scope from a programmatic agent that may use
    /// team-level evaluators.
    pub fn has_evaluator_scope(&self) -> bool {
        self.evaluators.is_some()
    }
    /// Go `ToolSets`: the agent's toolsets, each behind its lifecycle owner.
    /// Go can apply `WithAdditionalToolSets` to an already-built agent; the
    /// lock preserves that session-scoped extension point for ACP client MCP
    /// servers.
    pub fn tool_sets(&self) -> Vec<Arc<dyn ToolSet>> {
        self.toolsets
            .read()
            .unwrap()
            .iter()
            .map(|ts| ts.clone() as Arc<dyn ToolSet>)
            .collect()
    }

    /// Go `agent.WithAdditionalToolSets` on an already-built agent.
    pub fn add_tool_set(&self, toolset: Arc<dyn ToolSet>) {
        self.toolsets
            .write()
            .unwrap()
            .push(startable_owner(toolset));
    }

    pub fn has_tool_sets(&self) -> bool {
        !self.toolsets.read().unwrap().is_empty()
    }

    fn owners(&self) -> Vec<Arc<StartableToolSet>> {
        self.toolsets.read().unwrap().clone()
    }

    /// Go `Agent.StartToolSets` (agent.go:686): start every toolset
    /// concurrently; one receiver per toolset, in configuration order.
    pub fn start_tool_sets(
        &self,
        ctx: &Context,
        timeout: Duration,
    ) -> Vec<tokio::sync::oneshot::Receiver<StartOutcome>> {
        ruagent_tools::start_coordinator::start_tool_sets(ctx, &self.owners(), timeout)
    }

    /// Go `Agent.StopToolSets` (agent.go:741): `StopIfStarted` every
    /// toolset plus the owned (lifecycle-only) ones. One failed stop must
    /// not abandon the rest: later toolsets are still stopped and the
    /// failures surface together.
    pub async fn stop_tool_sets(&self, ctx: &Context) -> Result<()> {
        let mut errs: Vec<ruagent_core::Error> = Vec::new();
        for ts in self.owners().iter().chain(self.owned_toolsets.iter()) {
            if let Err(e) = ts.stop_if_started(ctx).await {
                let desc = describe_toolset(&(ts.clone() as Arc<dyn ToolSet>));
                errs.push(anyhow::anyhow!("failed to stop toolset {desc}: {e}").into());
            }
        }
        ruagent_tools::errors::join(errs)
            .map(|joined| ruagent_core::Error::Other(anyhow::Error::new(joined)))
            .map_or(Ok(()), Err)
    }

    /// Random pick from the override pool, else from configured models (alloy).
    pub fn model(&self) -> Option<Arc<dyn Provider>> {
        let pool = match self.model_overrides.read().unwrap().clone() {
            Some(o) if !o.is_empty() => o.as_ref().clone(),
            _ => self.models.clone(),
        };
        if pool.is_empty() {
            return None;
        }
        let i = rand::thread_rng().gen_range(0..pool.len());
        let selected = pool[i].clone();
        tracing::info!(agent = %self.name, model = %selected.id(), pool_size = pool.len(), "Model selected");
        Some(selected)
    }

    /// Nil providers are filtered by construction; an empty list clears.
    pub fn set_model_override(&self, models: Vec<Arc<dyn Provider>>) -> ModelOverrideSnapshot {
        let ptr = if models.is_empty() {
            None
        } else {
            Some(Arc::new(models))
        };
        *self.model_overrides.write().unwrap() = ptr.clone();
        ModelOverrideSnapshot(ptr)
    }

    pub fn has_model_override(&self) -> bool {
        self.model_overrides
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|o| !o.is_empty())
    }

    pub fn snapshot_model_override(&self) -> ModelOverrideSnapshot {
        ModelOverrideSnapshot(self.model_overrides.read().unwrap().clone())
    }

    /// Restores `prev` only if the stored value is still `current` (CAS).
    pub fn restore_model_override(
        &self,
        prev: &ModelOverrideSnapshot,
        current: &ModelOverrideSnapshot,
    ) {
        let mut guard = self.model_overrides.write().unwrap();
        if same_ptr(&guard, &current.0) {
            *guard = prev.0.clone();
        }
    }

    pub fn configured_models(&self) -> &[Arc<dyn Provider>] {
        &self.models
    }

    pub fn effective_models(&self) -> Vec<Arc<dyn Provider>> {
        match self.model_overrides.read().unwrap().as_ref() {
            Some(o) if !o.is_empty() => o.as_ref().clone(),
            _ => self.models.clone(),
        }
    }

    /// Go `TitleModels`: the dedicated title model first, then the agent's
    /// model and its fallbacks, in the order title generation tries them.
    pub fn title_models(&self) -> Vec<Arc<dyn Provider>> {
        let mut models: Vec<Arc<dyn Provider>> = self.title_model.iter().cloned().collect();
        models.extend(self.model());
        models.extend(self.fallback_models.iter().cloned());
        models
    }

    pub fn fallback_models(&self) -> &[Arc<dyn Provider>] {
        &self.fallback_models
    }
    pub fn fallback_retries(&self) -> i32 {
        self.fallback_retries
    }
    pub fn fallback_cooldown(&self) -> Duration {
        self.fallback_cooldown
    }
    pub fn compaction_threshold(&self) -> f64 {
        self.compaction_threshold
    }
    pub fn compaction_threshold_tokens(&self) -> i64 {
        self.compaction_threshold_tokens
    }
    pub fn compaction_trigger(&self) -> Threshold {
        Threshold {
            fraction: self.compaction_threshold,
            tokens: self.compaction_threshold_tokens,
        }
    }
    pub fn session_compaction(&self) -> bool {
        !self.session_compaction_off
    }

    /// Go `Tools`: starts every toolset, then lists the started ones.
    pub async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.ensure_tool_sets_are_started(ctx).await;
        self.collect_tools(ctx, false).await
    }

    /// Go `ToolsWithCatalog`: [`Agent::tools`] plus every started
    /// [`Catalog`] toolset's catalog, marked `in_catalog`. Catalogs are read
    /// from the toolsets directly, not through composites such as Code Mode.
    /// A regular tool from another toolset wins over a same-named catalog
    /// tool; the catalog toolset's own listing of a catalog tool is marked
    /// `in_catalog` in place; catalog tools no toolset lists are also
    /// `search_only`.
    pub async fn tools_with_catalog(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.ensure_tool_sets_are_started(ctx).await;
        self.collect_tools(ctx, true).await
    }

    /// Go `StartedTools`: tools of already-started toolsets only, without
    /// triggering initialization (e.g. for MCP tool-list notifications).
    pub async fn started_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.collect_tools(ctx, false).await
    }

    /// Go `collectTools`. Tool names must be unique across the whole set
    /// (providers reject duplicates and the dispatcher resolves by name):
    /// the first toolset in configuration order wins, then static tools, and
    /// each collision is reported once per streak (#2251).
    async fn collect_tools(&self, ctx: &Context, with_catalog: bool) -> Result<Vec<Tool>> {
        let owners = self.owners();
        let views: Vec<Arc<dyn ToolSet>> = owners
            .iter()
            .map(|ts| ts.clone() as Arc<dyn ToolSet>)
            .collect();
        let static_origin = owners.len();
        let describe = |origin: usize| -> String {
            if origin == static_origin {
                "agent static tools".to_string()
            } else {
                describe_toolset(&views[origin])
            }
        };
        let mut agent_tools: Vec<Tool> = Vec::new();
        let mut origins: HashMap<String, usize> = HashMap::new();
        let mut collisions: HashMap<String, String> = HashMap::new();
        let mut collect = |candidates: Vec<Tool>,
                           origin: usize,
                           agent_tools: &mut Vec<Tool>,
                           origins: &mut HashMap<String, usize>| {
            for tool in candidates {
                if let Some(&first) = origins.get(&tool.name) {
                    let (kept, ignored) = (describe(first), describe(origin));
                    collisions.insert(
                        collision_key(&tool.name, &kept, &ignored),
                        format!(
                            "duplicate tool {:?}: kept from {kept}, ignored from {ignored} (first toolset in config wins) — set a unique 'name:' on the MCP toolset or use its 'tools:' filter to disambiguate",
                            tool.name
                        ),
                    );
                    continue;
                }
                origins.insert(tool.name.clone(), origin);
                agent_tools.push(tool);
            }
        };

        // List every started toolset concurrently (a remote MCP tools/list
        // is a round-trip), then merge in configuration order. A toolset
        // whose lifecycle operation is still in flight is skipped for this
        // turn instead of blocking the listing (Go `TryIsStarted`, #4001).
        let results: Vec<Option<Result<Vec<Tool>>>> =
            futures::future::join_all(owners.iter().map(|ts| async move {
                if !ts.try_is_started().await {
                    return None;
                }
                Some(ts.tools(ctx).await)
            }))
            .await;
        for (i, result) in results.iter().enumerate() {
            match result {
                None => {}
                Some(Err(e)) => {
                    let desc = describe_toolset(&views[i]);
                    // Once per streak: a toolset stuck failing to list warns
                    // once instead of on every turn.
                    if owners[i].should_report_list_failure().await {
                        tracing::warn!(agent = %self.name, toolset = %desc, error = %e, "Toolset listing failed; skipping");
                        self.add_tool_warning(format!("{desc} list failed: {e}"));
                    } else {
                        tracing::debug!(agent = %self.name, toolset = %desc, error = %e, "Toolset listing still failing; retrying next turn");
                    }
                }
                Some(Ok(tools)) => collect(tools.clone(), i, &mut agent_tools, &mut origins),
            }
        }
        collect(
            self.tools.clone(),
            static_origin,
            &mut agent_tools,
            &mut origins,
        );
        self.report_collisions(collisions);

        if with_catalog {
            for (i, ts) in views.iter().enumerate() {
                if !matches!(results[i], Some(Ok(_))) {
                    continue;
                }
                let Some(catalog) = as_::<dyn Catalog>(ts) else {
                    continue;
                };
                let catalog_tools = catalog.catalog_tools(ctx).await.map_err(|e| {
                    ruagent_core::Error::Other(anyhow::anyhow!("{} catalog: {e}", describe(i)))
                })?;
                for mut tool in catalog_tools {
                    match origins.get(&tool.name) {
                        None => {
                            tool.in_catalog = true;
                            tool.search_only = true;
                            origins.insert(tool.name.clone(), i);
                            agent_tools.push(tool);
                        }
                        Some(&origin) if origin == i => {
                            if let Some(listed) =
                                agent_tools.iter_mut().find(|t| t.name == tool.name)
                            {
                                listed.in_catalog = true;
                            }
                        }
                        Some(_) => {}
                    }
                }
            }
        }

        if self.add_description_parameter {
            agent_tools = ruagent_tools::description::add_description_parameter(agent_tools);
        }
        Ok(agent_tools)
    }

    /// Go `reportCollisions`: a collision present on consecutive listings
    /// warns only the first time; one that disappears and reappears warns
    /// again.
    fn report_collisions(&self, collisions: HashMap<String, String>) {
        let mut reported = self.reported_collisions.lock().unwrap();
        if collisions.is_empty() {
            reported.clear();
            return;
        }
        let mut next = HashSet::with_capacity(collisions.len());
        for (key, msg) in collisions {
            if reported.contains(&key) {
                tracing::debug!(agent = %self.name, detail = %msg, "Duplicate tool name still present");
            } else {
                tracing::warn!(agent = %self.name, detail = %msg, "Duplicate tool name; keeping first occurrence");
                self.add_tool_warning(msg);
            }
            next.insert(key);
        }
        *reported = next;
    }

    /// Go `ensureToolSetsAreStarted`: starts every toolset, surfacing the
    /// first failure of each streak as a warning. Recoveries stay silent.
    async fn ensure_tool_sets_are_started(&self, ctx: &Context) {
        for rx in self.start_tool_sets(ctx, DEFAULT_START_TIMEOUT) {
            let Ok(outcome) = rx.await else { continue };
            let desc = describe_toolset(&(outcome.tool_set.clone() as Arc<dyn ToolSet>));
            match outcome.kind {
                StartOutcomeKind::AuthorizationRequired => {
                    if outcome.report_recovery {
                        tracing::warn!(agent = %self.name, toolset = %desc, "Toolset needs re-authentication after background token rejection");
                        self.add_tool_warning(format!(
                            "{desc} needs re-authentication — it will prompt on your next message, or use /toolset-restart"
                        ));
                    }
                }
                StartOutcomeKind::Failed | StartOutcomeKind::Partial => {
                    let err = outcome.err.map(|e| e.to_string()).unwrap_or_default();
                    if outcome.report_failure {
                        tracing::warn!(agent = %self.name, toolset = %desc, error = %err, "Toolset start failed; will retry (backoff may apply)");
                        self.add_tool_warning(format!("{desc} start failed: {err}"));
                    } else {
                        tracing::debug!(agent = %self.name, toolset = %desc, error = %err, "Toolset still unavailable; will retry (backoff may apply)");
                    }
                }
                StartOutcomeKind::InFlight
                | StartOutcomeKind::TimedOut
                | StartOutcomeKind::Canceled => {
                    tracing::debug!(agent = %self.name, toolset = %desc, "Toolset start still running; skipping for this turn");
                }
                StartOutcomeKind::Ready => {}
            }
        }
    }

    /// Go `AddToolWarning`: records a toolset load/start failure; empty
    /// messages are ignored. Recoveries are never surfaced.
    pub fn add_tool_warning(&self, msg: String) {
        if msg.is_empty() {
            return;
        }
        self.pending_warnings.lock().unwrap().push(msg);
    }

    /// Go `DrainWarnings`: pending warnings, cleared.
    pub fn drain_warnings(&self) -> Vec<String> {
        std::mem::take(&mut *self.pending_warnings.lock().unwrap())
    }
}

/// Go `collisionKey`: one (tool, kept origin, dropped origin) collision.
fn collision_key(tool_name: &str, kept_origin: &str, dropped_origin: &str) -> String {
    format!("{tool_name}\x00{kept_origin}\x00{dropped_origin}")
}

/// Go `tools.NewStartable` as applied by `WithToolSets`. Deviation: a
/// toolset that already is a lifecycle owner at the top level (the team
/// loader wraps what it creates for disposal) is reused instead of wrapped a
/// second time; Go's double wrap behaves the same because the outer owner
/// starts through the inner one.
fn startable_owner(ts: Arc<dyn ToolSet>) -> Arc<StartableToolSet> {
    as_cap::<StartableToolSet>(&ts)
        .unwrap_or_else(|| StartableToolSet::new(ts, StartableOpts::default()))
}

pub struct AgentBuilder {
    a: Agent,
}

impl AgentBuilder {
    fn new(name: String, instruction: String) -> Self {
        Self {
            a: Agent {
                name,
                description: String::new(),
                welcome_message: String::new(),
                instruction,
                toolsets: RwLock::new(Vec::new()),
                reported_collisions: Mutex::new(HashSet::new()),
                models: Vec::new(),
                fallback_models: Vec::new(),
                fallback_retries: 0,
                fallback_cooldown: Duration::ZERO,
                compaction_threshold: 0.0,
                compaction_threshold_tokens: 0,
                session_compaction_off: false,
                model_overrides: RwLock::new(None),
                sub_agents: RwLock::new(Vec::new()),
                handoffs: RwLock::new(Vec::new()),
                force_handoff: RwLock::new(None),
                routing: RwLock::new(Routing::default()),
                parents: RwLock::new(Vec::new()),
                add_date: false,
                add_environment_info: false,
                add_description_parameter: false,
                max_iterations: 0,
                max_consecutive_tool_calls: 0,
                max_old_tool_call_tokens: 0,
                max_tool_result_tokens: 0,
                num_history_items: 0,
                tools: Vec::new(),
                hooks: None,
                evaluators: None,
                pending_warnings: std::sync::Mutex::new(Vec::new()),
                title_model: None,
                compaction_model: None,
                redact_secrets: false,
                stream_idle_timeout: None,
                safety: SafetyMode::default(),
                add_prompt_files: Vec::new(),
                add_prompt_files_depth: 0,
                commands: Commands::default(),
                harness: None,
                harness_effort: std::sync::Mutex::new(None),
                structured_output: None,
                structured_output_tool: OnceLock::new(),
                cache: None,
                working_dir_factory: None,
                owned_toolsets: Vec::new(),
            },
        }
    }

    pub fn with_description(mut self, d: impl Into<String>) -> Self {
        self.a.description = d.into();
        self
    }
    pub fn with_welcome_message(mut self, m: impl Into<String>) -> Self {
        self.a.welcome_message = m.into();
        self
    }
    pub fn with_model(mut self, m: Arc<dyn Provider>) -> Self {
        self.a.models.push(m);
        self
    }
    pub fn with_fallback_model(mut self, m: Arc<dyn Provider>) -> Self {
        self.a.fallback_models.push(m);
        self
    }
    pub fn with_fallback_retries(mut self, n: i32) -> Self {
        self.a.fallback_retries = n;
        self
    }
    pub fn with_fallback_cooldown(mut self, d: Duration) -> Self {
        self.a.fallback_cooldown = d;
        self
    }
    /// Go `WithInstruction`: replaces the instruction given to the builder.
    pub fn with_instruction(mut self, instruction: impl Into<String>) -> Self {
        self.a.instruction = instruction.into();
        self
    }
    pub fn with_title_model(mut self, m: Arc<dyn Provider>) -> Self {
        self.a.title_model = Some(m);
        self
    }
    pub fn with_compaction_model(mut self, m: Arc<dyn Provider>) -> Self {
        self.a.compaction_model = Some(m);
        self
    }
    /// Values outside (0,1] are ignored, matching Go.
    pub fn with_compaction_threshold(mut self, t: f64) -> Self {
        if t > 0.0 && t <= 1.0 {
            self.a.compaction_threshold = t;
        }
        self
    }
    pub fn with_compaction_threshold_tokens(mut self, t: i64) -> Self {
        if t > 0 {
            self.a.compaction_threshold_tokens = t;
        }
        self
    }
    pub fn with_session_compaction(mut self, enabled: bool) -> Self {
        self.a.session_compaction_off = !enabled;
        self
    }
    /// Go `WithToolSets` (opts.go:36): puts each toolset behind its
    /// lifecycle owner ([`startable_owner`]) and clears `workingDirFactory`:
    /// a stale factory would rebuild toolsets the caller just replaced.
    pub fn with_tool_sets(mut self, ts: impl IntoIterator<Item = Arc<dyn ToolSet>>) -> Self {
        self.a.working_dir_factory = None;
        self.a
            .toolsets
            .get_mut()
            .unwrap()
            .extend(ts.into_iter().map(startable_owner));
        self
    }
    pub fn with_tools(mut self, tools: impl IntoIterator<Item = Tool>) -> Self {
        self.a.working_dir_factory = None;
        self.a.tools.extend(tools);
        self
    }
    /// Go `WithOwnedToolSets` (opts.go:50): registers lazily started toolsets
    /// for agent shutdown without listing them as agent tools; clears the
    /// working-dir factory like the other toolset options.
    pub fn with_owned_tool_sets(
        mut self,
        toolsets: impl IntoIterator<Item = Arc<StartableToolSet>>,
    ) -> Self {
        self.a.working_dir_factory = None;
        self.a.owned_toolsets.extend(toolsets);
        self
    }
    /// Go `WithWorkingDirFactory` (opts.go:24): installs the constructor for
    /// fresh workspace-local agents; see [`Agent::for_working_dir`].
    pub fn with_working_dir_factory(mut self, factory: WorkingDirFactory) -> Self {
        self.a.working_dir_factory = Some(factory);
        self
    }
    pub fn with_sub_agents(self, subs: impl IntoIterator<Item = Arc<Agent>>) -> Self {
        self.a.sub_agents.write().unwrap().extend(subs);
        self
    }
    pub fn with_handoffs(self, h: impl IntoIterator<Item = Arc<Agent>>) -> Self {
        self.a.handoffs.write().unwrap().extend(h);
        self
    }
    pub fn with_force_handoff(self, target: Arc<Agent>) -> Self {
        *self.a.force_handoff.write().unwrap() = Some(target);
        self
    }
    /// Go `WithRouting` (opts.go:200) clones `AllowedAgents` defensively;
    /// the Rust by-value move already severs the caller's handle.
    pub fn with_routing(self, routing: Routing) -> Self {
        *self.a.routing.write().unwrap() = routing;
        self
    }
    pub fn with_add_date(mut self, v: bool) -> Self {
        self.a.add_date = v;
        self
    }
    pub fn with_add_environment_info(mut self, v: bool) -> Self {
        self.a.add_environment_info = v;
        self
    }
    pub fn with_redact_secrets(mut self, v: bool) -> Self {
        self.a.redact_secrets = v;
        self
    }
    pub fn with_stream_idle_timeout(mut self, t: Option<StreamIdleTimeout>) -> Self {
        self.a.stream_idle_timeout = t;
        self
    }
    pub fn with_safety(mut self, mode: SafetyMode) -> Self {
        self.a.safety = mode;
        self
    }
    pub fn with_add_description_parameter(mut self, v: bool) -> Self {
        self.a.add_description_parameter = v;
        self
    }
    pub fn with_add_prompt_files(mut self, files: Vec<String>) -> Self {
        self.a.add_prompt_files = files;
        self
    }
    pub fn with_add_prompt_files_depth(mut self, depth: i32) -> Self {
        self.a.add_prompt_files_depth = depth;
        self
    }
    pub fn with_max_iterations(mut self, n: i32) -> Self {
        self.a.max_iterations = n;
        self
    }
    pub fn with_max_consecutive_tool_calls(mut self, n: i32) -> Self {
        self.a.max_consecutive_tool_calls = n;
        self
    }
    pub fn with_max_old_tool_call_tokens(mut self, n: i32) -> Self {
        self.a.max_old_tool_call_tokens = n;
        self
    }
    pub fn with_max_tool_result_tokens(mut self, n: i32) -> Self {
        self.a.max_tool_result_tokens = n;
        self
    }
    pub fn with_num_history_items(mut self, n: i32) -> Self {
        self.a.num_history_items = n;
        self
    }
    pub fn with_commands(mut self, commands: Commands) -> Self {
        self.a.commands = commands;
        self
    }
    /// Go `WithHarness` (opts.go:310) deep-copies the config; the Rust
    /// by-value move is the ownership equivalent. `None` clears.
    pub fn with_harness(mut self, h: Option<HarnessConfig>) -> Self {
        self.a.harness = h;
        self
    }
    pub fn with_hooks(mut self, h: HooksConfig) -> Self {
        self.a.hooks = Some(h);
        self
    }
    /// Go `WithEvaluators` (opts.go:337): snapshots the agent's
    /// source-scoped evaluator bindings. A nil or empty map binds an empty
    /// scope, disabling team-level fallback — pass an empty map, not
    /// omission, for that.
    pub fn with_evaluators(mut self, evaluators: HashMap<String, Arc<dyn Evaluator>>) -> Self {
        self.a.evaluators = Some(evaluators);
        self
    }
    pub fn with_load_time_warnings(self, warnings: impl IntoIterator<Item = String>) -> Self {
        for w in warnings {
            self.a.add_tool_warning(w);
        }
        self
    }
    /// Field half of Go `WithStructuredOutput` (opts.go:348): the lazy
    /// tool-mode arming (`structuredoutput.OutputTool` behind
    /// `sync.OnceValues`) is deferred until `pkg/tools/builtin/structuredoutput`
    /// is ported; see docs/port/runtime.md.
    pub fn with_structured_output(mut self, so: Option<StructuredOutput>) -> Self {
        self.a.structured_output = so;
        self
    }
    pub fn with_cache(mut self, c: Option<Arc<Cache>>) -> Self {
        self.a.cache = c;
        self
    }

    pub fn build(self) -> Arc<Agent> {
        let me = Arc::new(self.a);
        let children: Vec<Arc<Agent>> = me
            .sub_agents
            .read()
            .unwrap()
            .iter()
            .chain(me.handoffs.read().unwrap().iter())
            .cloned()
            .collect();
        for child in children {
            child.parents.write().unwrap().push(Arc::downgrade(&me));
        }
        me
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::FakeProvider;

    #[test]
    fn model_none_without_models() {
        assert!(Agent::new("x", "").model().is_none());
    }

    #[test]
    fn sub_agents_record_parents() {
        let lib = Agent::builder("librarian", "")
            .with_description("Library agent")
            .build();
        let root = Agent::builder("root", "")
            .with_sub_agents([lib.clone()])
            .build();
        let parents = lib.parents();
        assert_eq!(parents.len(), 1);
        assert_eq!(parents[0].name(), "root");
        assert!(root.has_sub_agents());
    }

    #[test]
    fn compaction_threshold_out_of_range_ignored() {
        let a = Agent::builder("x", "")
            .with_compaction_threshold(1.5)
            .with_compaction_threshold_tokens(-3)
            .build();
        assert_eq!(a.compaction_threshold(), 0.0);
        assert_eq!(a.compaction_threshold_tokens(), 0);
        let a = Agent::builder("x", "")
            .with_compaction_threshold(0.5)
            .build();
        assert_eq!(
            a.compaction_trigger(),
            Threshold {
                fraction: 0.5,
                tokens: 0
            }
        );
        assert!(a.session_compaction());
    }

    // Go `TestSafety` (agent_test.go:27), 1:1.
    #[test]
    fn safety() {
        assert_eq!(Agent::new("a", "").safety(), SafetyMode::default());
        assert_eq!(
            Agent::builder("a", "")
                .with_safety(SafetyMode::new(SafetyMode::STRICT))
                .build()
                .safety(),
            SafetyMode::new(SafetyMode::STRICT)
        );
    }

    // Go `TestWithStructuredOutput` (opts_test.go:103), field half 1:1. The
    // `StructuredOutputTool` lazy-cache half is blocked on the
    // pkg/tools/builtin/structuredoutput port (docs/port/runtime.md).
    #[test]
    fn structured_output_field() {
        let so = StructuredOutput {
            name: "result".into(),
            mode: "tool".into(),
            ..Default::default()
        };
        let a = Agent::builder("root", "prompt")
            .with_structured_output(Some(so.clone()))
            .build();
        assert_eq!(a.structured_output(), Some(&so));
        assert!(Agent::new("bare", "prompt").structured_output().is_none());
    }

    // Edge cases for the W1 scalar opts (Go has no dedicated tests; the
    // teamloader Load path consumes them).
    #[test]
    fn scalar_opt_defaults() {
        let a = Agent::new("x", "");
        assert!(!a.redact_secrets());
        assert!(a.stream_idle_timeout().is_none());
        assert!(a.add_prompt_files().is_empty());
        assert_eq!(a.add_prompt_files_depth(), 0);
        assert!(a.commands().is_empty());
        assert!(a.title_model().is_none());
        assert!(a.compaction_model().is_none());
        assert!(a.structured_output().is_none());
        assert!(a.cache().is_none());
    }

    #[test]
    fn scalar_opt_setters_roundtrip() {
        let cache = ruagent_platform::cache::Cache::new(ruagent_platform::cache::Config {
            enabled: true,
            ..Default::default()
        })
        .unwrap()
        .unwrap();
        let mut commands = Commands::default();
        commands.0.insert(
            "hello".into(),
            ruagent_config::types::Command {
                description: "say hello".into(),
                ..Default::default()
            },
        );
        let a = Agent::builder("x", "")
            .with_redact_secrets(true)
            .with_stream_idle_timeout(Some(StreamIdleTimeout::disabled()))
            .with_add_prompt_files(vec!["AGENTS.md".into()])
            .with_add_prompt_files_depth(2)
            .with_commands(commands)
            .with_title_model(FakeProvider::new("p/title"))
            .with_compaction_model(FakeProvider::new("p/compact"))
            .with_cache(Some(Arc::new(cache)))
            .build();
        assert!(a.redact_secrets());
        assert_eq!(a.stream_idle_timeout(), Some(StreamIdleTimeout::disabled()));
        assert_eq!(a.add_prompt_files(), ["AGENTS.md"]);
        assert_eq!(a.add_prompt_files_depth(), 2);
        assert!(!a.commands().is_empty());
        assert_eq!(a.title_model().unwrap().id().to_string(), "p/title");
        assert_eq!(a.compaction_model().unwrap().id().to_string(), "p/compact");
        assert!(a.cache().is_some());
    }

    // Go has no dedicated test for WithForceHandoff/WithRouting (only
    // team/workspace_test.go's ForWorkingDir graph rebind, blocked); these
    // pin the Go semantics (opts.go:193/200, agent.go:199/204/762).
    #[test]
    fn force_handoff_defaults_none_and_roundtrips() {
        assert!(Agent::new("x", "").force_handoff().is_none());
        let target = Agent::new("target", "");
        let a = Agent::builder("x", "").with_force_handoff(target).build();
        assert_eq!(a.force_handoff().unwrap().name(), "target");
    }

    #[test]
    fn routing_allows_and_defaults() {
        let a = Agent::new("x", "");
        assert!(a.routing().allowed_agents.is_empty());
        assert!(a.routing().default_agent.is_empty());
        assert!(!a.routing().allows("worker"));

        let a = Agent::builder("x", "")
            .with_routing(Routing {
                allowed_agents: vec!["worker".into(), "target".into()],
                default_agent: "worker".into(),
            })
            .build();
        assert!(a.routing().allows("worker"));
        assert!(a.routing().allows("target"));
        assert!(!a.routing().allows("other"));
        assert!(
            !a.routing().allows(""),
            "exact membership, no empty-string match"
        );
        assert_eq!(a.routing().default_agent, "worker");
    }

    // Go `TestSetHarnessEffort` (agent_test.go:386), 1:1. Go passes a
    // pointer and asserts the caller's config is untouched; the Rust
    // by-value builder makes that structural, pinned here with a clone.
    #[test]
    fn set_harness_effort() {
        let configured = HarnessConfig {
            r#type: "claude-code".into(),
            model: "opus".into(),
            effort: "low".into(),
            ..Default::default()
        };
        let a = Agent::builder("root", "test")
            .with_harness(Some(configured.clone()))
            .build();
        assert_eq!(a.harness().unwrap().effort, "low");

        a.set_harness_effort("max".into());
        let h = a.harness().unwrap();
        assert_eq!(h.r#type, "claude-code");
        assert_eq!(h.model, "opus");
        assert_eq!(h.effort, "max");
        assert_eq!(
            configured.effort, "low",
            "the configured harness is left untouched"
        );

        let native = Agent::new("native", "test");
        native.set_harness_effort("max".into());
        assert!(
            native.harness().is_none(),
            "an effort override does not make an agent harness-backed"
        );
        assert!(!native.has_harness());
        assert_eq!(native.harness_type(), "");
    }

    // Edge cases for the W3 harness cluster (Go has none beyond the above).
    #[test]
    fn harness_defaults_and_none_clears() {
        let a = Agent::new("x", "");
        assert!(a.harness().is_none());
        assert!(!a.has_harness());
        assert_eq!(a.harness_type(), "");

        let h = HarnessConfig {
            r#type: "codex".into(),
            ..Default::default()
        };
        let a = Agent::builder("x", "")
            .with_harness(Some(h.clone()))
            .build();
        assert!(a.has_harness());
        assert_eq!(a.harness_type(), "codex");
        assert_eq!(a.harness(), Some(h.clone()));
        // Go `WithHarness(nil)` clears the stored config.
        let a = Agent::builder("x", "")
            .with_harness(Some(h))
            .with_harness(None)
            .build();
        assert!(!a.has_harness());
        assert_eq!(a.harness_type(), "");
        a.set_harness_effort("max".into());
        assert!(
            a.harness().is_none(),
            "effort survives but harness stays nil"
        );
    }
}
