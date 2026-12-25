//! Port of docker-agent `pkg/runtime`.

pub mod agent_delegation;
pub mod cooldown_manager;
pub mod event;
pub mod eventmerge;
pub mod fallback;
pub mod hooks;
pub mod hooks_executor;
pub mod local;
pub mod loop_steps;
pub mod mcp;
pub mod message_queue;
pub mod modelcatalog;
pub mod payload;
pub mod resume;
pub mod run_loop;
pub mod session_compaction;
pub mod streaming;
pub mod toolexec;

#[cfg(test)]
mod contract;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use ruagent_support::effort::Level;
use ruagent_tools::status::ToolsetStatus;
use tokio::sync::mpsc;

use crate::sessiontitle::Generator;
use mcp::PromptInfo;
use modelcatalog::ModelChoice;

pub use event::{Event, EventSink};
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

/// Go `runtime.CurrentAgentInfo` (`Commands` deferred until config types land).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurrentAgentInfo {
    pub name: String,
    pub description: String,
}

/// Go `runtime.PermissionsInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionsInfo {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

/// Go `runtime.Runtime` (pkg/runtime/runtime.go). Implemented by
/// [`LocalRuntime`] here and by `runtime::remote` later.
///
/// Frozen. Methods whose packages are not ported yet are default methods
/// returning the Go "unsupported"/empty behaviour, so adding them is
/// non-breaking. Landed as defaults: CurrentAgentToolsetStatuses,
/// ReadSkillContent, CurrentMCPPrompts, ExecuteMCPPrompt, TitleGenerator,
/// CycleAgentThinkingLevel, SetAgentThinkingLevel, AvailableModels,
/// OnElicitationRequest. Deferred until the skills package is ported:
/// CurrentAgentSkillsToolset, RunSkillFork (their signatures need
/// skills.ToolSet / skills.RunSkillArgs, which do not exist in Rust yet).
#[async_trait]
pub trait Runtime: Send + Sync {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo;
    fn current_agent_name(&self, ctx: &Context) -> String;
    fn set_current_agent(&self, ctx: &Context, agent_name: &str) -> Result<()>;
    async fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>>;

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
    /// Handler for tool-list changes outside a run; `None` unregisters.
    fn on_tools_changed(&self, _handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {}
    /// Handler for events from detached background work.
    fn on_background_event(&self, _handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {}
    /// Handler for MCP elicitation requests raised outside a run stream
    /// (Go `OnElicitationRequest`, the reliable delivery route for
    /// background-job elicitations). Default: no-op — runtimes that don't
    /// run local background work.
    fn on_elicitation_request(&self, _handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {}
    /// Releases runtime resources (not the session store).
    fn close(&self) -> Result<()> {
        Ok(())
    }
}
