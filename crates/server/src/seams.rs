//! Seams between the ported `pkg/server` session manager and crates that
//! other teams are still landing (`crates/runtime`, teamloader, eventmerge,
//! sessiontitle). Each seam mirrors a Go type assertion, interface or
//! package-level function that `session_manager.go` depends on; the default
//! implementations reproduce Go behaviour for a runtime/team that lacks the
//! capability, so the manager stays correct until the real implementations
//! land. See docs/port/server.md §5 for the running deviation list.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use ruagent_config::latest::BudgetConfig;
use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::model_switcher::{ModelSwitcher, ModelSwitcherConfig};
use ruagent_runtime::runtime::LocalRuntimeBuilder;
use ruagent_runtime::runtime::{Event, QueuedMessage, Runtime};
use ruagent_runtime::session::store::Store;
use ruagent_runtime::session::{SharedSession, TitleState};
use ruagent_runtime::sessiontitle::Generator;
use ruagent_runtime::team::Team;
use tokio::sync::mpsc;

use crate::mcp_apps::{mcp_app_unavailable, ReadResourceResult};

/// Go `runtime.Runtime` plus the optional server-side interface Go
/// resolves by type assertion in `session_manager.go`:
/// `recallHandlerSetter` (line 475). The default reproduces Go's
/// "assertion fails" outcome: no recall handler is installed.
///
/// Go's `runtime.Runtime` interface itself already carries
/// `OnElicitationRequest`, `OnBackgroundEvent`, `OnToolsChanged`,
/// `AvailableModels`, `SupportsModelSwitching` and `Close`; those are on
/// the frozen [`Runtime`] trait in `crates/runtime` (qw-d1) and are not
/// repeated here.
#[async_trait::async_trait]
pub trait ServerRuntime: Runtime {
    /// Go `SetRecallHandler` (`nil` unregisters). Go's
    /// `runtime.RecallHandler` is a synchronous `func(context.Context,
    /// runtime.QueuedMessage) bool`; the Rust seam returns a future because
    /// recall delivery persists through the async session store before the
    /// run starts. Documented deviation (docs/port/server.md §5).
    fn set_recall_handler(&self, _handler: Option<RecallHandler>) {}

    /// Go `runtime.MCPApps.ReadMCPApp` (pkg/runtime/mcp_apps.go:25): an
    /// optional capability of a runtime built with `WithMCPApps`. The
    /// default reproduces Go's failed type assertion in `appRuntime`
    /// (mcp_apps.go:22) — the runtime does not serve MCP apps.
    async fn read_mcp_app(
        &self,
        _ctx: &Context,
        _sess: Option<&SharedSession>,
        _app_id: &str,
    ) -> Result<ReadResourceResult> {
        Err(mcp_app_unavailable())
    }

    /// Go `runtime.MCPApps.CallMCPAppTool` (pkg/runtime/mcp_apps.go:26):
    /// streams the tool-call events. Go returns `<-chan Event`; the seam
    /// carries a plain `mpsc::Receiver` (the public type that crosses the
    /// runtime boundary). The HTTP handlers that call these two
    /// (`readMCPApp`/`callMCPAppTool`) land with the slice-2 `Server`
    /// router (docs/port/server.md).
    async fn call_mcp_app_tool(
        &self,
        _ctx: &Context,
        _sess: Option<&SharedSession>,
        _app_id: &str,
        _name: &str,
        _args: serde_json::Map<String, serde_json::Value>,
    ) -> Result<mpsc::Receiver<Event>> {
        Err(mcp_app_unavailable())
    }
}

/// Go `runtime.RecallHandler` (pkg/runtime/message_queue.go): delivers a
/// tool-produced recall; the bool reports whether the handler took it.
pub type RecallHandler =
    Arc<dyn Fn(Context, QueuedMessage) -> BoxFuture<'static, bool> + Send + Sync>;

/// Go `runtime.WithRecall` / `runtime.IsRecall` (pkg/runtime/message_queue.go):
/// the recall flag rides on the context so an injector can tell a recalled
/// turn from a user-typed one. These now live in `crates/runtime` (qw-d1
/// landed `runtime/message_queue.rs`, keyed by its own `RecallKey`); they are
/// re-exported here so the recall pump's `seams::with_recall` call site is
/// unchanged and the server no longer keys a parallel stopgap flag.
pub use ruagent_runtime::runtime::message_queue::{is_recall, with_recall};

// ---------------------------------------------------------------------------
// Team loading (slice 2: runtimeForSession).
// ---------------------------------------------------------------------------

/// Go `teamloader.LoadWithConfig` as reached through
/// `SessionManager.loadTeamWithConfig` (session_manager.go:1990). Being
/// ported by qw-a1; the seam lets the manager compile and run until then.
#[async_trait::async_trait]
pub trait TeamLoader: Send + Sync {
    /// `agent_filename` resolves against the manager's `Sources`; Go passes
    /// the working directory via `teamloader.WithWorkingDir`.
    #[allow(clippy::too_many_arguments)]
    async fn load_with_config(
        &self,
        ctx: &Context,
        agent_filename: &str,
        run_config: &ruagent_configload::config::RuntimeConfig,
        working_dir: Option<&str>,
    ) -> Result<LoadedTeam>;
}

/// Go `teamloader.LoadResult` (pkg/teamloader/teamloader.go:208): the
/// fields `runtimeForSession` consumes.
pub struct LoadedTeam {
    pub team: Team,
    /// Go `Models`/`Providers`/`ProviderRegistry`/`AgentDefaultModels`/
    /// `EncryptedConfig`, as the model switcher reads them. `None` leaves
    /// the runtime without a model switcher. `models_gateway` and
    /// `env_provider` are overwritten from the manager's runtime config
    /// (Go reads both from `rc`).
    pub model_switcher: Option<ModelSwitcherConfig>,
    /// Go `Budget`: the run-wide ceiling, `None` when the manifest sets none.
    pub budget: Option<BudgetConfig>,
    /// Go `Budgets`/`AgentBudgets`: named budgets and the names each agent
    /// declared.
    pub budgets: BTreeMap<String, BudgetConfig>,
    pub agent_budgets: BTreeMap<String, Vec<String>>,
}

impl LoadedTeam {
    /// A load result carrying only the team.
    pub fn new(team: Team) -> Self {
        Self {
            team,
            model_switcher: None,
            budget: None,
            budgets: BTreeMap::new(),
            agent_budgets: BTreeMap::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Runtime construction (slice 2: runtimeForSession).
// ---------------------------------------------------------------------------

/// Go `runtimeForSession`'s `[]runtime.Opt` (session_manager.go:2036-2049),
/// as data: a factory applies them to its runtime builder
/// ([`RuntimeOptions::apply`] for a [`LocalRuntimeBuilder`]). Go's
/// `WithTracer` has no counterpart (no runtime tracer seam) and
/// `WithModelsDevFallback` is folded into `models_dev_store` (the config's
/// store already applies the fallback).
pub struct RuntimeOptions {
    /// Go `WithCurrentAgent`: the resolved agent name.
    pub current_agent: String,
    /// Go `WithManagedOAuth(false)`: the API client drives OAuth.
    pub managed_oauth: bool,
    /// Go `WithUnmanagedOAuthRedirectURI(rc.MCPOAuthRedirectURI)`.
    pub unmanaged_oauth_redirect_uri: String,
    /// Go `WithSessionStore(sm.sessionStore)`.
    pub session_store: Arc<dyn Store>,
    /// Go `WithModelSwitcherConfig`.
    pub model_switcher: Option<ModelSwitcherConfig>,
    /// Go `modelSwitcherCfg.ModelsStore = rc.ModelsDevStore()`; `None` when
    /// the shared store could not be obtained (the runtime uses its own).
    pub models_dev_store: Option<Arc<ruagent_platform::modelsdev::Store>>,
    /// Go `WithBudget(loadResult.Budget)`.
    pub budget: Option<BudgetConfig>,
    /// Go `WithNamedBudgets(loadResult.Budgets, loadResult.AgentBudgets)`.
    pub budgets: BTreeMap<String, BudgetConfig>,
    pub agent_budgets: BTreeMap<String, Vec<String>>,
}

impl RuntimeOptions {
    /// Go `runtime.New(ctx, t, opts...)`'s option application, for a
    /// factory that builds a [`LocalRuntime`](ruagent_runtime::runtime::LocalRuntime).
    pub fn apply(self, team: &Team, builder: LocalRuntimeBuilder) -> LocalRuntimeBuilder {
        let mut builder = builder
            .with_current_agent(self.current_agent)
            .with_managed_oauth(self.managed_oauth)
            .with_unmanaged_oauth_redirect_uri(self.unmanaged_oauth_redirect_uri)
            .with_session_store(self.session_store)
            .with_named_budgets(self.budgets, self.agent_budgets);
        if let Some(cfg) = self.model_switcher {
            builder = builder.with_model_resolver(ModelSwitcher::new(Arc::new(team.clone()), cfg));
        }
        if let Some(store) = self.models_dev_store {
            builder = builder.with_models_dev_store(store);
        }
        if let Some(budget) = self.budget {
            builder = builder.with_budget(budget);
        }
        builder
    }
}

/// Go `SessionManager.newRuntime` (session_manager.go:122): when non-nil it
/// replaces `runtime.New` as the runtime constructor in `runtimeForSession`.
/// Test seam: lets a build fail deterministically after the team has been
/// loaded.
pub trait RuntimeFactory: Send + Sync {
    /// Go: `func(context.Context, *team.Team, ...runtime.Opt)
    /// (runtime.Runtime, error)`, for factories that ignore the options.
    fn new_runtime(&self, ctx: &Context, team: Team) -> Result<Arc<dyn ServerRuntime>>;

    /// Go `newRuntime(ctx, t, opts...)`: `runtimeForSession` calls this one.
    /// The default drops the options, for factories (test fakes) that build
    /// their runtime without them.
    fn new_runtime_with(
        &self,
        ctx: &Context,
        team: Team,
        _opts: RuntimeOptions,
    ) -> Result<Arc<dyn ServerRuntime>> {
        self.new_runtime(ctx, team)
    }
}

/// Default factory: fails closed. Go's nil `newRuntime` falls back to
/// `runtime.New`, whose ruagent equivalent (`LocalRuntime::builder`) needs
/// the teamloader pipeline (qw-a1) and the elicitation/recall wiring
/// (qw-d1); wiring a default here would invent API that does not exist yet.
#[derive(Debug, Default)]
pub struct UnwiredRuntimeFactory;

impl RuntimeFactory for UnwiredRuntimeFactory {
    fn new_runtime(&self, _ctx: &Context, _team: Team) -> Result<Arc<dyn ServerRuntime>> {
        Err(Error::Other(anyhow::anyhow!(
            "runtime factory not wired; awaiting crates/runtime TeamLoader + ServerRuntime support"
        )))
    }
}

// ---------------------------------------------------------------------------
// Stream coalescing (recall pump).
// ---------------------------------------------------------------------------

/// Go `eventmerge.DefaultWindow` (pkg/runtime/eventmerge/coalesce.go:12).
pub const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(50);

/// Go `eventmerge.Coalesce` (package-level function in the recall pump and
/// the RunSession stream path). Not landed in ruagent yet; the seam keeps
/// the call site honest and swappable.
pub trait EventMerger: Send + Sync {
    /// Buffers `events` for at most `window`, merging consecutive deltas
    /// into single events. The merged stream carries the same content in
    /// the same order; only chunk boundaries change.
    fn coalesce(
        &self,
        ctx: Context,
        events: mpsc::UnboundedReceiver<Event>,
        window: Duration,
    ) -> mpsc::UnboundedReceiver<Event>;
}

/// Default merger: identity passthrough (Go with a zero/negative window,
/// `WithStreamCoalesceWindow(0)`, sends one event per delta).
#[derive(Debug, Default)]
pub struct IdentityEventMerger;

impl EventMerger for IdentityEventMerger {
    fn coalesce(
        &self,
        _ctx: Context,
        events: mpsc::UnboundedReceiver<Event>,
        _window: Duration,
    ) -> mpsc::UnboundedReceiver<Event> {
        events
    }
}

// ---------------------------------------------------------------------------
// Automatic titles (slice 2: startAutoTitle / runAutoTitle).
// ---------------------------------------------------------------------------

/// Go `sessiontitle.Prepare` + `Attempt` (pkg/sessiontitle/automatic.go).
/// Not landed in ruagent yet; the seam keeps the eligibility decision point
/// explicit. The default planner reports "no eligible title" exactly like
/// Go's `Prepare` returning nil, so `startAutoTitle` returns false and no
/// job runs.
pub trait TitlePlanner: Send + Sync {
    /// Go `sessiontitle.Prepare(sess, gen)`.
    fn prepare(&self, sess: &SharedSession, title_gen: Option<&Generator>) -> Option<TitleAttempt>;
}

/// Go `*sessiontitle.Attempt`: the start state plus the generate closure.
/// Go's `Attempt.Generate` returns `(claim, title)`; ruagent's claim type
/// IS `TitleState` (`claim_auto_title`/`save_auto_title`), so it rides
/// directly instead of as opaque JSON.
pub type TitleGenerateFn = Arc<
    dyn Fn(
            &Context,
            &SharedSession,
            Arc<dyn Store>,
        ) -> BoxFuture<'static, Result<(TitleState, String)>>
        + Send
        + Sync,
>;

pub struct TitleAttempt {
    /// Go `Attempt.Start`.
    pub start: TitleState,
    /// Go `Attempt.Generate(ctx, sess, store)` → `(claim, title)`.
    pub generate: TitleGenerateFn,
}

/// Default planner: auto-titling disabled (Go `Prepare` → nil).
#[derive(Debug, Default)]
pub struct NoTitlePlanner;

impl TitlePlanner for NoTitlePlanner {
    fn prepare(
        &self,
        _sess: &SharedSession,
        _title_gen: Option<&Generator>,
    ) -> Option<TitleAttempt> {
        None
    }
}

// ---------------------------------------------------------------------------
// Session commands (slice 2: applyAgentSwitchCommands).
// ---------------------------------------------------------------------------

/// Go `runtime.LookupSessionCommand` / `runtime.ResolveSessionCommand`
/// (pkg/runtime/commands.go:216,259). Not landed in ruagent yet.
///
/// Go passes the narrow `commandLookup`/`commandSource` interfaces (which
/// carry `CurrentAgentInfo` and, on LocalRuntime, `SessionAgentCommands`);
/// Rust passes [`ServerRuntime`] — a superset carrying `current_agent_info`.
/// `sess` is `Option` because Go's `LookupCommand` (and the server tests)
/// pass a nil session.
pub trait CommandResolver: Send + Sync {
    /// Go `LookupSessionCommand`: the matched command plus the input after
    /// it. Go's `types.Command` is opaque until commands land, so it rides
    /// as JSON.
    fn lookup_session_command(
        &self,
        ctx: &Context,
        rt: &dyn ServerRuntime,
        sess: Option<&SharedSession>,
        user_input: &str,
    ) -> Option<CommandMatch>;
    /// Go `ResolveSessionCommand`: the text the command resolves to; Go
    /// returns the input unchanged when no command matched.
    fn resolve_session_command(
        &self,
        ctx: &Context,
        rt: &dyn ServerRuntime,
        sess: Option<&SharedSession>,
        user_input: &str,
    ) -> String;
}

/// Go `(cmd types.Command, rest string, ok bool)` from LookupSessionCommand.
pub struct CommandMatch {
    /// Go `types.Command` (opaque until pkg/runtime commands land).
    pub command: serde_json::Value,
    /// Go `rest`: the user input following the command.
    pub rest: String,
}

/// Default resolver: no commands (Go lookup misses; resolve echoes input).
#[derive(Debug, Default)]
pub struct NoCommandResolver;

impl CommandResolver for NoCommandResolver {
    fn lookup_session_command(
        &self,
        _ctx: &Context,
        _rt: &dyn ServerRuntime,
        _sess: Option<&SharedSession>,
        _user_input: &str,
    ) -> Option<CommandMatch> {
        None
    }
    fn resolve_session_command(
        &self,
        _ctx: &Context,
        _rt: &dyn ServerRuntime,
        _sess: Option<&SharedSession>,
        user_input: &str,
    ) -> String {
        user_input.to_string()
    }
}

// ---------------------------------------------------------------------------
// Team disposal (session_release.go).
// ---------------------------------------------------------------------------

/// Go `Team.Dispose` (pkg/team/workspace.go:88): walk the team's agents
/// (plus sub-agents and handoffs, deduplicated by pointer) collecting their
/// disposable toolsets, then `tools.Dispose`.
///
/// Deviation (docs/port/server.md §5): Go also walks `t.linkedAgents`,
/// `a.ForceHandoff()` and `a.ownedToolsets` (via `Agent.DisposableToolSets`,
/// pkg/agent/workspace.go:47); ruagent's `Agent`/`Team` do not expose those
/// yet (qw-d1), so only the available graph is disposed.
pub async fn dispose_team(ctx: &Context, team: &Team) -> Result<()> {
    let mut toolsets: Vec<Arc<dyn ToolSet>> = Vec::new();
    // Go: seen := make(map[*agent.Agent]bool) — pointer identity.
    let mut seen: HashSet<usize> = HashSet::new();
    let mut agents: Vec<Arc<Agent>> = team.agents().to_vec();
    let mut i = 0;
    while i < agents.len() {
        let agent = agents[i].clone();
        i += 1;
        if !seen.insert(Arc::as_ptr(&agent) as *const () as usize) {
            continue;
        }
        toolsets.extend(agent.tool_sets().to_vec());
        agents.extend(agent.sub_agents().to_vec());
        agents.extend(agent.handoffs().to_vec());
    }
    ruagent_tools::disposal::dispose(ctx, &toolsets).await
}
