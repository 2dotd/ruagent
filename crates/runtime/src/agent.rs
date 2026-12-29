//! Port of docker-agent `pkg/agent/{agent,opts}.go`.
//!
//! Deviations (Rust ownership):
//! - Go builds the agent graph with mutable pointers (`WithSubAgents` also
//!   sets the child's parents). Here agents are `Arc<Agent>`; parents are
//!   `Weak` back-references recorded when a parent is built.
//! - Functional `Opt`s become [`AgentBuilder`] `with_*` methods with the
//!   same names and defaults.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock, Weak};
use std::time::Duration;

use futures::future::BoxFuture;
use rand::Rng;
use ruagent_core::provider::Provider;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Result};
use ruagent_platform::evaluator::Evaluator;

use crate::compaction::Threshold;
use ruagent_config::latest::{
    HarnessConfig, HooksConfig, SafetyMode, StreamIdleTimeout, StructuredOutput,
};
use ruagent_config::types::Commands;
use ruagent_platform::cache::Cache;
use ruagent_tools::startable::StartableToolSet;

mod workspace;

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
    toolsets: RwLock<Vec<Arc<dyn ToolSet>>>,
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
    /// Go `StructuredOutput` (agent.go:475). The companion
    /// `StructuredOutputTool()` lazy compile is deferred with the
    /// `pkg/tools/builtin/structuredoutput` port.
    pub fn structured_output(&self) -> Option<&StructuredOutput> {
        self.structured_output.as_ref()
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
    /// All toolsets currently attached to this agent. Go can apply
    /// `WithAdditionalToolSets` to an already-built agent; the lock preserves
    /// that session-scoped extension point for ACP client MCP servers.
    pub fn tool_sets(&self) -> Vec<Arc<dyn ToolSet>> {
        self.toolsets.read().unwrap().clone()
    }

    /// Go `agent.WithAdditionalToolSets` on an already-built agent.
    pub fn add_tool_set(&self, toolset: Arc<dyn ToolSet>) {
        self.toolsets.write().unwrap().push(toolset);
    }

    pub fn has_tool_sets(&self) -> bool {
        !self.toolsets.read().unwrap().is_empty()
    }

    /// Go `Agent.StartToolSets` (agent.go:686): start every toolset
    /// concurrently; one receiver per toolset, in configuration order.
    ///
    /// Deviation: Go's `WithToolSets` wraps every entry in a
    /// [`StartableToolSet`] up front, so `a.toolsets` is typed
    /// `[]*StartableToolSet`. ruagent's builder keeps entries as
    /// `Arc<dyn ToolSet>` (the loader wraps what it creates), so entries
    /// that are not (or do not unwrap to) a [`StartableToolSet`] are
    /// skipped instead of wrapped on the fly — wrapping per call would
    /// lose the lifecycle state between calls.
    pub fn start_tool_sets(
        &self,
        ctx: &Context,
        timeout: Duration,
    ) -> Vec<tokio::sync::oneshot::Receiver<ruagent_tools::start_coordinator::StartOutcome>> {
        let toolsets = self.toolsets.read().unwrap().clone();
        let startable: Vec<Arc<StartableToolSet>> = toolsets
            .iter()
            .filter_map(ruagent_tools::graph::as_::<StartableToolSet>)
            .collect();
        ruagent_tools::start_coordinator::start_tool_sets(ctx, &startable, timeout)
    }

    /// Go `Agent.StopToolSets` (agent.go:741): `StopIfStarted` every
    /// toolset plus the owned (lifecycle-only) ones. One failed stop must
    /// not abandon the rest: later toolsets are still stopped and the
    /// failures surface together.
    ///
    /// Deviation: as in [`Agent::start_tool_sets`], non-startable entries
    /// in `toolsets` are skipped (Go's up-front wrapping makes that
    /// unreachable).
    pub async fn stop_tool_sets(&self, ctx: &Context) -> Result<()> {
        let toolsets = self.toolsets.read().unwrap().clone();
        let listed: Vec<Arc<StartableToolSet>> = toolsets
            .iter()
            .filter_map(ruagent_tools::graph::as_::<StartableToolSet>)
            .collect();
        let mut errs: Vec<ruagent_core::Error> = Vec::new();
        for ts in listed.iter().chain(self.owned_toolsets.iter()) {
            if let Err(e) = ts.stop_if_started(ctx).await {
                let desc =
                    ruagent_tools::named::describe_toolset(&(ts.clone() as Arc<dyn ToolSet>));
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

    /// Static tools plus every toolset's tools; duplicate names keep the first.
    pub async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let mut out = self.tools.clone();
        let toolsets = self.toolsets.read().unwrap().clone();
        for ts in &toolsets {
            match ts.tools(ctx).await {
                Ok(t) => out.extend(t),
                Err(e) => {
                    tracing::warn!(agent = %self.name, error = %e, "Failed to list toolset tools");
                    self.add_tool_warning(format!("toolset failed: {e}"));
                }
            }
        }
        let mut seen = HashSet::new();
        out.retain(|t| seen.insert(t.name.clone()));
        if self.add_description_parameter {
            for t in &mut out {
                t.add_description_parameter = true;
            }
        }
        Ok(out)
    }

    pub fn add_tool_warning(&self, msg: String) {
        let mut w = self.pending_warnings.lock().unwrap();
        if !w.contains(&msg) {
            w.push(msg);
        }
    }

    pub fn drain_warnings(&self) -> Vec<String> {
        std::mem::take(&mut *self.pending_warnings.lock().unwrap())
    }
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
    /// Go `WithToolSets` (opts.go:36) also clears `workingDirFactory`: a stale
    /// factory would rebuild toolsets the caller just replaced.
    pub fn with_tool_sets(mut self, ts: impl IntoIterator<Item = Arc<dyn ToolSet>>) -> Self {
        self.a.working_dir_factory = None;
        self.a.toolsets.get_mut().unwrap().extend(ts);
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
    use crate::testutil::{FakeProvider, StaticToolSet};

    #[test]
    fn model_override_takes_precedence_and_clears() {
        let base: Arc<dyn Provider> = FakeProvider::new("openai/base");
        let over: Arc<dyn Provider> = FakeProvider::new("anthropic/over");
        let a = Agent::builder("root", "").with_model(base).build();
        assert_eq!(a.model().unwrap().id().to_string(), "openai/base");
        a.set_model_override(vec![over]);
        assert!(a.has_model_override());
        assert_eq!(a.model().unwrap().id().to_string(), "anthropic/over");
        let snap = a.set_model_override(vec![]);
        assert!(snap.is_empty(), "clear returns zero snapshot");
        assert!(!a.has_model_override());
        assert_eq!(a.model().unwrap().id().to_string(), "openai/base");
    }

    #[test]
    fn snapshot_and_restore_model_override_cas() {
        let a = Agent::builder("root", "")
            .with_model(FakeProvider::new("p/base"))
            .build();
        let prev = a.snapshot_model_override();
        let cur = a.set_model_override(vec![FakeProvider::new("p/one")]);
        a.restore_model_override(&prev, &cur);
        assert!(!a.has_model_override(), "restore when unchanged");

        let cur = a.set_model_override(vec![FakeProvider::new("p/one")]);
        a.set_model_override(vec![FakeProvider::new("p/two")]); // concurrent change
        a.restore_model_override(&prev, &cur);
        assert_eq!(
            a.model().unwrap().id().to_string(),
            "p/two",
            "CAS must not clobber a newer override"
        );
    }

    #[test]
    fn model_none_without_models() {
        assert!(Agent::new("x", "").model().is_none());
    }

    #[test]
    fn model_override_concurrent_access() {
        let a = Agent::builder("root", "")
            .with_model(FakeProvider::new("p/base"))
            .build();
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let a = a.clone();
                std::thread::spawn(move || {
                    for _ in 0..100 {
                        if i % 2 == 0 {
                            a.set_model_override(vec![FakeProvider::new("p/o")]);
                        } else {
                            assert!(a.model().is_some());
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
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

    #[tokio::test]
    async fn agent_tools_dedupe_keeps_first_in_order() {
        let t = |n: &str, d: &str| Tool {
            name: n.into(),
            description: d.into(),
            ..Default::default()
        };
        let a = Agent::builder("root", "")
            .with_tool_sets([
                StaticToolSet::new(vec![t("a", "first"), t("b", "")]) as Arc<dyn ToolSet>,
                StaticToolSet::new(vec![t("a", "second"), t("c", "")]),
            ])
            .build();
        let tools = a.tools(&Context::background()).await.unwrap();
        let names: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert_eq!(tools[0].description, "first");
    }

    #[tokio::test]
    async fn agent_tools_failing_toolset_warns_once() {
        let a = Agent::builder("root", "")
            .with_tool_sets([StaticToolSet::failing("boom") as Arc<dyn ToolSet>])
            .build();
        let ctx = Context::background();
        assert!(a.tools(&ctx).await.unwrap().is_empty());
        assert!(a.tools(&ctx).await.unwrap().is_empty());
        assert_eq!(a.drain_warnings().len(), 1, "no duplicate list warnings");
        assert!(a.drain_warnings().is_empty());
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
