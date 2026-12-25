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
    Event, LocalRuntime, ModelDefinition, ModelStore, QueuedMessage, Runtime, ERR_UNSUPPORTED,
};
use crate::agent::Agent;
use crate::runtime::mcp::PromptInfo;
use crate::session::Session;
use crate::team::Team;
use crate::testutil::FakeProvider;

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
    assert!(rt
        .set_current_agent(&Context::background(), "nonexistent-agent")
        .is_err());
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
    assert!(rt
        .restart_toolset(&Context::background(), "nonexistent-toolset")
        .await
        .is_err());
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
