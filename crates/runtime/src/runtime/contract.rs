//! Port of docker-agent `pkg/runtime/contract_test.go`: the shared
//! non-streaming [`Runtime`] contract (`runRuntimeContract`), exercised
//! against [`LocalRuntime`].
//!
//! Go mirrors the helper in `pkg/runtime/remote` for its Runtime; the Rust
//! remote runtime is not ported yet, so only the LocalRuntime side lands
//! here. Streaming methods (RunStream, Run, Summarize) stay in the
//! type-specific test files because they need real models or providers
//! (Go comment, verbatim).
//!
//! Deviation: Go's per-subtest `t.Cleanup(Close)` is omitted — Rust's
//! LocalRuntime holds no OS resources and Drop reclaims everything (the
//! Close semantics themselves are pinned by
//! `contract_close_is_idempotent`).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::provider::ModelId;
use ruagent_core::{Context, Result};
use ruagent_support::effort::Level;

use super::{
    ContextSinkHandler, CurrentAgentInfo, ERR_UNSUPPORTED, ElicitationAction, Event, EventSink,
    LocalRuntime, ModelDefinition, ModelStore, QueuedMessage, ResumeRequest, Runtime,
};
use crate::agent::Agent;
use crate::runtime::mcp::PromptInfo;
use crate::session::store::InMemorySessionStore;
use crate::session::{Message, Session, SharedSession};
use crate::team::Team;
use crate::testutil::FakeProvider;
use ruagent_core::tools::Tool;
use tokio::sync::mpsc;

/// Go `mockModelStore{}`: minimal ModelStore for contract tests.
struct MockModelStore;

#[async_trait]
impl ModelStore for MockModelStore {
    async fn get_model(&self, _: &Context, id: &ModelId) -> Result<ModelDefinition> {
        Ok(ModelDefinition {
            name: id.model.clone(),
            context_limit: 100_000,
            cost: None,
        })
    }
}

/// Go `TestLocalRuntime_Contract`'s factory: a `root` agent with a mock
/// provider (`agent.New("root", ..., agent.WithModel(prov))`).
fn contract_runtime() -> LocalRuntime {
    let prov = FakeProvider::new("test/mock-model");
    let root = Agent::builder("root", "You are a test agent")
        .with_model(prov)
        .build();
    let tm = Team::new(vec![root]);
    LocalRuntime::builder(tm)
        .with_session_compaction(false)
        .with_model_store(Arc::new(MockModelStore))
        .build()
        .unwrap()
}

fn hello() -> QueuedMessage {
    QueuedMessage {
        id: String::new(),
        content: "hello".to_string(),
        multi_content: Vec::new(),
        recall: false,
    }
}

// Go subtest "CurrentAgentName not empty".
#[test]
fn contract_current_agent_name_not_empty() {
    let rt = contract_runtime();
    assert!(!rt.current_agent_name(&Context::background()).is_empty());
}

// Go subtest "CurrentAgentInfo carries the current name".
#[test]
fn contract_current_agent_info_carries_the_current_name() {
    let rt = contract_runtime();
    let ctx = Context::background();
    assert_eq!(
        rt.current_agent_info(&ctx).name,
        rt.current_agent_name(&ctx)
    );
}

// Go subtest "SetCurrentAgent rejects unknown agents".
#[test]
fn contract_set_current_agent_rejects_unknown_agents() {
    let rt = contract_runtime();
    assert!(
        rt.set_current_agent(&Context::background(), "nonexistent-agent")
            .is_err()
    );
}

// Go subtest "CurrentAgentTools returns slice or ErrUnsupported". Go uses
// errors.Is against the sentinel; the Rust Error is an opaque anyhow, so
// the practical counterpart is the ERR_UNSUPPORTED message.
#[tokio::test]
async fn contract_current_agent_tools_returns_slice_or_err_unsupported() {
    let rt = contract_runtime();
    if let Err(e) = rt.current_agent_tools(&Context::background()).await {
        assert!(
            e.to_string().contains(ERR_UNSUPPORTED),
            "unexpected error type: {e}"
        );
    }
}

// Go subtest "CurrentAgentToolsetStatuses does not panic". The default
// implementation returns an empty vec; a fresh runtime has no toolsets, so
// empty is also what the Go LocalRuntime yields for this factory.
#[test]
fn contract_current_agent_toolset_statuses_does_not_panic() {
    let rt = contract_runtime();
    assert!(rt.current_agent_toolset_statuses().is_empty());
}

// Go subtest "RestartToolset on unknown name returns error".
#[tokio::test]
async fn contract_restart_toolset_on_unknown_name_returns_error() {
    let rt = contract_runtime();
    assert!(
        rt.restart_toolset(&Context::background(), "nonexistent-toolset")
            .await
            .is_err()
    );
}

// Go subtest "CurrentMCPPrompts returns a non-nil map". Rust maps are
// never nil; the empty map is what Go's NotNil stands for on a runtime
// with no MCP toolsets.
#[test]
fn contract_current_mcp_prompts_returns_non_nil_map() {
    let rt = contract_runtime();
    let prompts: HashMap<String, PromptInfo> = rt.current_mcp_prompts(&Context::background());
    assert!(prompts.is_empty());
}

// Go subtest "ExecuteMCPPrompt for unknown prompt returns error".
#[test]
fn contract_execute_mcp_prompt_for_unknown_prompt_returns_error() {
    let rt = contract_runtime();
    let e = rt
        .execute_mcp_prompt(
            &Context::background(),
            "nonexistent-prompt",
            &HashMap::new(),
        )
        .unwrap_err();
    assert!(e.to_string().contains("not found"), "{e}");
}

// Go subtest "Steer accepts a message": either success or ErrUnsupported.
// LocalRuntime has a real queue, so it succeeds; the tolerant shape keeps
// the contract valid for runtimes without one.
#[test]
fn contract_steer_accepts_a_message() {
    let rt = contract_runtime();
    if let Err(e) = rt.steer(&Context::background(), hello()) {
        assert!(
            e.to_string().contains(ERR_UNSUPPORTED),
            "unexpected error type: {e}"
        );
    }
}

// Go subtest "FollowUp accepts a message" (tolerant shape, as above).
#[test]
fn contract_follow_up_accepts_a_message() {
    let rt = contract_runtime();
    if let Err(e) = rt.follow_up(&Context::background(), hello()) {
        assert!(
            e.to_string().contains(ERR_UNSUPPORTED),
            "unexpected error type: {e}"
        );
    }
}

// Go subtest "ResetStartupInfo is idempotent": calling it twice must not
// panic (nothing else to assert).
#[test]
fn contract_reset_startup_info_is_idempotent() {
    let rt = contract_runtime();
    rt.reset_startup_info();
    rt.reset_startup_info();
}

// Go subtest "Close is idempotent".
#[test]
fn contract_close_is_idempotent() {
    let rt = contract_runtime();
    rt.close().unwrap();
    // A second Close may error or not; both are acceptable as long as it
    // doesn't panic. (Go comment, verbatim.)
    let _ = rt.close();
}

// Go subtest "Resume on a fresh runtime is non-blocking": no tool call is
// in flight; Resume must not deadlock. (A hang fails the test timeout.)
#[test]
fn contract_resume_on_a_fresh_runtime_is_non_blocking() {
    let rt = contract_runtime();
    rt.resume(&Context::background(), super::ResumeRequest::approve());
}

// Go subtest "ResumeElicitation outside an elicitation does not panic".
// LocalRuntime errors ("no elicitation request in progress"); the result
// is ignored exactly as Go ignores it.
#[test]
fn contract_resume_elicitation_outside_elicitation_does_not_panic() {
    let rt = contract_runtime();
    let _ = rt.resume_elicitation(
        &Context::background(),
        super::ElicitationAction::Decline,
        serde_json::Map::new(),
        None,
    );
}

// Extras pinning the trait defaults that Go tests only through the
// fully-implemented LocalRuntime (model_switcher_test.go,
// title_generator_test.go, skill_content_test.go — those implementations
// are deferred with their packages; see docs/port/runtime.md).

// Default TitleGenerator: None (Go returns nil when no model is a usable
// title candidate).
#[test]
fn default_title_generator_is_none() {
    let rt = contract_runtime();
    assert!(rt.title_generator(&Context::background()).is_none());
}

// Default CycleAgentThinkingLevel: ErrUnsupported (Go: ErrUnsupported for
// runtimes that can't switch models).
#[test]
fn default_cycle_agent_thinking_level_is_unsupported() {
    let rt = contract_runtime();
    let e = rt
        .cycle_agent_thinking_level(&Context::background(), "root")
        .unwrap_err();
    assert!(e.to_string().contains(ERR_UNSUPPORTED), "{e}");
}

// Default SetAgentThinkingLevel: ErrUnsupported.
#[test]
fn default_set_agent_thinking_level_is_unsupported() {
    let rt = contract_runtime();
    let e = rt
        .set_agent_thinking_level(&Context::background(), "root", Level::High)
        .unwrap_err();
    assert!(e.to_string().contains(ERR_UNSUPPORTED), "{e}");
}

// Default AvailableModels: empty (Go returns nil when model switching is
// not wired; the port uses an empty vec).
#[test]
fn default_available_models_is_empty() {
    let rt = contract_runtime();
    assert!(rt.available_models(&Context::background()).is_empty());
}

// Default ReadSkillContent: Go's "no skills available" error (the skills
// package is not ported yet).
#[test]
fn default_read_skill_content_reports_no_skills() {
    let rt = contract_runtime();
    let sess = Session::new().shared();
    let e = rt
        .read_skill_content(&Context::background(), &sess, "any-skill")
        .unwrap_err();
    assert!(e.to_string().contains("no skills available"), "{e}");
}

// Default OnElicitationRequest: no-op, `None` unregisters (Go: runtimes
// that don't run local background work implement it as a no-op).
#[test]
fn default_on_elicitation_request_is_noop() {
    let rt = contract_runtime();
    rt.on_elicitation_request(None);
    let handler: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(|_| {});
    rt.on_elicitation_request(Some(handler));
}

// ---------------------------------------------------------------------------
// Runtime trait gap slice: PendingMessageCanceler, the elicitation/remote
// markers and the *WithContext sinks. Go reaches these through optional
// interface assertions on the runtime value; the Rust defaults reproduce
// the "assertion fails" outcome so embedders stay correct until a real
// implementation lands.

/// Minimal [`Runtime`]: only the required methods, trivial bodies, so the
/// trait defaults are exercised without a real runtime (Go: a bare runtime
/// simply fails the capability assertions).
struct DefaultsRuntime;

#[async_trait]
impl Runtime for DefaultsRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo {
            name: String::new(),
            description: String::new(),
            commands: Default::default(),
        }
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        String::new()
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
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {}
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, _ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let (_tx, rx) = mpsc::unbounded_channel();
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
    fn session_store(&self) -> Arc<dyn crate::session::store::Store> {
        Arc::new(InMemorySessionStore::new())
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
        Ok(())
    }
}

// Default CancelSteer/CancelFollowUp: false (Go: runtimes without
// PendingMessageCanceler fail the assertion; callers treat that as
// "nothing to withdraw").
#[test]
fn default_cancel_pending_messages_is_false() {
    let rt = DefaultsRuntime;
    assert!(!rt.cancel_steer("nope"));
    assert!(!rt.cancel_follow_up("nope"));
}

// Default MirrorsElicitationOnRunStream / IsRemoteRuntime: false. Go's
// remote.Runtime inverts only IsRemoteRuntime (remote_runtime.go:935);
// MirrorsElicitationOnRunStream is LocalRuntime-only (elicitation.go:387).
#[test]
fn default_mirrors_and_remote_markers_are_false() {
    let rt = DefaultsRuntime;
    assert!(!rt.mirrors_elicitation_on_run_stream());
    assert!(!rt.is_remote_runtime());
}

// Default RetireBackgroundEvents / CancelElicitations: no-ops (Go:
// remote_runtime.go:1336 cancels a background subscription; elicitation.go
// :355 resolves all waiters — Rust has neither registry yet).
#[test]
fn default_retire_and_cancel_elicitations_are_noop() {
    let rt = DefaultsRuntime;
    rt.retire_background_events();
    rt.cancel_elicitations();
}

// Default *WithContext sinks: no-ops, `None` unregisters (Go:
// OnElicitationRequestWithContext elicitation.go:379,
// OnBackgroundEventWithContext runtime.go:1464 — emitters not ported).
#[test]
fn default_context_sink_handlers_are_noop() {
    let rt = DefaultsRuntime;
    rt.on_elicitation_request_with_context(None);
    rt.on_background_event_with_context(None);
    let handler: ContextSinkHandler = Arc::new(|_, _| {});
    rt.on_elicitation_request_with_context(Some(handler.clone()));
    rt.on_background_event_with_context(Some(handler));
    rt.on_elicitation_request_with_context(None);
    rt.on_background_event_with_context(None);
}

// LocalRuntime marker: MirrorsElicitationOnRunStream is true — its sink is
// the exactly-once delivery point and the RunStream copy is a mirror.
#[test]
fn localruntime_mirrors_elicitation_on_run_stream() {
    assert!(contract_runtime().mirrors_elicitation_on_run_stream());
}

// LocalRuntime marker: not a remote runtime (reads local host credentials).
#[test]
fn localruntime_is_not_remote_runtime() {
    assert!(!contract_runtime().is_remote_runtime());
}

// LocalRuntime PendingMessageCanceler: a queued message is withdrawable
// exactly once (Go CancelSteer/CancelFollowUp report false once it is
// gone); the queue depth follows the withdrawals.
#[test]
fn localruntime_cancel_pending_messages_withdraw_queued() {
    let rt = contract_runtime();
    let ctx = Context::background();
    let mut steer = hello();
    steer.id = "steer-1".to_string();
    let mut follow = hello();
    follow.id = "follow-1".to_string();
    rt.steer(&ctx, steer).unwrap();
    rt.follow_up(&ctx, follow).unwrap();
    assert_eq!(rt.queue_status().steer_depth, 1);
    assert_eq!(rt.queue_status().followup_depth, 1);
    assert!(rt.cancel_steer("steer-1"));
    assert!(!rt.cancel_steer("steer-1"));
    assert!(rt.cancel_follow_up("follow-1"));
    assert!(!rt.cancel_follow_up("follow-1"));
    let status = rt.queue_status();
    assert_eq!(status.steer_depth, 0);
    assert_eq!(status.followup_depth, 0);
}
