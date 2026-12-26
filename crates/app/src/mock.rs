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

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::Tool;
use ruagent_core::Result;
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, ResumeRequest, Runtime,
};
use ruagent_runtime::session::{store::InMemorySessionStore, store::Store, Message, SharedSession};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Go splits the mocks' RunStream behaviour across separate types
/// (`mockRuntime`, `scriptedStreamMockRuntime`, `blockingRunStreamRuntime`);
/// the Rust port collapses them into one configurable mock (ledger
/// DEVIATIONS). `retryMockRuntime`'s script is ordinary `Scripted` data.
#[derive(Clone)]
enum RunStreamBehavior {
    /// Go `mockRuntime`: an already-closed channel.
    Closed,
    /// Go `scriptedStreamMockRuntime`: replays a fixed sequence of events
    /// and then closes, without appending a StreamStopped unless the script
    /// itself contains one. `cancel_after_script` fires between the last
    /// event and the close, simulating ctx being cancelled mid-stream (e.g.
    /// Esc) with the channel closing right after.
    Scripted {
        events: Vec<Event>,
        cancel_after_script: Option<CancellationToken>,
    },
    /// Go `blockingRunStreamRuntime`: blocks until `release` fires (or ctx
    /// is cancelled), letting tests observe a streamGuard held for the
    /// stream's actual duration instead of racing a fake runtime that
    /// returns immediately.
    Blocking { release: CancellationToken },
}

pub(crate) struct MockRuntime {
    store: Arc<dyn Store>,
    /// Go `elicitationRequestMockRuntime`'s `resumedIDs`/`resumedActions`:
    /// records every `ResumeElicitation` call so tests can assert what App
    /// forwards back to the runtime.
    resumed: Mutex<Vec<(ElicitationAction, String)>>,
    behavior: Mutex<RunStreamBehavior>,
}

impl MockRuntime {
    pub fn new() -> Self {
        Self {
            store: Arc::new(InMemorySessionStore::new()),
            resumed: Mutex::new(Vec::new()),
            behavior: Mutex::new(RunStreamBehavior::Closed),
        }
    }

    /// Go `scriptedStreamMockRuntime`: replays `events` on RunStream then
    /// closes; `cancel_after_script` (Go's mid-stream cancellation field)
    /// fires after the last event and before the close.
    pub fn scripted(events: Vec<Event>, cancel_after_script: Option<CancellationToken>) -> Self {
        Self {
            behavior: Mutex::new(RunStreamBehavior::Scripted {
                events,
                cancel_after_script,
            }),
            ..Self::new()
        }
    }

    /// Go `blockingRunStreamRuntime`: RunStream blocks until `release` is
    /// cancelled (or the run ctx is cancelled), then closes.
    pub fn blocking(release: CancellationToken) -> Self {
        Self {
            behavior: Mutex::new(RunStreamBehavior::Blocking { release }),
            ..Self::new()
        }
    }

    /// Go `elicitationRequestMockRuntime`'s recorded resumes.
    pub(crate) fn resumed_calls(&self) -> Vec<(ElicitationAction, String)> {
        self.resumed.lock().expect("resumed lock poisoned").clone()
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
    fn run_stream(&self, ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        let behavior = self
            .behavior
            .lock()
            .expect("behavior lock poisoned")
            .clone();
        match behavior {
            // Go `mockRuntime`: `ch := make(chan runtime.Event); close(ch)`
            // — drop the sender immediately.
            RunStreamBehavior::Closed => drop(tx),
            RunStreamBehavior::Scripted {
                events,
                cancel_after_script,
            } => {
                std::thread::Builder::new()
                    .name("mock-run-stream".into())
                    .spawn(move || {
                        for event in events {
                            if tx.send(event).is_err() {
                                return;
                            }
                        }
                        if let Some(cancel) = cancel_after_script {
                            cancel.cancel();
                        }
                        // Go's `defer close(ch)`: the sender drops here.
                    })
                    .expect("spawn mock run-stream thread");
            }
            RunStreamBehavior::Blocking { release } => {
                let run_cancel = ctx.cancel.clone();
                std::thread::Builder::new()
                    .name("mock-blocking-stream".into())
                    .spawn(move || {
                        // Go: select { case <-r.release: case <-ctx.Done(): }
                        // then `defer close(ch)` — the sender drops on exit.
                        let _tx = tx;
                        while !release.is_cancelled() && !run_cancel.is_cancelled() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    })
                    .expect("spawn mock blocking-stream thread");
            }
        }
        rx
    }
    async fn run(&self, _ctx: &Context, _sess: SharedSession) -> Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        // Go `firstOrEmpty`: the variadic id collapses to "" when absent.
        self.resumed
            .lock()
            .expect("resumed lock poisoned")
            .push((action, elicitation_id.unwrap_or_default().to_string()));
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