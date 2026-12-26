//! Seams between the ported `pkg/server` session manager and crates that
//! other teams are still landing (`crates/runtime`, teamloader, eventmerge,
//! sessiontitle). Each seam mirrors a Go type assertion, interface or
//! package-level function that `session_manager.go` depends on; the default
//! implementations reproduce Go behaviour for a runtime/team that lacks the
//! capability, so the manager stays correct until the real implementations
//! land. See docs/port/server.md §5 for the running deviation list.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use ruagent_core::tools::ToolSet;
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{Event, QueuedMessage, Runtime};
use ruagent_runtime::session::store::Store;
use ruagent_runtime::session::{SharedSession, TitleState};
use ruagent_runtime::sessiontitle::Generator;
use ruagent_runtime::team::Team;
use tokio::sync::mpsc;

/// Go `runtime.Runtime` plus the two optional server-side interfaces Go
/// resolves by type assertion in `session_manager.go`:
/// `recallHandlerSetter` (line 475) and `elicitationSinkMirror`
/// (line 452). The defaults reproduce Go's "assertion fails" outcome:
/// no recall handler is installed, and RunStream copies are never skipped.
///
/// Go's `runtime.Runtime` interface itself already carries
/// `OnElicitationRequest`, `OnBackgroundEvent`, `OnToolsChanged`,
/// `AvailableModels`, `SupportsModelSwitching` and `Close`; those are on
/// the frozen [`Runtime`] trait in `crates/runtime` (qw-d1) and are not
/// repeated here.
pub trait ServerRuntime: Runtime {
    /// Go `SetRecallHandler` (`nil` unregisters). Go's
    /// `runtime.RecallHandler` is a synchronous `func(context.Context,
    /// runtime.QueuedMessage) bool`; the Rust seam returns a future because
    /// recall delivery persists through the async session store before the
    /// run starts. Documented deviation (docs/port/server.md §5).
    fn set_recall_handler(&self, _handler: Option<RecallHandler>) {}
    /// Go `elicitationSinkMirror.MirrorsElicitationOnRunStream`: true when
    /// the `OnElicitationRequest` sink is the exactly-once delivery point
    /// and the same event on RunStream is a best-effort mirror (LocalRuntime).
    fn mirrors_elicitation_on_run_stream(&self) -> bool {
        false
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

/// Go `teamloader.LoadResult` (pkg/teamloader/teamloader.go:208), trimmed to
/// what `runtimeForSession` consumes today. The remaining fields (Models,
/// Providers, ProviderRegistry, AgentDefaultModels, Budget/Budgets/
/// AgentBudgets, EncryptedConfig) are added when qw-a1's teamloader lands.
pub struct LoadedTeam {
    pub team: Team,
}

// ---------------------------------------------------------------------------
// Runtime construction (slice 2: runtimeForSession).
// ---------------------------------------------------------------------------

/// Go `SessionManager.newRuntime` (session_manager.go:122): when non-nil it
/// replaces `runtime.New` as the runtime constructor in `runtimeForSession`.
/// Test seam: lets a build fail deterministically after the team has been
/// loaded.
pub trait RuntimeFactory: Send + Sync {
    /// Go: `func(context.Context, *team.Team, ...runtime.Opt)
    /// (runtime.Runtime, error)`. Go's `runtime.Opt`s (e.g. `WithMCPApps`)
    /// have no ruagent counterpart yet, so the seam carries none.
    fn new_runtime(&self, ctx: &Context, team: Team) -> Result<Arc<dyn ServerRuntime>>;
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
    fn prepare(
        &self,
        sess: &SharedSession,
        title_gen: Option<&Generator>,
    ) -> Option<TitleAttempt>;
}

/// Go `*sessiontitle.Attempt`: the start state plus the generate closure.
/// Go's `Attempt.Generate` returns `(claim, title)`; ruagent's claim type
/// IS `TitleState` (`claim_auto_title`/`save_auto_title`), so it rides
/// directly instead of as opaque JSON.
pub type TitleGenerateFn = Arc<
    dyn Fn(&Context, &SharedSession, Arc<dyn Store>)
        -> BoxFuture<'static, Result<(TitleState, String)>>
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
