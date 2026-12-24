//! Port of docker-agent `pkg/agent/{agent,opts}.go`.
//!
//! Deviations (Rust ownership):
//! - Go builds the agent graph with mutable pointers (`WithSubAgents` also
//!   sets the child's parents). Here agents are `Arc<Agent>`; parents are
//!   `Weak` back-references recorded when a parent is built.
//! - Functional `Opt`s become [`AgentBuilder`] `with_*` methods with the
//!   same names and defaults.

use std::collections::HashSet;
use std::sync::{Arc, RwLock, Weak};
use std::time::Duration;

use rand::Rng;
use ruagent_core::provider::Provider;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Result};

use crate::compaction::Threshold;
use ruagent_config::latest::HooksConfig;

/// Shared, swappable per-session model list (pointer identity is the CAS token).
type OverrideModels = Arc<Vec<Arc<dyn Provider>>>;

pub struct Agent {
    name: String,
    description: String,
    welcome_message: String,
    instruction: String,
    toolsets: Vec<Arc<dyn ToolSet>>,
    models: Vec<Arc<dyn Provider>>,
    fallback_models: Vec<Arc<dyn Provider>>,
    fallback_retries: i32,
    fallback_cooldown: Duration,
    compaction_threshold: f64,
    compaction_threshold_tokens: i64,
    session_compaction_off: bool,
    model_overrides: RwLock<Option<OverrideModels>>,
    sub_agents: Vec<Arc<Agent>>,
    handoffs: Vec<Arc<Agent>>,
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
    pending_warnings: std::sync::Mutex<Vec<String>>,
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
    pub fn sub_agents(&self) -> &[Arc<Agent>] {
        &self.sub_agents
    }
    pub fn has_sub_agents(&self) -> bool {
        !self.sub_agents.is_empty()
    }
    pub fn handoffs(&self) -> &[Arc<Agent>] {
        &self.handoffs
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
    pub fn tool_sets(&self) -> &[Arc<dyn ToolSet>] {
        &self.toolsets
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
        for ts in &self.toolsets {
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
                toolsets: Vec::new(),
                models: Vec::new(),
                fallback_models: Vec::new(),
                fallback_retries: 0,
                fallback_cooldown: Duration::ZERO,
                compaction_threshold: 0.0,
                compaction_threshold_tokens: 0,
                session_compaction_off: false,
                model_overrides: RwLock::new(None),
                sub_agents: Vec::new(),
                handoffs: Vec::new(),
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
                pending_warnings: std::sync::Mutex::new(Vec::new()),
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
    pub fn with_tool_sets(mut self, ts: impl IntoIterator<Item = Arc<dyn ToolSet>>) -> Self {
        self.a.toolsets.extend(ts);
        self
    }
    pub fn with_tools(mut self, tools: impl IntoIterator<Item = Tool>) -> Self {
        self.a.tools.extend(tools);
        self
    }
    pub fn with_sub_agents(mut self, subs: impl IntoIterator<Item = Arc<Agent>>) -> Self {
        self.a.sub_agents.extend(subs);
        self
    }
    pub fn with_handoffs(mut self, h: impl IntoIterator<Item = Arc<Agent>>) -> Self {
        self.a.handoffs.extend(h);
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
    pub fn with_add_description_parameter(mut self, v: bool) -> Self {
        self.a.add_description_parameter = v;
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
    pub fn with_hooks(mut self, h: HooksConfig) -> Self {
        self.a.hooks = Some(h);
        self
    }
    pub fn with_load_time_warnings(self, warnings: impl IntoIterator<Item = String>) -> Self {
        for w in warnings {
            self.a.add_tool_warning(w);
        }
        self
    }

    pub fn build(self) -> Arc<Agent> {
        let me = Arc::new(self.a);
        for child in me.sub_agents.iter().chain(me.handoffs.iter()) {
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
}
