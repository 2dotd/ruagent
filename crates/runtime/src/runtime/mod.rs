//! Port of docker-agent `pkg/runtime`.

pub mod event;
pub mod resume;
pub mod streaming;

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Result};
use tokio::sync::mpsc;

pub use event::{Event, EventSink};
pub use resume::{ElicitationAction, ResumeRequest, ResumeType};

use crate::session::{self, SharedSession};

/// Go `runtime.CurrentAgentInfo` (`Commands` deferred until config types land).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurrentAgentInfo {
    pub name: String,
    pub description: String,
}

/// Go `runtime.Runtime` (pkg/runtime/runtime.go). Implemented by the local
/// runtime here and by `runtime::remote` later.
///
/// Deferred methods (need packages not yet ported): CurrentAgentToolsetStatuses
/// (→ `ruagent_tools::lifecycle`), PermissionsInfo, ReadSkillContent,
/// CurrentAgentSkillsToolset, RunSkillFork, CurrentMCPPrompts, ExecuteMCPPrompt.
/// They will be added as default methods so implementors don't break.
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

    /// Starts a run; the receiver closes when the run ends.
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event>;
    /// Runs to completion and returns the session's messages.
    async fn run(&self, ctx: &Context, sess: SharedSession) -> Result<Vec<session::Message>>;
    /// Answers a pending tool-call confirmation.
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
}
