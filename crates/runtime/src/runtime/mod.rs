//! Port of docker-agent `pkg/runtime`.

pub mod agent_delegation;
pub mod agent_router;
pub mod artifacts;
pub mod attempt_cost;
pub mod budget;
pub mod cache;
pub mod commands;
pub mod compactor;
pub mod context_breakdown;
pub(crate) mod conversation_state;
pub mod cooldown_manager;
pub mod durable;
pub mod elicitation;
pub mod evaluator_usage;
pub mod event;
pub mod eventmerge;
pub mod fallback;
pub mod harness;
pub mod hooks;
pub mod hooks_executor;
pub mod image_generation_intent;
pub mod inspection;
pub mod jscommands;
pub mod lazy_model_store;
pub mod live_session;
pub mod local;
pub mod loop_steps;
pub mod mcp;
pub mod message_queue;
pub mod model_picker;
pub mod model_resolver;
pub mod model_switcher;
pub mod modelcatalog;
pub mod payload;
pub mod persistence;
pub mod pricing;
pub(crate) mod prompt_file_guard;
pub mod resume;
pub(crate) mod routing;
pub mod run_loop;
pub mod session_compaction;
pub mod sessioncontext_handlers;
pub mod side_query;
pub(crate) mod skill_content;
pub(crate) mod skill_fork_entry;
pub(crate) mod skill_runner;
pub mod startup_info;
pub mod streaming;
pub mod structured_output;
pub mod toolexec;
pub mod toolset_events;
pub mod transforms;

#[cfg(test)]
mod compaction_trigger_tests;
#[cfg(test)]
mod contract;
#[cfg(test)]
mod conversation_state_tests;
#[cfg(test)]
mod direct_elicitation_tests;
#[cfg(test)]
mod overflow_compaction_tests;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::types::Commands;
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use ruagent_support::effort::Level;
use ruagent_tools::status::ToolsetStatus;
use tokio::sync::mpsc;

use crate::sessiontitle::Generator;
use mcp::PromptInfo;
use modelcatalog::ModelChoice;

pub use event::{Event, EventSink};
pub use live_session::LiveSession;
pub use local::{LocalRuntime, LocalRuntimeBuilder, ModelDefinition, ModelStore};
pub use message_queue::{InMemoryMessageQueue, MessageQueue, QueueStatus, QueuedMessage};
pub use resume::{ElicitationAction, ResumeRequest, ResumeType};

use crate::session::{self, SharedSession};

/// Go `ErrUnsupported`.
pub const ERR_UNSUPPORTED: &str = "operation not supported by this runtime";
/// Go `ErrSteerQueueFull`.
pub const ERR_STEER_QUEUE_FULL: &str = "steer queue full";
/// Go `ErrFollowUpQueueFull`.
pub const ERR_FOLLOW_UP_QUEUE_FULL: &str = "follow-up queue full";

pub fn unsupported() -> Error {
    Error::Other(anyhow::anyhow!(ERR_UNSUPPORTED))
}

/// Go `runtime.CurrentAgentInfo` (pkg/runtime/runtime.go:231-235).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurrentAgentInfo {
    pub name: String,
    pub description: String,
    /// Go `CurrentAgentInfo.Commands` (`types.Commands`): the current
    /// agent's configured slash commands (ACP `availableCommands`).
    pub commands: Commands,
}

/// Go `runtime.PermissionsInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionsInfo {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

/// Go `func(context.Context, Event)` sink handler, as carried by the
/// `*WithContext` registration methods (OnElicitationRequestWithContext,
/// OnBackgroundEventWithContext).
pub type ContextSinkHandler = Arc<dyn Fn(&Context, Event) + Send + Sync>;

/// Go `runtime.Runtime` (pkg/runtime/runtime.go). Implemented by
/// [`LocalRuntime`] here and by `runtime::remote` later.
///
/// Frozen. Methods whose packages are not ported yet are default methods
/// returning the Go "unsupported"/empty behaviour, so adding them is
/// non-breaking. Landed as defaults: CurrentAgentToolsetStatuses,
/// ReadSkillContent, CurrentMCPPrompts, ExecuteMCPPrompt, TitleGenerator,
/// CycleAgentThinkingLevel, SetAgentThinkingLevel, AvailableModels,
/// OnElicitationRequest, CancelSteer, CancelFollowUp
/// (PendingMessageCanceler), MirrorsElicitationOnRunStream,
/// IsRemoteRuntime, RetireBackgroundEvents, CancelElicitations,
/// OnElicitationRequestWithContext, OnBackgroundEventWithContext,
/// agentThinkingLevelsProvider/Resolver, liveSessionLister,
/// liveSessionCompactor, generatedFileResolver (for app).
/// CurrentAgentSkillsToolset (default None, for app). RunSkillFork runs through the `run_skill` handler (runtime::skill_runner); the types landed as
/// `builtin::skills::{SkillsToolSet, RunSkillArgs, PreparedSkillFork}`;
/// what remains is the Runtime-side fork launch (child-session dispatch).
#[async_trait]
pub trait Runtime: Send + Sync {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo;
    fn current_agent_name(&self, ctx: &Context) -> String;
    fn set_current_agent(&self, ctx: &Context, agent_name: &str) -> Result<()>;
    async fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>>;
    /// Go `sessionCommandTools.SessionAgentTools`: `None` = capability absent.
    async fn session_agent_tools(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
    ) -> Option<Result<Vec<Tool>>> {
        None
    }
    /// Go `CommandEvaluatorFactory()` on a runtime: `None` = use the global
    /// factory; `Some(None)` = expressions explicitly disabled.
    fn command_evaluator_factory(&self) -> Option<Option<commands::CommandEvaluatorFactory>> {
        None
    }

    /// Go `CurrentAgentToolsetStatuses`: lifecycle status for each toolset
    /// of the active agent, in declaration order. Default: empty — the
    /// toolset lifecycle (`ruagent_tools`) is not wired yet.
    fn current_agent_toolset_statuses(&self) -> Vec<ToolsetStatus> {
        Vec::new()
    }

    async fn restart_toolset(&self, ctx: &Context, name: &str) -> Result<()>;

    /// Emits TeamInfo/ToolsetInfo/AgentInfo once per runtime (until reset).
    async fn emit_startup_info(&self, ctx: &Context, sess: &SharedSession, events: &EventSink);
    fn emit_agent_info(&self, ctx: &Context, events: &EventSink);
    fn reset_startup_info(&self);

    /// Starts a run; the receiver closes when the run ends. Consumers must
    /// drain it to closure.
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event>;
    /// Runs to completion and returns the session's messages.
    async fn run(&self, ctx: &Context, sess: SharedSession) -> Result<Vec<session::Message>>;
    /// Answers a pending tool-call confirmation or max-iterations prompt.
    fn resume(&self, ctx: &Context, req: ResumeRequest);
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()>;

    fn session_store(&self) -> Arc<dyn session::store::Store>;
    async fn summarize(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        additional_prompt: &str,
        events: &EventSink,
    );
    async fn update_session_title(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        title: &str,
    ) -> Result<()>;

    /// Go `ReadSkillContent`: loads a skill for `sess` without executing
    /// embedded commands. Default: Go's error for a runtime with no skills
    /// toolset — the skills package is not ported yet.
    fn read_skill_content(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _name: &str,
    ) -> Result<String> {
        Err(Error::Other(anyhow::anyhow!("no skills available")))
    }

    /// Go `CurrentMCPPrompts`: MCP prompts available from the current
    /// agent's toolsets. Default: empty — MCP prompt discovery is not
    /// ported yet.
    fn current_mcp_prompts(&self, _ctx: &Context) -> HashMap<String, PromptInfo> {
        HashMap::new()
    }

    /// Go `ExecuteMCPPrompt`: executes a named MCP prompt. Default: no MCP
    /// toolsets are wired, so the prompt is never found (Go's not-found
    /// error verbatim).
    fn execute_mcp_prompt(
        &self,
        _ctx: &Context,
        prompt_name: &str,
        _arguments: &HashMap<String, String>,
    ) -> Result<String> {
        Err(Error::Other(anyhow::anyhow!(
            "MCP prompt '{prompt_name}' not found in any active toolset"
        )))
    }

    /// Go `TitleGenerator`: nil when no configured model is a usable title
    /// candidate. Default: `None` — local title generation is not wired.
    fn title_generator(&self, _ctx: &Context) -> Option<Generator> {
        None
    }

    /// Team-level permission patterns; `None` when none are configured.
    fn permissions_info(&self) -> Option<PermissionsInfo> {
        None
    }
    /// Enqueues an urgent mid-turn message.
    fn steer(&self, _ctx: &Context, _msg: QueuedMessage) -> Result<()> {
        Err(unsupported())
    }
    /// Enqueues an end-of-turn message (one full turn each).
    fn follow_up(&self, _ctx: &Context, _msg: QueuedMessage) -> Result<()> {
        Err(unsupported())
    }
    /// Go `PendingMessageCanceler.CancelSteer`
    /// (message_queue.go:37): withdraw a queued steer message before the
    /// loop consumes it. Default: false — runtimes without a pending-
    /// message queue (Go callers gate on the interface assertion; the
    /// default keeps that "assertion fails" outcome).
    fn cancel_steer(&self, _id: &str) -> bool {
        false
    }
    /// Go `PendingMessageCanceler.CancelFollowUp`
    /// (message_queue.go:40). Default: false, as above.
    fn cancel_follow_up(&self, _id: &str) -> bool {
        false
    }
    fn queue_status(&self) -> QueueStatus {
        QueueStatus::default()
    }
    /// Toggles pausing at iteration boundaries; returns the new state.
    fn toggle_pause(&self, _ctx: &Context) -> Result<bool> {
        Err(unsupported())
    }
    /// Sets (or clears with "") a model override for `agent_name`.
    fn set_agent_model(&self, _ctx: &Context, _agent_name: &str, _model_ref: &str) -> Result<()> {
        Err(unsupported())
    }

    /// Go `CycleAgentThinkingLevel`: advances the agent's thinking-effort
    /// level and applies it as a model override. Default: `ErrUnsupported`
    /// — model switching is not wired (see `supports_model_switching`).
    fn cycle_agent_thinking_level(&self, _ctx: &Context, _agent_name: &str) -> Result<Level> {
        Err(unsupported())
    }

    /// Go `SetAgentThinkingLevel`. Default: `ErrUnsupported` (as above).
    fn set_agent_thinking_level(
        &self,
        _ctx: &Context,
        _agent_name: &str,
        _level: Level,
    ) -> Result<Level> {
        Err(unsupported())
    }

    /// Go `AvailableModels`: the models the user can pick from. Default:
    /// empty for runtimes that don't expose model switching (Go returns
    /// nil; the port uses an empty vec, like `SessionModelsResponse`).
    fn available_models(&self, _ctx: &Context) -> Vec<ModelChoice> {
        Vec::new()
    }

    fn supports_model_switching(&self) -> bool {
        false
    }
    /// Go `MirrorsElicitationOnRunStream` (elicitation.go:387): true when
    /// the `OnElicitationRequest` sink is the exactly-once delivery point
    /// and the RunStream copy is a best-effort mirror (LocalRuntime).
    /// Default: false — embedders must forward RunStream elicitation
    /// events (Go's remote.Runtime deliberately lacks the marker).
    fn mirrors_elicitation_on_run_stream(&self) -> bool {
        false
    }
    /// Go `IsRemoteRuntime` (remote/remote_runtime.go:935): true when the
    /// runtime executes on a remote server. Default: false — LocalRuntime
    /// reads local host credentials; the remote runtime is not ported.
    fn is_remote_runtime(&self) -> bool {
        false
    }
    /// Go `RetireBackgroundEvents` (remote/remote_runtime.go:1336): stops
    /// deliveries for a replaced conversation. Default: no-op — there is
    /// no background subscription to retire yet.
    fn retire_background_events(&self) {}
    /// Go `CancelElicitations` (elicitation.go:355): cancels every
    /// outstanding elicitation request. Default: no-op — Rust has no
    /// elicitation waiter registry yet (docs/port/runtime.md).
    fn cancel_elicitations(&self) {}
    /// Handler for tool-list changes outside a run; `None` unregisters.
    fn on_tools_changed(&self, _handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {}
    /// Handler for events from detached background work.
    fn on_background_event(&self, _handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {}
    /// Go `OnBackgroundEventWithContext` (runtime.go:1464): handler
    /// preserving the originating run's context. Default: no-op,
    /// consistent with [`Runtime::on_background_event`] — emitters are
    /// not ported yet.
    fn on_background_event_with_context(&self, _handler: Option<ContextSinkHandler>) {}
    /// Handler for MCP elicitation requests raised outside a run stream
    /// (Go `OnElicitationRequest`, the reliable delivery route for
    /// background-job elicitations). Default: no-op — runtimes that don't
    /// run local background work.
    fn on_elicitation_request(&self, _handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {}
    /// Go `OnElicitationRequestWithContext` (elicitation.go:379): handler
    /// preserving the originating run's context. Default: no-op,
    /// consistent with [`Runtime::on_elicitation_request`].
    fn on_elicitation_request_with_context(&self, _handler: Option<ContextSinkHandler>) {}
    /// Go `agentConfigProvider.AgentConfigInfo` (pkg/app/app.go): the
    /// static + live inspector view of one agent; `None` = capability absent.
    async fn agent_config_info(
        &self,
        _ctx: &Context,
        _agent_name: &str,
    ) -> Option<inspection::AgentConfigInfo> {
        None
    }
    /// Go's `interface{ CurrentAgent() *agent.Agent }` probe (pkg/app
    /// `CurrentModelConfigs`): the current agent, for runtimes that hold
    /// one locally. Default: `None` (remote runtimes).
    fn current_agent_handle(&self) -> Option<Arc<crate::agent::Agent>> {
        None
    }
    /// Go `RefreshModelsCatalog` (optional, LocalRuntime only): forces a
    /// models.dev catalog refetch. Default: unsupported (remote runtimes).
    async fn refresh_models_catalog(&self, _ctx: &Context) -> Result<()> {
        Err(unsupported())
    }
    /// Go `sessionCommandLookup.SessionAgentCommands` (commands.go:216):
    /// the commands of the agent `sess`'s next request starts on. Default
    /// (Go's probe miss, e.g. the remote runtime): the current agent's.
    fn session_agent_commands(&self, ctx: &Context, _sess: Option<&SharedSession>) -> Commands {
        self.current_agent_info(ctx).commands
    }
    /// Go `contextBreakdownProvider.ContextBreakdown`: the estimated
    /// context-window composition for `sess`. Default: unsupported.
    async fn context_breakdown(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
    ) -> Result<context_breakdown::ContextBreakdown> {
        Err(unsupported())
    }
    /// Go `sideQueryPreparer.PrepareSideQuery`: a `/btw` snapshot of `sess`.
    /// Default: unsupported (remote runtimes, external harnesses).
    async fn prepare_side_query(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
    ) -> Result<side_query::SideQuery> {
        Err(unsupported())
    }
    /// Go `RunSkillFork`: runs a `context: fork` skill as an isolated
    /// sub-session (slash-command entry, no tool call). Named differently
    /// from `LocalRuntime`'s internal `run_skill_fork` (the tool-call path).
    /// Default: unsupported (remote runtimes).
    async fn run_skill_fork_for_session(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _args: ruagent_tools::builtin::skills::RunSkillArgs,
        _events: &EventSink,
    ) -> Result<ruagent_core::tools::ToolCallResult> {
        Err(unsupported())
    }
    /// Go `CurrentAgentSkillsToolset`: the active agent's skills toolset,
    /// `None` when skills are disabled or the runtime has none (remote).
    fn current_agent_skills_toolset(
        &self,
    ) -> Option<Arc<ruagent_tools::builtin::skills::SkillsToolSet>> {
        None
    }
    /// Go `agentThinkingLevelsProvider.CurrentAgentThinkingLevels`
    /// (pkg/app/app.go:338): `None` = the runtime lacks the capability
    /// (Go's type-assertion miss); `Some(vec![])` = capable but no levels.
    fn current_agent_thinking_levels(&self, _ctx: &Context) -> Option<Vec<Level>> {
        None
    }
    /// Go `agentThinkingLevelsResolver.ResolveCurrentAgentThinkingLevels`
    /// (pkg/app/app.go:342): `None` = capability absent.
    fn resolve_current_agent_thinking_levels(&self, _ctx: &Context) -> Option<Result<Vec<Level>>> {
        None
    }
    /// Go `liveSessionLister.LiveSessions` (pkg/app/app.go:1552): `None` =
    /// no live-session tracking (remote runtimes).
    fn live_sessions(&self, _ctx: &Context, _current: &SharedSession) -> Option<Vec<LiveSession>> {
        None
    }
    /// Go `liveSessionCompactor.CompactLiveSession` (pkg/app/app.go:1569):
    /// `None` = capability absent; otherwise the runtime's verdict.
    fn compact_live_session(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _additional_prompt: &str,
        _events: EventSink,
    ) -> Option<Result<()>> {
        None
    }
    /// Go `generatedFileResolver` probe (pkg/app/app.go:1512).
    fn can_resolve_generated_files(&self) -> bool {
        false
    }
    /// Go `generatedFileResolver.ResolveGeneratedFile`. Default: unsupported.
    async fn resolve_generated_file(
        &self,
        _ctx: &Context,
        _file_ref: &artifacts::GeneratedFileRef,
    ) -> Result<artifacts::ResolvedGeneratedFile> {
        Err(unsupported())
    }
    /// Releases runtime resources (not the session store).
    fn close(&self) -> Result<()> {
        Ok(())
    }
}
