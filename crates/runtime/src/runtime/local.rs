//! Port of docker-agent `pkg/runtime/runtime.go` (`LocalRuntime`, `Opt`s,
//! `NewLocalRuntime`, the `Runtime` methods), `startup_info.go`,
//! `persistence.go` (store writes, `emitError`), `pause.go`,
//! `agent_router.go` (current-agent slot) and `pricing/pricing.go`
//! (`ComputeMessageCost`).
//!
//! Deviations: no tracer/telemetry, MCP apps, harnesses, budgets,
//! live-session registry, elicitation bridge, background agents, model
//! switcher or provider registry yet (packages not ported). The models.dev
//! store is reached through the small [`ModelStore`] trait.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ruagent_config::latest::BudgetConfig;
use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage as ChatUsage};
use ruagent_core::provider::ModelId;
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::budget::BudgetSet;
use super::cooldown_manager::Clock;
use super::evaluator_usage::register_evaluator_hook;
use super::event::{AgentDetails, Event, EventSink, Usage};
use super::fallback::FallbackExecutor;
use super::hooks::HookDispatcher;
use super::hooks_executor::HooksExecutors;
use super::message_queue::{
    DEFAULT_FOLLOW_UP_QUEUE_CAPACITY, DEFAULT_STEER_QUEUE_CAPACITY, InMemoryMessageQueue,
    MessageQueue, QueueStatus, QueuedMessage, RecallHandler,
};
use super::model_resolver::ModelResolver;
use super::resume::{ElicitationAction, ResumeRequest};
use super::toolexec::{Approval, NamedChecker, ResumeChannel};
use super::transforms::{MessagePreparer, MessageTransform, RegisteredTransform};
use super::{
    CurrentAgentInfo, ERR_FOLLOW_UP_QUEUE_FULL, ERR_STEER_QUEUE_FULL, PermissionsInfo, Runtime,
};
use crate::agent::Agent;
use crate::session::store::{InMemorySessionStore, Store};
use crate::session::{self, Session, SharedSession};
use crate::team::Team;

/// Go `defaultMaxOverflowCompactions`.
pub const DEFAULT_MAX_OVERFLOW_COMPACTIONS: i32 = 1;

/// Go `modelsdev.Cost` (USD per 1M tokens).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ModelCost {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

/// The parts of Go `modelsdev.Model` the runtime uses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelDefinition {
    pub name: String,
    /// Context window in tokens; 0 when unknown.
    pub context_limit: i64,
    pub cost: Option<ModelCost>,
}

/// Go `runtime.ModelStore` (narrowed to `GetModel`).
#[async_trait]
pub trait ModelStore: Send + Sync {
    async fn get_model(&self, ctx: &Context, id: &ModelId) -> Result<ModelDefinition>;
}

/// Go `pricing.ComputeMessageCost`: `None` = unpriced.
pub fn compute_message_cost(usage: Option<&ChatUsage>, m: Option<&ModelDefinition>) -> Option<f64> {
    let (u, c) = (usage?, m?.cost?);
    Some(
        (u.input_tokens as f64 * c.input
            + u.output_tokens as f64 * c.output
            + u.cached_input_tokens as f64 * c.cache_read
            + u.cache_write_tokens as f64 * c.cache_write)
            / 1e6,
    )
}

/// Go `runtime.Telemetry` (telemetry.go:22). The lifecycle methods default
/// to no-ops so recording test doubles only implement what they assert.
pub trait Telemetry: Send + Sync {
    /// Go `RecordSessionStart`: once at the top of a stream.
    fn record_session_start(&self, _ctx: &Context, _agent_name: &str, _session_id: &str) {}
    /// Go `RecordSessionEnd`: when the run loop exits.
    fn record_session_end(&self, _ctx: &Context) {}
    /// Go `RecordError`: a fatal run-loop or model error.
    fn record_error(&self, _ctx: &Context, _message: &str) {}
    /// Go `RecordToolCall`: after a tool invocation, whatever its outcome.
    fn record_tool_call(
        &self,
        _ctx: &Context,
        _tool_name: &str,
        _session_id: &str,
        _agent_name: &str,
        _duration: std::time::Duration,
        _err: Option<&anyhow::Error>,
    ) {
    }
    /// Go `RecordTokenUsage`: per-call tokens and cost, not cumulative
    /// session totals.
    fn record_token_usage(
        &self,
        ctx: &Context,
        model: &str,
        input_tokens: i64,
        output_tokens: i64,
        cost: f64,
    );
}

/// Go `WithResponseCacheBypass`'s predicate, keyed by session ID.
pub type ResponseCacheBypass = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Go `defaultTelemetry`: forwards to the package-level helpers in
/// `ruagent_platform::telemetry`, which no-op when no client rides on the
/// context — "telemetry is best-effort" in production code.
pub struct DefaultTelemetry;

impl Telemetry for DefaultTelemetry {
    /// Go passes `(agentName, sessionID)` positionally into the
    /// `(sessionID, agentName)` helper; the client swaps them back.
    fn record_session_start(&self, ctx: &Context, agent_name: &str, session_id: &str) {
        ruagent_platform::telemetry::context::record_session_start(ctx, agent_name, session_id);
    }
    fn record_session_end(&self, ctx: &Context) {
        ruagent_platform::telemetry::context::record_session_end(ctx);
    }
    fn record_error(&self, ctx: &Context, message: &str) {
        ruagent_platform::telemetry::context::record_error(ctx, message);
    }
    fn record_tool_call(
        &self,
        ctx: &Context,
        tool_name: &str,
        session_id: &str,
        agent_name: &str,
        duration: std::time::Duration,
        err: Option<&anyhow::Error>,
    ) {
        ruagent_platform::telemetry::context::record_tool_call(
            ctx, tool_name, session_id, agent_name, duration, err,
        );
    }
    fn record_token_usage(
        &self,
        ctx: &Context,
        model: &str,
        input_tokens: i64,
        output_tokens: i64,
        cost: f64,
    ) {
        ruagent_platform::telemetry::context::record_token_usage(
            ctx,
            model,
            input_tokens,
            output_tokens,
            cost,
        );
    }
}

pub(crate) struct Inner {
    pub(crate) team: Team,
    /// Go `agents` (`agentRouter`).
    pub(crate) current_agent: super::agent_router::AgentRouter,
    pub(crate) resume: Arc<ResumeChannel>,
    pub(crate) session_store: Arc<dyn Store>,
    pub(crate) model_store: Option<Arc<dyn ModelStore>>,
    pub(crate) session_compaction: bool,
    /// Go `userconfig.CacheStablePromptsEnabled`: dynamic context goes into
    /// the session's frozen instruction snapshot instead of extra messages.
    pub(crate) cache_stable_prompts: bool,
    pub(crate) max_overflow_compactions: i32,
    pub(crate) fallback: FallbackExecutor,
    /// Resolves model references (per-tool and skill overrides).
    pub(crate) model_resolver: Option<Arc<dyn ModelResolver>>,
    pub(crate) steer_queue: Arc<dyn MessageQueue>,
    pub(crate) follow_up_queue: Arc<dyn MessageQueue>,
    pub(crate) hooks: Option<Arc<dyn HookDispatcher>>,
    /// Go `hooksExecByAgent`: the executors `build` assembled, `None` when
    /// the embedder supplied its own dispatcher through `with_hooks`. Only
    /// tests read it: dispatch goes through `hooks`.
    #[cfg(test)]
    pub(crate) hooks_executors: Option<Arc<HooksExecutors>>,
    /// Go `workingDir`: defaults to the process cwd (`NewLocalRuntime`).
    pub(crate) working_dir: String,
    pub(crate) approval: Option<Arc<dyn Approval>>,
    pub(crate) permissions: Vec<NamedChecker>,
    pub(crate) permissions_info: Option<PermissionsInfo>,
    pub(crate) startup_info_emitted: AtomicBool,
    pub(crate) pause: Mutex<Option<CancellationToken>>,
    pub(crate) active_compactions: Mutex<HashSet<String>>,
    /// Go `activeRootStreams`: tracks top-level RunStream loops. Recalls use
    /// this to preserve mid-turn steering while the parent stream is still
    /// active (runtime.go).
    pub(crate) active_root_streams: AtomicI32,
    /// Go `recallHandler`, guarded by Go's `recallMu`.
    pub(crate) recall_handler: RwLock<Option<RecallHandler>>,
    /// Go `r.telemetry` (runtime.go): injected via `WithTelemetry`; the
    /// default forwards to the platform context helpers.
    pub(crate) telemetry: Arc<dyn Telemetry>,
    pub(crate) now: Clock,
    /// Go `budgetCfg` / `budgetsCfg` / `agentBudgets` (runtime.go).
    pub(crate) budget_cfg: Option<BudgetConfig>,
    pub(crate) budgets_cfg: BTreeMap<String, BudgetConfig>,
    pub(crate) agent_budgets: BTreeMap<String, Vec<String>>,
    /// Go `budget` + `budgetStarted` under `budgetMu` (budget.go:350):
    /// `started` stays false until `ensure_budget` installs the run's set;
    /// shared children (compaction, delegation) start with the root's set.
    pub(crate) budget: Mutex<BudgetSlot>,
    /// Go `directElicitation` (`WithElicitationHandler`).
    pub(crate) direct_elicitation: Option<ruagent_tools::elicitation::ElicitationHandler>,
    /// Go elicitation bridge, waiter registry, decline notes and sink.
    pub(crate) elicitation: super::elicitation::ElicitationState,
    /// Go tools-changed and background-event sinks.
    pub(crate) sinks: super::toolset_events::RuntimeSinks,
    /// Go `nonInteractive` (`WithNonInteractive`): headless runtimes decline
    /// elicitations instead of waiting.
    pub(crate) non_interactive: bool,
    /// Go `foregroundElicitationOnly` (`WithForegroundElicitationOnly`).
    pub(crate) foreground_elicitation_only: bool,
    /// Go `commandEvaluator` (`WithCommandEvaluatorFactory`).
    pub(crate) command_evaluator: Option<Option<super::commands::CommandEvaluatorFactory>>,
    /// Go `liveSessions` (`liveSessionsMu`).
    pub(crate) live_sessions: super::live_session::LiveSessions,
    /// Go `toolListTimeout` / `toolStartTimeout`.
    pub(crate) tool_list_timeout: Duration,
    pub(crate) tool_start_timeout: Duration,
    /// Go `responseCacheBypass`: sessions kept out of the response cache.
    pub(crate) response_cache_bypass: Option<ResponseCacheBypass>,
    /// Go `managedOAuth` / `unmanagedOAuthRedirectURI`, handed to every
    /// OAuth-capable toolset by `configure_toolset_handlers`.
    pub(crate) managed_oauth: bool,
    pub(crate) unmanaged_oauth_redirect_uri: String,
    /// Go `harnessFactory` (`WithHarnessFactory`): `None` = the global
    /// driver, `Some(None)` = harnesses disabled.
    pub(crate) harness_factory: Option<Option<super::harness::HarnessFactory>>,
}

/// Go `LocalRuntime`'s budget slot pair (`budgetStarted`, `budget`).
pub(crate) struct BudgetSlot {
    pub started: bool,
    pub set: Option<Arc<BudgetSet>>,
}

/// Go `LocalRuntime`. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct LocalRuntime {
    pub(crate) inner: Arc<Inner>,
}

/// Go `defaultToolListTimeout`.
pub const DEFAULT_TOOL_LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// Go `agentToolsetStatuses`: one status per toolset, declaration order.
pub async fn agent_toolset_statuses(a: &Agent) -> Vec<ruagent_tools::status::ToolsetStatus> {
    let mut out = Vec::new();
    for ts in a.tool_sets() {
        out.push(super::inspection::toolset_status(&ts).await);
    }
    out
}

/// Go `getAgentModelID`: empty when no model is configured.
pub fn get_agent_model_id(a: &Agent) -> Option<ModelId> {
    a.model().map(|m| m.id())
}

/// Go `Opt`s for `NewLocalRuntime`.
pub struct LocalRuntimeBuilder {
    team: Team,
    current_agent: String,
    session_store: Option<Arc<dyn Store>>,
    model_store: Option<Arc<dyn ModelStore>>,
    session_compaction: bool,
    cache_stable_prompts: bool,
    max_overflow_compactions: i32,
    retry_on_rate_limit: bool,
    stream_idle_timeout: Option<Duration>,
    now: Option<Clock>,
    steer_queue: Option<Arc<dyn MessageQueue>>,
    follow_up_queue: Option<Arc<dyn MessageQueue>>,
    hooks: Option<Arc<dyn HookDispatcher>>,
    hooks_registry: Option<Arc<ruagent_hooks::Registry>>,
    working_dir: String,
    env: Option<Vec<String>>,
    approval: Option<Arc<dyn Approval>>,
    permissions: Vec<NamedChecker>,
    permissions_info: Option<PermissionsInfo>,
    telemetry: Option<Arc<dyn Telemetry>>,
    budget_cfg: Option<BudgetConfig>,
    budgets_cfg: BTreeMap<String, BudgetConfig>,
    agent_budgets: BTreeMap<String, Vec<String>>,
    shared_budget: Option<BudgetSet>,
    transforms: Vec<RegisteredTransform>,
    models_dev_store: Option<Arc<ruagent_platform::modelsdev::Store>>,
    direct_elicitation: Option<ruagent_tools::elicitation::ElicitationHandler>,
    non_interactive: bool,
    foreground_elicitation_only: bool,
    harness_factory: Option<Option<super::harness::HarnessFactory>>,
    tool_list_timeout: Duration,
    tool_start_timeout: Duration,
    response_cache_bypass: Option<ResponseCacheBypass>,
    managed_oauth: bool,
    unmanaged_oauth_redirect_uri: String,
    command_evaluator: Option<Option<super::commands::CommandEvaluatorFactory>>,
    model_resolver: Option<Arc<dyn ModelResolver>>,
}

impl LocalRuntimeBuilder {
    /// Go `WithCommandEvaluatorFactory`: `None` leaves `${...}` expressions
    /// unexpanded even when a global evaluator is registered.
    pub fn with_command_evaluator_factory(
        mut self,
        factory: Option<super::commands::CommandEvaluatorFactory>,
    ) -> Self {
        self.command_evaluator = Some(factory);
        self
    }
    /// Go `WithToolListTimeout`: non-positive values keep the default.
    pub fn with_tool_list_timeout(mut self, d: Duration) -> Self {
        if !d.is_zero() {
            self.tool_list_timeout = d;
        }
        self
    }
    /// Go `WithToolStartTimeout`: non-positive values keep the default.
    pub fn with_tool_start_timeout(mut self, d: Duration) -> Self {
        if !d.is_zero() {
            self.tool_start_timeout = d;
        }
        self
    }
    /// Go `WithHarnessFactory`: this runtime's harness driver; `None`
    /// disables harnesses even when a global driver is registered.
    pub fn with_harness_factory(mut self, factory: Option<super::harness::HarnessFactory>) -> Self {
        self.harness_factory = Some(factory);
        self
    }
    /// Go `WithNonInteractive`: headless (e.g. MCP serve) runtimes decline
    /// elicitations instead of waiting for a user.
    pub fn with_non_interactive(mut self, v: bool) -> Self {
        self.non_interactive = v;
        self
    }
    /// Go `WithForegroundElicitationOnly`: the elicitation sink only serves
    /// the foreground, so background agents' requests are declined.
    pub fn with_foreground_elicitation_only(mut self) -> Self {
        self.foreground_elicitation_only = true;
        self
    }
    /// Go `WithElicitationHandler` (runtime.go:500): toolset elicitations
    /// during a run go to `handler` instead of the embedder's event path.
    pub fn with_elicitation_handler(
        mut self,
        handler: Option<ruagent_tools::elicitation::ElicitationHandler>,
    ) -> Self {
        self.direct_elicitation = handler;
        self
    }

    /// Go `WithMessageTransform`: applied to every model call after the
    /// built-in transforms, in registration order. An empty name is ignored.
    pub fn with_message_transform(
        mut self,
        name: impl Into<String>,
        transform: MessageTransform,
    ) -> Self {
        let name = name.into();
        if name.is_empty() {
            tracing::warn!("Ignoring message transform with empty name");
            return self;
        }
        self.transforms
            .push(RegisteredTransform { name, transform });
        self
    }
    /// Resolves model references for per-tool `model:` and skill `model:`
    /// overrides (Go `modelSwitcherCfg` + provider factory).
    pub fn with_model_resolver(mut self, r: Arc<dyn ModelResolver>) -> Self {
        self.model_resolver = Some(r);
        self
    }
    /// The models.dev store attachment capabilities resolve against (Go
    /// `modelsStore`); without one the embedded snapshot is used.
    pub fn with_models_dev_store(mut self, store: Arc<ruagent_platform::modelsdev::Store>) -> Self {
        self.models_dev_store = Some(store);
        self
    }
    pub fn with_current_agent(mut self, name: impl Into<String>) -> Self {
        self.current_agent = name.into();
        self
    }
    pub fn with_session_store(mut self, s: Arc<dyn Store>) -> Self {
        self.session_store = Some(s);
        self
    }
    pub fn with_model_store(mut self, s: Arc<dyn ModelStore>) -> Self {
        self.model_store = Some(s);
        self
    }
    /// Enables cache-stable prompts (Go user config `cache_stable_prompts`).
    pub fn with_cache_stable_prompts(mut self, v: bool) -> Self {
        self.cache_stable_prompts = v;
        self
    }
    pub fn with_session_compaction(mut self, v: bool) -> Self {
        self.session_compaction = v;
        self
    }
    /// Negative values clamp to 0.
    pub fn with_max_overflow_compactions(mut self, n: i32) -> Self {
        self.max_overflow_compactions = n.max(0);
        self
    }
    /// Go `WithRetryOnRateLimit`: retry 429s on the same model when no
    /// fallbacks are configured.
    pub fn with_retry_on_rate_limit(mut self) -> Self {
        self.retry_on_rate_limit = true;
        self
    }
    pub fn with_stream_idle_timeout(mut self, d: Duration) -> Self {
        self.stream_idle_timeout = Some(d);
        self
    }
    pub fn with_clock(mut self, now: Clock) -> Self {
        self.now = Some(now);
        self
    }
    pub fn with_steer_queue(mut self, q: Arc<dyn MessageQueue>) -> Self {
        self.steer_queue = Some(q);
        self
    }
    pub fn with_follow_up_queue(mut self, q: Arc<dyn MessageQueue>) -> Self {
        self.follow_up_queue = Some(q);
        self
    }
    pub fn with_hooks(mut self, h: Arc<dyn HookDispatcher>) -> Self {
        self.hooks = Some(h);
        self
    }
    /// Go `WithToolApproval`.
    /// Go `WithWorkingDir`: the directory hooks run in. Defaults to the
    /// process cwd.
    pub fn with_working_dir(mut self, dir: impl Into<String>) -> Self {
        self.working_dir = dir.into();
        self
    }
    /// Go `WithEnv`: the environment variables for hooks execution.
    pub fn with_env(mut self, env: Vec<String>) -> Self {
        self.env = Some(env);
        self
    }
    /// Go `WithHooksRegistry`: an embedder registry (e.g. with the snapshot
    /// builtin pre-registered); the runtime registers its builtins on top.
    pub fn with_hooks_registry(mut self, registry: Arc<ruagent_hooks::Registry>) -> Self {
        self.hooks_registry = Some(registry);
        self
    }
    pub fn with_tool_approval(mut self, a: Arc<dyn Approval>) -> Self {
        self.approval = Some(a);
        self
    }
    /// Team-tier permission checkers (agent YAML + user config).
    pub fn with_permissions(
        mut self,
        checkers: Vec<NamedChecker>,
        info: Option<PermissionsInfo>,
    ) -> Self {
        self.permissions = checkers;
        self.permissions_info = info;
        self
    }
    /// Go `WithTelemetry` (runtime.go): tests inject a recording
    /// implementation; production keeps [`DefaultTelemetry`].
    /// Go `WithManagedOAuth` (default on): the runtime runs the OAuth flow
    /// (state, PKCE, DCR) and elicits only the authorization URL.
    pub fn with_managed_oauth(mut self, managed: bool) -> Self {
        self.managed_oauth = managed;
        self
    }
    /// Go `WithUnmanagedOAuthRedirectURI`: the redirect URI of the
    /// client-driven OAuth contract used when managed OAuth is off.
    pub fn with_unmanaged_oauth_redirect_uri(mut self, uri: impl Into<String>) -> Self {
        self.unmanaged_oauth_redirect_uri = uri.into();
        self
    }
    /// Go `WithResponseCacheBypass`: keeps the sessions `bypass` reports
    /// out of the agents' response cache, lookup and storage alike; the
    /// cache keys on the question alone, which does not determine their
    /// answers.
    pub fn with_response_cache_bypass(mut self, bypass: ResponseCacheBypass) -> Self {
        self.response_cache_bypass = Some(bypass);
        self
    }
    pub fn with_telemetry(mut self, t: Arc<dyn Telemetry>) -> Self {
        self.telemetry = Some(t);
        self
    }
    /// Go `WithBudget` (runtime.go:649): the run-wide cost, token and
    /// wall-clock ceilings. A zero config leaves runs unbudgeted.
    pub fn with_budget(mut self, cfg: BudgetConfig) -> Self {
        if !BudgetConfig::is_zero(Some(&cfg)) {
            self.budget_cfg = Some(cfg);
        }
        self
    }
    /// Go `WithNamedBudgets` (runtime.go:660): no-ops when either map is
    /// empty; a named budget referenced by several agents is one shared
    /// pot, not a copy per agent.
    pub fn with_named_budgets(
        mut self,
        defs: BTreeMap<String, BudgetConfig>,
        agent_budgets: BTreeMap<String, Vec<String>>,
    ) -> Self {
        if defs.is_empty() || agent_budgets.is_empty() {
            return self;
        }
        self.budgets_cfg = defs;
        self.agent_budgets = agent_budgets;
        self
    }
    /// Go `withSharedBudget` (budget.go:343): spend against a budget an
    /// outer runtime already installed (compaction children, delegated
    /// runs) instead of installing a fresh one. No caller yet: Go's
    /// `runCompactionAgent` / `deriveBackground` child runtimes are not
    /// ported; Rust compaction calls the model directly (deviation —
    /// docs/port/runtime.md).
    #[allow(dead_code)]
    pub(crate) fn with_shared_budget(mut self, budget: BudgetSet) -> Self {
        self.shared_budget = Some(budget);
        self
    }

    /// Go `NewLocalRuntime`: the current agent must exist and have a model.
    pub fn build(self) -> Result<LocalRuntime> {
        let name = if self.current_agent.is_empty() {
            self.team.default_agent()?.name().to_string()
        } else {
            self.current_agent
        };
        let a = self.team.agent(&name)?;
        if a.model().is_none() {
            return Err(Error::Config(format!(
                "agent {} has no valid model",
                a.name()
            )));
        }
        // Go: default the working directory to the process cwd so builtin
        // hooks that look up files (add_prompt_files) find them.
        let working_dir = if self.working_dir.is_empty() {
            std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            self.working_dir
        };
        // Go `buildHooksExecutors`. Deviation: an explicit `with_hooks`
        // dispatcher (a Rust test seam) replaces the built executors.
        #[cfg_attr(not(test), allow(unused_variables))]
        let (hooks, hooks_executors) = match self.hooks {
            Some(h) => (Some(h), None),
            None => {
                let registry = self
                    .hooks_registry
                    .unwrap_or_else(|| Arc::new(ruagent_hooks::Registry::new()));
                ruagent_hooks::builtins::register_runtime(&registry)
                    .map_err(|e| Error::Other(anyhow::anyhow!("register builtin hooks: {e}")))?;
                register_evaluator_hook(&registry, &self.team);
                let executors = Arc::new(HooksExecutors::new(
                    &self.team,
                    &working_dir,
                    self.env,
                    Some(registry),
                ));
                (
                    Some(executors.clone() as Arc<dyn HookDispatcher>),
                    Some(executors),
                )
            }
        };
        let now = self.now.unwrap_or_else(|| Arc::new(Utc::now));
        let mut fallback = FallbackExecutor::new(now.clone());
        fallback.retry_on_rate_limit = self.retry_on_rate_limit;
        fallback.stream_idle_timeout = self.stream_idle_timeout;
        fallback.prepare = Some(Arc::new(MessagePreparer::new(
            self.transforms,
            self.models_dev_store,
            working_dir.clone(),
        )));
        let shared_budget = self.shared_budget.map(Arc::new);
        Ok(LocalRuntime {
            inner: Arc::new(Inner {
                team: self.team,
                current_agent: super::agent_router::AgentRouter::new(name),
                resume: Arc::new(ResumeChannel::default()),
                session_store: self
                    .session_store
                    .unwrap_or_else(|| Arc::new(InMemorySessionStore::new())),
                model_store: self.model_store,
                session_compaction: self.session_compaction,
                cache_stable_prompts: self.cache_stable_prompts,
                max_overflow_compactions: self.max_overflow_compactions,
                fallback,
                model_resolver: self.model_resolver,
                steer_queue: self.steer_queue.unwrap_or_else(|| {
                    Arc::new(InMemoryMessageQueue::new(DEFAULT_STEER_QUEUE_CAPACITY))
                }),
                follow_up_queue: self.follow_up_queue.unwrap_or_else(|| {
                    Arc::new(InMemoryMessageQueue::new(DEFAULT_FOLLOW_UP_QUEUE_CAPACITY))
                }),
                hooks,
                #[cfg(test)]
                hooks_executors,
                working_dir,
                approval: self.approval,
                permissions: self.permissions,
                permissions_info: self.permissions_info,
                startup_info_emitted: AtomicBool::new(false),
                pause: Mutex::new(None),
                active_compactions: Mutex::new(HashSet::new()),
                active_root_streams: AtomicI32::new(0),
                recall_handler: RwLock::new(None),
                telemetry: self.telemetry.unwrap_or_else(|| Arc::new(DefaultTelemetry)),
                now,
                budget_cfg: self.budget_cfg,
                budgets_cfg: self.budgets_cfg,
                agent_budgets: self.agent_budgets,
                budget: Mutex::new(BudgetSlot {
                    started: shared_budget.is_some(),
                    set: shared_budget,
                }),
                direct_elicitation: self.direct_elicitation,
                elicitation: Default::default(),
                sinks: Default::default(),
                non_interactive: self.non_interactive,
                foreground_elicitation_only: self.foreground_elicitation_only,
                harness_factory: self.harness_factory,
                tool_list_timeout: self.tool_list_timeout,
                live_sessions: Default::default(),
                command_evaluator: self.command_evaluator,
                tool_start_timeout: self.tool_start_timeout,
                response_cache_bypass: self.response_cache_bypass,
                managed_oauth: self.managed_oauth,
                unmanaged_oauth_redirect_uri: self.unmanaged_oauth_redirect_uri,
            }),
        })
    }
}

impl LocalRuntime {
    /// Go `NewLocalRuntime(ctx, team, opts...)`.
    pub fn builder(team: Team) -> LocalRuntimeBuilder {
        LocalRuntimeBuilder {
            team,
            current_agent: String::new(),
            session_store: None,
            model_store: None,
            session_compaction: true,
            cache_stable_prompts: false,
            max_overflow_compactions: DEFAULT_MAX_OVERFLOW_COMPACTIONS,
            retry_on_rate_limit: false,
            stream_idle_timeout: None,
            now: None,
            steer_queue: None,
            follow_up_queue: None,
            hooks: None,
            hooks_registry: None,
            working_dir: String::new(),
            env: None,
            approval: None,
            permissions: Vec::new(),
            permissions_info: None,
            telemetry: None,
            budget_cfg: None,
            budgets_cfg: BTreeMap::new(),
            agent_budgets: BTreeMap::new(),
            shared_budget: None,
            transforms: Vec::new(),
            models_dev_store: None,
            direct_elicitation: None,
            model_resolver: None,
            non_interactive: false,
            foreground_elicitation_only: false,
            harness_factory: None,
            tool_list_timeout: DEFAULT_TOOL_LIST_TIMEOUT,
            command_evaluator: None,
            tool_start_timeout: ruagent_tools::startable::DEFAULT_START_TIMEOUT,
            response_cache_bypass: None,
            managed_oauth: true,
            unmanaged_oauth_redirect_uri: String::new(),
        }
    }

    pub fn team(&self) -> &Team {
        &self.inner.team
    }

    /// Go `AgentExecutionCapabilities` (execution_capabilities.go): the
    /// execution integration of the team agent `name`; `None` when unknown.
    pub fn agent_execution_capabilities(
        &self,
        name: &str,
    ) -> Option<super::inspection::ExecutionCapabilities> {
        let a = self.inner.team.agent(name).ok()?;
        super::inspection::capabilities(Some(&a))
    }

    /// Go `workingDir`.
    pub fn working_dir(&self) -> &str {
        &self.inner.working_dir
    }

    /// Go `hooksExec`: the pre-built executor for `a`, `None` for an agent
    /// without one or when `with_hooks` replaced the executors.
    #[cfg(test)]
    pub(crate) fn hooks_exec(&self, a: &Agent) -> Option<&ruagent_hooks::Executor> {
        self.inner.hooks_executors.as_ref()?.get(a.name())
    }

    pub(crate) fn current_name(&self) -> String {
        self.inner.current_agent.name()
    }

    /// Go `CurrentAgent`.
    pub fn current_agent(&self) -> Arc<Agent> {
        self.inner
            .team
            .agent(&self.current_name())
            .or_else(|_| self.inner.team.default_agent())
            .expect("team validated at build")
    }

    /// Go `agentRouter.ResolveSession`: a routed session's activated agent,
    /// then a session-local handoff, then the pinned agent, then the
    /// runtime's current agent.
    pub fn resolve_session_agent(&self, sess: &SharedSession) -> Arc<Agent> {
        let names = {
            let s = sess.read().unwrap();
            [
                s.route_agent.clone(),
                s.handoff_agent.clone(),
                s.agent_name.clone(),
            ]
        };
        for name in names.iter().filter(|n| !n.is_empty()) {
            if let Ok(a) = self.inner.team.agent(name) {
                return a;
            }
        }
        self.current_agent()
    }

    pub(crate) fn set_current(&self, name: &str) {
        self.inner.current_agent.set(name);
    }

    pub(crate) fn now_rfc3339(&self) -> String {
        (self.inner.now)().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    /// Go `persist` / `writeStore`: store failures are logged, never fatal.
    /// Sub-sessions are persisted with their parent.
    pub(crate) fn is_persisted(sess: &SharedSession) -> bool {
        !sess.read().unwrap().is_sub_session()
    }

    pub(crate) async fn store_message(&self, sess: &SharedSession, msg: &session::Message) {
        if !Self::is_persisted(sess) {
            return;
        }
        let id = sess.read().unwrap().id.clone();
        if let Err(e) = self.inner.session_store.add_message(&id, msg).await {
            tracing::warn!(session_id = %id, error = %e, "Failed to persist message");
        }
    }

    /// Go `emitPrompt`'s persist step: a run's prompt is stored once across
    /// repeated runs (`AddRunPrompt`).
    pub(crate) async fn store_run_prompt(&self, sess: &SharedSession, msg: &session::Message) {
        if !Self::is_persisted(sess) {
            return;
        }
        let id = sess.read().unwrap().id.clone();
        if let Err(e) = self.inner.session_store.add_run_prompt(&id, msg).await {
            tracing::warn!(session_id = %id, error = %e, "Failed to persist run prompt");
        }
    }

    pub(crate) async fn store_usage(&self, sess: &SharedSession) {
        if !Self::is_persisted(sess) {
            return;
        }
        let (id, i, o, c) = {
            let s = sess.read().unwrap();
            (
                s.id.clone(),
                s.input_tokens,
                s.output_tokens,
                s.total_cost(),
            )
        };
        if let Err(e) = self
            .inner
            .session_store
            .update_session_tokens(&id, i, o, c)
            .await
        {
            tracing::warn!(session_id = %id, error = %e, "Failed to persist usage");
        }
    }

    /// Go `persist(..., "evaluator usage", store.AddEvaluation)`
    /// (evaluator_usage.go:114): bounded, never fatal, skipped for
    /// sub-sessions like the other store writes.
    pub(crate) async fn store_evaluation(
        &self,
        sess: &SharedSession,
        evaluation: &session::Evaluation,
    ) {
        if !Self::is_persisted(sess) {
            return;
        }
        let id = sess.read().unwrap().id.clone();
        if let Err(e) = self
            .inner
            .session_store
            .add_evaluation(&id, evaluation)
            .await
        {
            tracing::warn!(session_id = %id, error = %e, "Failed to persist evaluator usage");
        }
    }

    /// Go `addAgentMessage` (tool_dispatch.go:233), draft-less form:
    /// synthetic assistant messages get a uuid and their text is announced
    /// on the wire before `message_added`.
    pub(crate) async fn add_agent_message(
        &self,
        sess: &SharedSession,
        a: &Agent,
        mut msg: ChatMessage,
        events: &EventSink,
    ) {
        let synthetic = msg.role == MessageRole::Assistant && msg.message_id.is_empty();
        if synthetic {
            msg.message_id = Uuid::new_v4().to_string();
        }
        let session_msg = session::Message {
            id: 0,
            agent_name: a.name().into(),
            message: msg.clone(),
            implicit: false,
        };
        let sid = {
            let mut s = sess.write().unwrap();
            s.add_message(session_msg.clone());
            s.id.clone()
        };
        self.store_message(sess, &session_msg).await;
        if synthetic && !msg.content.is_empty() {
            events.emit(Event::agent_choice(
                a.name(),
                &sid,
                &msg.content,
                &msg.message_id,
            ));
        }
        events.emit(Event::message_added(&sid, &session_msg, a.name()));
    }

    pub(crate) async fn store_session_metadata(&self, sess: &SharedSession) {
        if !Self::is_persisted(sess) {
            return;
        }
        let snap = sess.read().unwrap().clone();
        if let Err(e) = self.inner.session_store.update_session(&snap).await {
            tracing::warn!(session_id = %snap.id, error = %e, "Failed to persist session");
        }
    }

    /// Go `addMessage`: records, persists and emits MessageAdded.
    pub(crate) async fn add_message(
        &self,
        sess: &SharedSession,
        msg: session::Message,
        agent: &str,
        events: &EventSink,
    ) {
        let sid = {
            let mut s = sess.write().unwrap();
            s.add_message(msg.clone());
            s.id.clone()
        };
        self.store_message(sess, &msg).await;
        events.emit(Event::message_added(&sid, &msg, agent));
    }

    /// Go `emitError`.
    pub(crate) async fn emit_error(
        &self,
        sess: &SharedSession,
        code: &str,
        msg: &str,
        events: &EventSink,
    ) {
        let sid = sess.read().unwrap().id.clone();
        if Self::is_persisted(sess) {
            let e = session::Error {
                message: msg.into(),
                code: code.into(),
                agent_name: String::new(),
                created_at: self.now_rfc3339(),
            };
            if let Err(err) = self.inner.session_store.add_error(&sid, &e).await {
                tracing::warn!(session_id = %sid, error = %err, "Failed to persist error");
            }
        }
        events.emit(Event::error_for_session(&sid, code, msg));
    }

    /// Go `getModel` via the models store.
    pub(crate) async fn model_definition(
        &self,
        ctx: &Context,
        id: &ModelId,
    ) -> Option<ModelDefinition> {
        let store = self.inner.model_store.as_ref()?;
        match store.get_model(ctx, id).await {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::debug!(model_id = %id, error = %e, "Failed to get model definition");
                None
            }
        }
    }

    /// Go `resolveContextLimit` (catalogue lookup only).
    pub(crate) async fn context_limit(&self, ctx: &Context, id: &ModelId) -> i64 {
        self.model_definition(ctx, id)
            .await
            .map_or(0, |m| m.context_limit)
    }

    /// Go `getEffectiveModelID`: the pinned fallback during a cooldown.
    pub(crate) fn effective_model_id(&self, a: &Agent) -> Option<ModelId> {
        let fallbacks = a.fallback_models();
        if let Some(s) = self.inner.fallback.cooldowns.get(a.name()) {
            if let Some(m) = fallbacks.get(s.fallback_index) {
                return Some(m.id());
            }
        }
        a.configured_models().first().map(|m| m.id())
    }

    /// Go `SessionUsage`.
    pub fn session_usage(sess: &Session, context_limit: i64, compaction_threshold: f64) -> Usage {
        let (i, o) = sess.usage();
        Usage {
            input_tokens: i,
            output_tokens: o,
            context_length: i + o,
            context_limit,
            cost: sess.own_cost() + sess.embedded_sub_session_cost(),
            compaction_threshold,
            ..Default::default()
        }
    }

    /// Go `agentDetailsFromTeam` (sync half): the effective model accounts
    /// for an active fallback cooldown.
    fn agent_details(&self) -> Vec<AgentDetails> {
        self.inner
            .team
            .agents_info()
            .into_iter()
            .map(|i| {
                let (mut provider, mut model) = (i.provider, i.model);
                if let Ok(a) = self.inner.team.agent(&i.name) {
                    if let Some(s) = self.inner.fallback.cooldowns.get(&i.name) {
                        if let Some(fb) = a.fallback_models().get(s.fallback_index) {
                            let id = fb.id();
                            provider = id.provider.clone();
                            model = id.model.clone();
                        }
                    }
                }
                AgentDetails {
                    name: i.name,
                    description: i.description,
                    provider,
                    model,
                    thinking: String::new(),
                }
            })
            .collect()
    }

    /// Go `agentDetailsFromTeamWithPending`: details with thinking labels,
    /// plus the harness configs whose effort discovery is still pending.
    pub async fn agent_details_from_team_with_pending(
        &self,
        ctx: &Context,
    ) -> (
        Vec<AgentDetails>,
        Vec<ruagent_config::latest::HarnessConfig>,
    ) {
        let mut details = self.agent_details();
        let mut pending = Vec::new();
        for d in &mut details {
            let Ok(a) = self.inner.team.agent(&d.name) else {
                continue;
            };
            if let Some(h) = a.harness() {
                let (label, waiting) = self
                    .harness_thinking_label_with_pending(ctx, Some(&h))
                    .await;
                d.thinking = label;
                if waiting {
                    pending.push(h);
                }
            } else {
                d.thinking = self.agent_thinking_label(ctx, &a).await;
            }
        }
        (details, pending)
    }

    /// Go `agentThinkingLabel`. Deviation: providers expose no model config,
    /// so only harness agents get a label here.
    pub async fn agent_thinking_label(&self, ctx: &Context, a: &Agent) -> String {
        match a.harness() {
            Some(h) => self.harness_thinking_label(ctx, Some(&h)).await,
            None => String::new(),
        }
    }

    /// Go `requestAgent`: a routed session restarts each request at the
    /// entry agent.
    pub(crate) fn request_agent(&self, sess: &SharedSession) -> Arc<Agent> {
        let (routed, pinned) = {
            let s = sess.read().unwrap();
            (s.is_routed(), s.agent_name.is_empty())
        };
        if routed && pinned {
            return self.current_agent();
        }
        self.resolve_session_agent(sess)
    }

    /// Go `CurrentAgentCommands`.
    pub fn current_agent_commands(&self) -> ruagent_config::types::Commands {
        self.current_agent().commands().clone()
    }

    /// Go `AgentToolsetStatuses`: side-effect-free; unknown agents yield none.
    pub async fn agent_toolset_statuses(
        &self,
        name: &str,
    ) -> Vec<ruagent_tools::status::ToolsetStatus> {
        match self.inner.team.agent(name) {
            Ok(a) => agent_toolset_statuses(&a).await,
            Err(_) => Vec::new(),
        }
    }

    /// Go `WithToolListTimeout` / `WithToolStartTimeout` values.
    pub fn tool_list_timeout(&self) -> Duration {
        self.inner.tool_list_timeout
    }
    pub fn tool_start_timeout(&self) -> Duration {
        self.inner.tool_start_timeout
    }

    pub(crate) fn emit_team_info(&self, current: &str, events: &EventSink) {
        events.emit(Event::team_info(self.agent_details(), current));
    }

    pub(crate) fn emit_agent_warnings(a: &Agent, events: &EventSink) {
        let w = a.drain_warnings();
        if w.is_empty() {
            return;
        }
        events.emit(Event::warning(&format_tool_warning(a, &w), a.name()));
    }

    /// Go `isPaused`.
    pub(crate) fn is_paused(&self) -> bool {
        self.inner.pause.lock().unwrap().is_some()
    }

    /// Go `waitIfPaused`: false when cancelled while paused.
    pub(crate) async fn wait_if_paused(&self, ctx: &Context) -> bool {
        let tok = self.inner.pause.lock().unwrap().clone();
        let Some(tok) = tok else { return true };
        tokio::select! {
            _ = tok.cancelled() => true,
            _ = ctx.cancelled() => false,
        }
    }

    /// Go `CancelSteer`.
    pub fn cancel_steer(&self, id: &str) -> bool {
        self.inner.steer_queue.cancel(id)
    }
    /// Go `CancelFollowUp`.
    pub fn cancel_follow_up(&self, id: &str) -> bool {
        self.inner.follow_up_queue.cancel(id)
    }

    /// Go `SetRecallHandler`: registers an embedder-owned wake-up path for
    /// tool recalls. When unset, recalls fall back to the steer queue and
    /// are consumed by the next active RunStream.
    pub fn set_recall_handler(&self, handler: Option<RecallHandler>) {
        *self.inner.recall_handler.write().unwrap() = handler;
    }

    /// Go `LocalRuntime.recall`: delivers a tool-produced recall. While a
    /// root stream is active it steers mid-turn; otherwise the embedder
    /// handler (when set) wakes an idle UI/session. Deviation: Go keeps this
    /// private (its caller is the `processToolCalls` recall path, not
    /// ported); it is public here so embedders can reach the handler path
    /// until that call site lands.
    pub fn recall(&self, ctx: &Context, mut msg: QueuedMessage) -> Result<()> {
        msg.recall = true;
        if self.inner.active_root_streams.load(Ordering::SeqCst) > 0 {
            return self.steer(ctx, msg);
        }
        let guard = self.inner.recall_handler.read().unwrap();
        let Some(handler) = guard.clone() else {
            // Steer under the read lock so a concurrent set_recall_handler
            // cannot miss the message (Go holds recallMu.RLock across Steer).
            return self.steer(ctx, msg);
        };
        drop(guard);
        if !handler(ctx.clone(), msg) {
            return Err(Error::Other(anyhow::anyhow!(
                "recall handler rejected message"
            )));
        }
        Ok(())
    }

    /// Go `SetAgentModel` for inline provider instances: an empty list
    /// clears the override. Model-ref resolution needs the provider
    /// registry (not ported).
    pub fn set_agent_model_providers(
        &self,
        agent_name: &str,
        models: Vec<Arc<dyn ruagent_core::provider::Provider>>,
    ) -> Result<()> {
        self.inner
            .team
            .agent(agent_name)?
            .set_model_override(models);
        Ok(())
    }
}

/// Go `formatToolWarning`.
pub(crate) fn format_tool_warning(a: &Agent, warnings: &[String]) -> String {
    let mut s = format!(
        "Some toolsets failed to initialize for agent '{}'.\n\nDetails:\n\n",
        a.name()
    );
    for w in warnings {
        s.push_str(&format!("- {w}\n"));
    }
    s.truncate(s.trim_end_matches('\n').len());
    s
}

#[async_trait]
impl Runtime for LocalRuntime {
    fn current_agent_handle(&self) -> Option<Arc<Agent>> {
        Some(self.current_agent())
    }
    /// Go `CurrentAgentSkillsToolset`.
    fn current_agent_skills_toolset(
        &self,
    ) -> Option<Arc<ruagent_tools::builtin::skills::SkillsToolSet>> {
        super::skill_runner::agent_skills_toolset(&self.current_agent())
    }
    /// Go `SessionAgentCommands`: the session's pinned agent, else the
    /// current agent (`resolve_session_agent` falls back to it).
    fn session_agent_commands(
        &self,
        _ctx: &Context,
        sess: Option<&SharedSession>,
    ) -> ruagent_config::types::Commands {
        match sess {
            Some(sess) => self.request_agent(sess).commands().clone(),
            None => self.current_agent().commands().clone(),
        }
    }
    /// Go `ContextBreakdown` (see `context_breakdown`).
    async fn context_breakdown(
        &self,
        ctx: &Context,
        sess: &SharedSession,
    ) -> Result<super::context_breakdown::ContextBreakdown> {
        self.compute_context_breakdown(ctx, sess).await
    }
    /// Go `PrepareSideQuery` (see `side_query`).
    async fn prepare_side_query(
        &self,
        ctx: &Context,
        sess: &SharedSession,
    ) -> Result<super::side_query::SideQuery> {
        self.prepare_side_query_snapshot(ctx, sess).await
    }
    /// Go `RunSkillFork` (see `skill_fork_entry`).
    async fn run_skill_fork_for_session(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        args: ruagent_tools::builtin::skills::RunSkillArgs,
        events: &EventSink,
    ) -> Result<ruagent_core::tools::ToolCallResult> {
        self.run_skill_fork_standalone(ctx, sess, args, events)
            .await
    }
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        let a = self.current_agent();
        CurrentAgentInfo {
            name: a.name().into(),
            description: a.description().into(),
            // Go runtime.go:959: `Commands: currentAgent.Commands()`.
            commands: a.commands().clone(),
        }
    }

    fn current_agent_name(&self, _ctx: &Context) -> String {
        self.current_name()
    }

    /// Go `SetCurrentAgent` → `agentRouter.SetValidated`.
    fn set_current_agent(&self, _ctx: &Context, agent_name: &str) -> Result<()> {
        self.inner.team.agent(agent_name)?;
        self.set_current(agent_name);
        tracing::debug!(agent = agent_name, "Switched current agent");
        Ok(())
    }

    async fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.current_agent().tools(ctx).await
    }

    /// Go `SessionAgentTools`: the request agent's tools.
    async fn session_agent_tools(
        &self,
        ctx: &Context,
        sess: &SharedSession,
    ) -> Option<Result<Vec<Tool>>> {
        // Go `SessionAgentTools`: the tools are bound to the request agent's
        // skill-content policy. (Go also lends them the conversation's todo
        // lists; Rust command tools run without them.)
        let a = self.request_agent(sess);
        let tools = match a.tools(ctx).await {
            Ok(t) => t,
            Err(e) => return Some(Err(e)),
        };
        let rt = super::skill_content::SkillRuntime {
            hooks: self.inner.hooks.clone(),
            session_id: sess.read().unwrap().id.clone(),
            agent: a,
        };
        Some(Ok(super::skill_content::bind_skill_runtime(tools, rt)))
    }

    /// Go `LocalRuntime.CommandEvaluatorFactory`.
    fn command_evaluator_factory(
        &self,
    ) -> Option<Option<super::commands::CommandEvaluatorFactory>> {
        self.inner.command_evaluator.clone()
    }

    async fn restart_toolset(&self, _ctx: &Context, name: &str) -> Result<()> {
        // Restartable toolsets live in ruagent_tools::lifecycle (not wired).
        Err(Error::Other(anyhow::anyhow!(
            "toolset {name:?} not found or not restartable"
        )))
    }

    async fn emit_startup_info(&self, ctx: &Context, sess: &SharedSession, events: &EventSink) {
        if self
            .inner
            .startup_info_emitted
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let a = self.current_agent();
        let model_id = self.effective_model_id(&a);
        let Some(pending) = self.emit_agent_and_team_info(ctx, &a, events).await else {
            return;
        };
        let limit = self
            .context_limit_for_agent_model(ctx, &a, model_id.as_ref())
            .await;
        let snap = sess.read().unwrap().clone();
        let (i, o) = snap.usage();
        if i > 0 || o > 0 {
            let mut usage = Self::session_usage(
                &snap,
                limit,
                a.compaction_trigger().effective_fraction(limit),
            );
            if let Some(m) = snap
                .messages
                .iter()
                .rev()
                .filter_map(|it| it.message.as_ref())
                .find(|m| m.message.role == ruagent_core::chat::MessageRole::Assistant)
            {
                usage.last_message = Some(super::event::MessageUsage {
                    usage: m.message.usage.clone().unwrap_or_default(),
                    cost: m.message.cost,
                    model: m.message.model.clone(),
                    finish_reason: m.message.finish_reason.clone(),
                });
            }
            events.emit(Event::token_usage(&snap.id, a.name(), usage));
        }
        if ctx.is_cancelled() {
            return;
        }
        // Go EmitStartupInfo: startup never prompts the user.
        let quiet = ruagent_tools::interactive::without_interactive_prompts(ctx);
        self.emit_tools_progressively(&quiet, &a, events).await;
        Self::emit_agent_warnings(&a, events);
        self.refresh_pending_harnesses(ctx, pending, events).await;
    }

    fn emit_agent_info(&self, _ctx: &Context, events: &EventSink) {
        let a = self.current_agent();
        let model = self
            .effective_model_id(&a)
            .map(|m| m.to_string())
            .unwrap_or_default();
        events.emit(Event::agent_info(
            a.name(),
            &model,
            a.description(),
            a.welcome_message(),
            0,
        ));
        self.emit_team_info(a.name(), events);
    }

    fn reset_startup_info(&self) {
        self.inner
            .startup_info_emitted
            .store(false, Ordering::SeqCst);
    }

    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        // Go loop.go:456 / configureToolsetHandlers: the run's toolsets
        // elicit through the scope (the direct handler, else the bridge).
        let ctx = ruagent_tools::elicitation::with_handler_scope(
            ctx,
            ruagent_tools::elicitation::HandlerScope {
                elicitation: Some(self.scoped_elicitation_handler()),
                oauth_success: None,
            },
        );
        self.run_stream_with(&ctx, sess, None)
    }

    async fn run(&self, ctx: &Context, sess: SharedSession) -> Result<Vec<session::Message>> {
        let ctx = ctx.child();
        let mut rx = self.run_stream(&ctx, sess.clone());
        let mut err = None;
        while let Some(e) = rx.recv().await {
            if let Event::Error { error, .. } = e {
                err = Some(error);
                // Cancel before draining so error returns cannot strand the producer.
                ctx.cancel.cancel();
                break;
            }
        }
        while rx.recv().await.is_some() {}
        if let Some(e) = err {
            return Err(Error::Other(anyhow::anyhow!(e)));
        }
        let msgs = sess.read().unwrap().get_all_messages();
        Ok(msgs)
    }

    fn resume(&self, _ctx: &Context, req: ResumeRequest) {
        tracing::debug!(agent = %self.current_name(), kind = ?req.kind, reason = %req.reason, "Resuming runtime");
        if !self.inner.resume.send(req) {
            tracing::debug!("Resume channel not ready; resume signal dropped");
        }
    }

    fn resume_elicitation(
        &self,
        _ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        self.resume_elicitation_impl(action, content, elicitation_id)
    }

    fn cancel_elicitations(&self) {
        self.cancel_elicitations_impl();
    }

    fn on_elicitation_request(&self, handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {
        self.set_elicitation_sink(handler);
    }

    fn on_elicitation_request_with_context(&self, handler: Option<super::ContextSinkHandler>) {
        self.set_elicitation_context_sink(handler);
    }

    fn on_tools_changed(&self, handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {
        self.set_tools_changed_handler(handler);
    }

    fn on_background_event(&self, handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {
        self.set_background_event_handler(handler);
    }

    fn compact_live_session(
        &self,
        _ctx: &Context,
        session_id: &str,
        additional_prompt: &str,
        events: EventSink,
    ) -> Option<Result<()>> {
        Some(self.compact_live_session_request(session_id, additional_prompt, events))
    }

    fn on_background_event_with_context(&self, handler: Option<super::ContextSinkHandler>) {
        self.set_background_event_context_handler(handler);
    }

    fn session_store(&self) -> Arc<dyn Store> {
        self.inner.session_store.clone()
    }

    async fn summarize(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        additional_prompt: &str,
        events: &EventSink,
    ) {
        if let Err(e) = self
            .compact_with_reason(
                ctx,
                sess,
                additional_prompt,
                super::session_compaction::COMPACTION_REASON_MANUAL,
                events,
            )
            .await
        {
            self.emit_error(sess, "", &e.to_string(), events).await;
        }
    }

    async fn update_session_title(
        &self,
        _ctx: &Context,
        sess: &SharedSession,
        title: &str,
    ) -> Result<()> {
        let id = {
            let mut s = sess.write().unwrap();
            s.title = title.into();
            s.id.clone()
        };
        self.inner
            .session_store
            .update_session_title(&id, title)
            .await
    }

    /// Go `TitleGenerator`, harness half: a harness agent's driver titles
    /// the session. Deviation: model-backed agents keep the trait default
    /// (`None`; the runtime contract pins it until title generation from
    /// `Agent::title_models` is wired for local runtimes).
    fn title_generator(&self, _ctx: &Context) -> Option<crate::sessiontitle::Generator> {
        let a = self.current_agent();
        if a.has_harness() {
            return self.harness_title_generator(&a);
        }
        None
    }

    fn permissions_info(&self) -> Option<PermissionsInfo> {
        self.inner.permissions_info.clone()
    }

    fn steer(&self, ctx: &Context, msg: QueuedMessage) -> Result<()> {
        if !self.inner.steer_queue.enqueue(ctx, msg) {
            return Err(Error::Other(anyhow::anyhow!(ERR_STEER_QUEUE_FULL)));
        }
        Ok(())
    }

    fn follow_up(&self, ctx: &Context, msg: QueuedMessage) -> Result<()> {
        if !self.inner.follow_up_queue.enqueue(ctx, msg) {
            return Err(Error::Other(anyhow::anyhow!(ERR_FOLLOW_UP_QUEUE_FULL)));
        }
        Ok(())
    }

    /// Go `PendingMessageCanceler.CancelSteer` (delegates to the inherent
    /// port of `LocalRuntime.CancelSteer`).
    fn cancel_steer(&self, id: &str) -> bool {
        LocalRuntime::cancel_steer(self, id)
    }
    /// Go `PendingMessageCanceler.CancelFollowUp`.
    fn cancel_follow_up(&self, id: &str) -> bool {
        LocalRuntime::cancel_follow_up(self, id)
    }
    /// Go `MirrorsElicitationOnRunStream` (elicitation.go:387): the sink is
    /// the exactly-once delivery point; the RunStream copy is a mirror.
    fn mirrors_elicitation_on_run_stream(&self) -> bool {
        true
    }

    fn queue_status(&self) -> QueueStatus {
        let (sd, sc) = self.inner.steer_queue.status().unwrap_or_default();
        let (fd, fc) = self.inner.follow_up_queue.status().unwrap_or_default();
        QueueStatus {
            steer_depth: sd,
            steer_capacity: sc,
            followup_depth: fd,
            followup_capacity: fc,
        }
    }

    fn toggle_pause(&self, _ctx: &Context) -> Result<bool> {
        let mut p = self.inner.pause.lock().unwrap();
        match p.take() {
            Some(tok) => {
                tok.cancel();
                Ok(false)
            }
            None => {
                *p = Some(CancellationToken::new());
                Ok(true)
            }
        }
    }

    fn set_agent_model(&self, _ctx: &Context, agent_name: &str, model_ref: &str) -> Result<()> {
        let a = self.inner.team.agent(agent_name)?;
        if model_ref.is_empty() {
            a.set_model_override(Vec::new());
            return Ok(());
        }
        Err(super::unsupported())
    }
}

#[cfg(test)]
#[path = "hooks_wiring_tests.rs"]
mod hooks_wiring_tests;
