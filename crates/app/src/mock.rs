//! Port of docker-agent `pkg/app/app_test.go`'s `mockRuntime`: a minimal
//! [`Runtime`] for testing App without a real runtime. Ledger:
//! `docs/port/app.md`.
//!
//! Snapshot operations are not modeled here (Go drives them through a
//! `builtins.SnapshotController` passed via `WithSnapshotController`), so the
//! mock stays small and focused on the `runtime.Runtime` surface. Methods the
//! frozen Rust trait does not have yet (skills toolset, MCP prompts,
//! thinking levels, model catalog, `OnElicitationRequest`, …) are ledger
//! PENDING #2 and absent here.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::Tool;
use ruagent_core::Result;
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, ResumeRequest, Runtime,
};
use ruagent_runtime::session::{store::InMemorySessionStore, store::Store, Message, SharedSession};
use tokio::sync::mpsc;

pub(crate) struct MockRuntime {
    store: Arc<dyn Store>,
}

impl MockRuntime {
    pub fn new() -> Self {
        Self {
            store: Arc::new(InMemorySessionStore::new()),
        }
    }
}

impl Default for MockRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runtime for MockRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo::default()
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        "mock".to_string()
    }
    fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {
    }
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, _ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        // Go returns an already-closed channel: drop the sender immediately.
        let (tx, rx) = mpsc::unbounded_channel();
        drop(tx);
        rx
    }
    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::clone(&self.store)
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> Result<()> {
        // Go's mock applies `sess.SetTitle(title)`; the title-flow slice
        // will assert through the session, so keep the mock inert.
        Ok(())
    }
}

// Go: `var _ runtime.Runtime = (*mockRuntime)(nil)`.
#[allow(dead_code)]
fn _assert_runtime() -> Arc<dyn Runtime> {
    Arc::new(MockRuntime::new())
}