//! Port of docker-agent `pkg/runtime`.

pub mod agent_delegation;
pub mod cooldown_manager;
pub mod event;
pub mod fallback;
pub mod hooks;
pub mod hooks_executor;
pub mod local;
pub mod loop_steps;
pub mod message_queue;
pub mod modelcatalog;
pub mod resume;
pub mod run_loop;
pub mod session_compaction;
pub mod streaming;
pub mod toolexec;

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use tokio::sync::mpsc;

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
/// returning the Go "unsupported" behaviour, so adding them is
/// non-breaking: CurrentAgentToolsetStatuses, ReadSkillContent,
/// CurrentAgentSkillsToolset, RunSkillFork, CurrentMCPPrompts,
/// ExecuteMCPPrompt, TitleGenerator, CycleAgentThinkingLevel,
/// SetAgentThinkingLevel, AvailableModels, OnElicitationRequest.
#[async_trait]
pub trait Runtime: Send + Sync {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo;
    fn current_agent_name(&self, ctx: &Context) -> String;
    fn set_current_agent(&self, ctx: &Context, agent_name: &str) -> Result<()>;
    async fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>>;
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
    fn supports_model_switching(&self) -> bool {
        false
    }
    /// Handler for tool-list changes outside a run; `None` unregisters.
    fn on_tools_changed(&self, _handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {}
    /// Handler for events from detached background work.
    fn on_background_event(&self, _handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {}
    /// Releases runtime resources (not the session store).
    fn close(&self) -> Result<()> {
        Ok(())
    }
}
