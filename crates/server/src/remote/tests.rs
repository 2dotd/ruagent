//! Port of docker-agent `pkg/runtime/remote/remote_contract_test.go`
//! (`stubBackend` + the two Runtime contract tests) + the
//! `pkg/runtime/remote/contract_test.go` subtests + an additive pin for
//! `first_elicitation_id`.
//!
//! Both Go contract tests drive `NewRuntime(stubBackend)` and are ported
//! 1:1; `runRuntimeContract`'s 14 subtests follow the naming precedent of
//! `crates/runtime/src/runtime/contract.rs`. Every subtest's runtime is
//! seeded with `session_id = "test-session"` (Go seeds the unexported
//! field; see `RemoteRuntime::seed_session_id`).
//!
//! The sync bridged methods run backend futures through
//! `tokio::task::block_in_place`, which requires a multi-thread runtime —
//! hence `#[tokio::test(flavor = "multi_thread")]` on every test that
//! touches them. Go has no HTTP-level test in this file (the stub never
//! touches the network), so no wiremock is needed for this slice.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use ruagent_config::latest::{AgentConfig, Agents, Config};
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_runtime::runtime::{
    ElicitationAction, Event, QueuedMessage, ResumeRequest, Runtime as _, ERR_UNSUPPORTED,
};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use super::*;
use crate::api::{Message, SessionSnapshotResponse, UpdateSessionTitleResponse};

/// Go `stubBackend`'s `getAgent` override field; named to keep the
/// struct field readable (clippy::type_complexity).
type GetAgentFn = Arc<dyn Fn(&Context, &str) -> Result<Config> + Send + Sync>;

/// Go `stubBackend`: a `Backend` that returns enough state for the
/// non-streaming Runtime contract to exercise Runtime end-to-end.
///
/// Methods used only by streaming paths (RunAgent, RunAgentWithAgentName,
/// CreateSession) panic so an accidental wiring against them is loud
/// rather than silent.
struct StubBackend {
    cfg: Option<Config>,
    get_agent: Option<GetAgentFn>,
}

#[async_trait::async_trait]
impl Backend for StubBackend {
    /// Go: the `getAgent` override when set, else the canned `cfg`. Go
    /// returns the (possibly nil) cfg with a nil error; the Rust trait
    /// has no `(nil, nil)`, and the contract tests always seed one or the
    /// other.
    async fn get_agent(&self, ctx: &Context, id: &str) -> Result<Config> {
        if let Some(f) = &self.get_agent {
            return f(ctx, id);
        }
        self.cfg
            .clone()
            .ok_or_else(|| anyhow!("stub backend has no config"))
    }

    /// Go: panics — "CreateSession not exercised by the contract test".
    async fn create_session(&self, _ctx: &Context, _sess: &Session) -> Result<Session> {
        unimplemented!("CreateSession not exercised by the contract test")
    }

    async fn resume_session(
        &self,
        _ctx: &Context,
        _id: &str,
        _confirmation: &str,
        _reason: &str,
        _tool_name: &str,
    ) -> Result<()> {
        Ok(())
    }

    async fn resume_elicitation(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _action: ElicitationAction,
        _content: Map<String, Value>,
        _elicitation_id: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }

    /// Go: panics — "RunAgent not exercised by the contract test".
    async fn run_agent(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _agent: &str,
        _messages: &[Message],
        _model: &str,
    ) -> Result<mpsc::Receiver<Event>> {
        unimplemented!("RunAgent not exercised by the contract test")
    }

    /// Go: panics — "RunAgentWithAgentName not exercised by the contract
    /// test".
    async fn run_agent_with_agent_name(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _agent: &str,
        _agent_name: &str,
        _messages: &[Message],
        _model: &str,
    ) -> Result<mpsc::Receiver<Event>> {
        unimplemented!("RunAgentWithAgentName not exercised by the contract test")
    }

    async fn steer_session(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _messages: &[Message],
    ) -> Result<()> {
        Ok(())
    }

    async fn follow_up_session(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _messages: &[Message],
    ) -> Result<()> {
        Ok(())
    }

    async fn update_session_title(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _title: &str,
    ) -> Result<()> {
        Ok(())
    }

    async fn get_agent_tool_count(
        &self,
        _ctx: &Context,
        _agent_filename: &str,
        _agent_name: &str,
    ) -> Result<usize> {
        Ok(0)
    }

    /// Go: panics — "StreamSessionEvents not exercised by the contract
    /// test".
    async fn stream_session_events(
        &self,
        _ctx: &Context,
        _session_id: &str,
    ) -> Result<mpsc::Receiver<Event>> {
        unimplemented!("StreamSessionEvents not exercised by the contract test")
    }

    /// Go: `(nil, nil)` — the nil slice becomes an empty `Vec`.
    async fn get_all_sessions(&self, _ctx: &Context) -> Result<Vec<Session>> {
        Ok(Vec::new())
    }

    async fn delete_remote_session(&self, _ctx: &Context, _session_id: &str) -> Result<()> {
        Ok(())
    }

    async fn get_session_tools(&self, _ctx: &Context, _session_id: &str) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }

    async fn get_available_models(&self, _ctx: &Context) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn get_session_mcp_prompts(
        &self,
        _ctx: &Context,
        _session_id: &str,
    ) -> Result<Map<String, Value>> {
        Ok(Map::new())
    }

    async fn execute_session_mcp_prompt(
        &self,
        _ctx: &Context,
        _session_id: &str,
        prompt_name: &str,
        _args: HashMap<String, String>,
    ) -> Result<String> {
        // Go: fmt.Errorf("prompt %q not found", promptName).
        Err(anyhow!("prompt {prompt_name:?} not found"))
    }

    async fn get_session_skills(
        &self,
        _ctx: &Context,
        _session_id: &str,
    ) -> Result<Map<String, Value>> {
        Ok(Map::new())
    }

    async fn compact_session(&self, _ctx: &Context, _session_id: &str) -> Result<()> {
        Ok(())
    }

    async fn get_session_toolsets(
        &self,
        _ctx: &Context,
        _session_id: &str,
    ) -> Result<Vec<Map<String, Value>>> {
        Ok(Vec::new())
    }

    async fn restart_session_toolset(
        &self,
        _ctx: &Context,
        _session_id: &str,
        name: &str,
    ) -> Result<()> {
        // Go: fmt.Errorf("toolset %q not found", name).
        Err(anyhow!("toolset {name:?} not found"))
    }

    async fn pause_session(&self, _ctx: &Context, _session_id: &str) -> Result<()> {
        Ok(())
    }

    async fn get_session_snapshots(
        &self,
        _ctx: &Context,
        _session_id: &str,
    ) -> Result<Vec<Map<String, Value>>> {
        Ok(Vec::new())
    }

    async fn undo_session(&self, _ctx: &Context, _session_id: &str) -> Result<()> {
        Ok(())
    }

    async fn reset_session(&self, _ctx: &Context, _session_id: &str) -> Result<()> {
        Ok(())
    }

    async fn add_message(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _msg: &SessionMessage,
    ) -> Result<()> {
        Ok(())
    }

    async fn update_message(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _msg_id: &str,
        _msg: &SessionMessage,
    ) -> Result<()> {
        Ok(())
    }

    async fn add_summary(&self, _ctx: &Context, _session_id: &str, _item: Item) -> Result<()> {
        Ok(())
    }

    async fn update_session_tokens(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _input_tokens: i64,
        _output_tokens: i64,
        _cost: f64,
    ) -> Result<()> {
        Ok(())
    }

    async fn set_session_starred(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _starred: bool,
    ) -> Result<()> {
        Ok(())
    }

    async fn get_session_snapshot(
        &self,
        _ctx: &Context,
        _session_id: &str,
    ) -> Result<SessionSnapshotResponse> {
        // Go: panics — "GetSessionSnapshot not exercised by the contract test".
        unimplemented!("GetSessionSnapshot not exercised by the contract test")
    }

    async fn stream_session_events_since(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _since: u64,
    ) -> Result<mpsc::Receiver<Event>> {
        // Go: panics — "StreamSessionEventsSince not exercised by the contract test".
        unimplemented!("StreamSessionEventsSince not exercised by the contract test")
    }

    async fn update_session_title_with_state(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _title: &str,
    ) -> Result<UpdateSessionTitleResponse> {
        // Go: panics — "UpdateSessionTitleWithState not exercised by the contract test".
        unimplemented!("UpdateSessionTitleWithState not exercised by the contract test")
    }
}

/// Go `TestRuntime_Contract`'s factory (remote_contract_test.go:160): a
/// stub backend whose canned config carries one agent, and a runtime
/// seeded with a session ID so Steer / FollowUp / Resume / ResumeElicitation
/// reach the stubbed client instead of returning "no active session".
///
/// Go's `t.Cleanup(Close)` is omitted per the
/// `crates/runtime/src/runtime/contract.rs` precedent: each subtest builds
/// its own runtime and lets it drop.
fn remote_runtime_under_test() -> RemoteRuntime {
    // Config has private fields, so build via Default + field assignment
    // (struct-update syntax is not usable across crates).
    let mut config = Config::default();
    config.agents = Agents(vec![AgentConfig {
        name: "test".to_string(),
        description: "test agent".to_string(),
        ..Default::default()
    }]);
    let client = Arc::new(StubBackend {
        cfg: Some(config),
        get_agent: None,
    });
    let rt = RemoteRuntime::new(client);
    rt.seed_session_id("test-session");
    rt
}

/// Go `agentruntime.QueuedMessage{Content: "hello"}`.
fn hello() -> QueuedMessage {
    QueuedMessage {
        content: "hello".to_string(),
        ..Default::default()
    }
}

// Go subtest "CurrentAgentName not empty". The empty current agent falls
// back to the team's first agent via the stubbed GetAgent.
#[tokio::test(flavor = "multi_thread")]
async fn contract_current_agent_name_not_empty() {
    let rt = remote_runtime_under_test();
    assert!(!rt.current_agent_name(&Context::background()).is_empty());
}

// Go subtest "CurrentAgentInfo carries the current name".
#[tokio::test(flavor = "multi_thread")]
async fn contract_current_agent_info_carries_the_current_name() {
    let rt = remote_runtime_under_test();
    let info = rt.current_agent_info(&Context::background());
    assert_eq!(info.name, rt.current_agent_name(&Context::background()));
}

// Go subtest "SetCurrentAgent rejects unknown agents".
#[tokio::test(flavor = "multi_thread")]
async fn contract_set_current_agent_rejects_unknown_agents() {
    let rt = remote_runtime_under_test();
    assert!(rt
        .set_current_agent(&Context::background(), "nonexistent-agent")
        .is_err());
}

// Go subtest "CurrentAgentTools returns slice or ErrUnsupported". Go uses
// errors.Is against the sentinel; the Rust Error is an opaque anyhow, so
// the practical counterpart is the ERR_UNSUPPORTED message.
#[tokio::test(flavor = "multi_thread")]
async fn contract_current_agent_tools_returns_slice_or_err_unsupported() {
    let rt = remote_runtime_under_test();
    if let Err(e) = rt.current_agent_tools(&Context::background()).await {
        assert!(
            e.to_string().contains(ERR_UNSUPPORTED),
            "unexpected error type: {e}"
        );
    }
}

// Go subtest "CurrentAgentToolsetStatuses does not panic". The default
// implementation returns an empty vec; a fresh runtime has no toolsets.
#[test]
fn contract_current_agent_toolset_statuses_does_not_panic() {
    let rt = remote_runtime_under_test();
    assert!(rt.current_agent_toolset_statuses().is_empty());
}

// Go subtest "RestartToolset on unknown name returns error".
#[tokio::test(flavor = "multi_thread")]
async fn contract_restart_toolset_on_unknown_name_returns_error() {
    let rt = remote_runtime_under_test();
    assert!(rt
        .restart_toolset(&Context::background(), "nonexistent-toolset")
        .await
        .is_err());
}

// Go subtest "CurrentMCPPrompts returns a non-nil map". Rust maps are
// never nil; the empty map is what Go's NotNil stands for on a runtime
// with no MCP toolsets.
#[tokio::test(flavor = "multi_thread")]
async fn contract_current_mcp_prompts_returns_non_nil_map() {
    let rt = remote_runtime_under_test();
    let prompts: HashMap<String, ruagent_runtime::runtime::mcp::PromptInfo> =
        rt.current_mcp_prompts(&Context::background());
    assert!(prompts.is_empty());
}

// Go subtest "ExecuteMCPPrompt for unknown prompt returns error".
#[tokio::test(flavor = "multi_thread")]
async fn contract_execute_mcp_prompt_for_unknown_prompt_returns_error() {
    let rt = remote_runtime_under_test();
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
// The stub accepts, so the tolerant shape passes on the Ok arm.
#[tokio::test(flavor = "multi_thread")]
async fn contract_steer_accepts_a_message() {
    let rt = remote_runtime_under_test();
    if let Err(e) = rt.steer(&Context::background(), hello()) {
        assert!(
            e.to_string().contains(ERR_UNSUPPORTED),
            "unexpected error type: {e}"
        );
    }
}

// Go subtest "FollowUp accepts a message" (tolerant shape, as above).
#[tokio::test(flavor = "multi_thread")]
async fn contract_follow_up_accepts_a_message() {
    let rt = remote_runtime_under_test();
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
    let rt = remote_runtime_under_test();
    rt.reset_startup_info();
    rt.reset_startup_info();
}

// Go subtest "Close is idempotent".
#[test]
fn contract_close_is_idempotent() {
    let rt = remote_runtime_under_test();
    rt.close().unwrap();
    // A second Close may error or not; both are acceptable as long as it
    // doesn't panic. (Go comment, verbatim.)
    let _ = rt.close();
}

// Go subtest "Resume on a fresh runtime is non-blocking": no tool call is
// in flight; Resume must not deadlock. (A hang fails the test timeout.)
// Go passes an already-cancelled context; the Rust bridge spawns the
// backend call on the runtime and returns immediately, so a background
// context keeps the same "must not block" shape.
#[tokio::test(flavor = "multi_thread")]
async fn contract_resume_on_a_fresh_runtime_is_non_blocking() {
    let rt = remote_runtime_under_test();
    rt.resume(&Context::background(), ResumeRequest::approve());
}

// Go subtest "ResumeElicitation outside an elicitation does not panic".
// The result is ignored exactly as Go ignores it.
#[tokio::test(flavor = "multi_thread")]
async fn contract_resume_elicitation_outside_elicitation_does_not_panic() {
    let rt = remote_runtime_under_test();
    let _ = rt.resume_elicitation(
        &Context::background(),
        ElicitationAction::Decline,
        Map::new(),
        None,
    );
}

/// Go TestRuntime_SetCurrentAgent_PropagatesClientError: pins the fixed
/// behaviour reviewers flagged — when GetAgent fails (network, auth,
/// missing remote config), SetCurrentAgent must NOT silently accept the
/// name. That would re-introduce the silent-gap pattern the PR set out to
/// close.
///
/// Go asserts `require.ErrorIs(err, want)`; the Rust Error is an opaque
/// anyhow chain, so the counterpart walks the chain for the message.
#[tokio::test(flavor = "multi_thread")]
async fn runtime_set_current_agent_propagates_client_error() {
    let client = Arc::new(StubBackend {
        cfg: None,
        get_agent: Some(Arc::new(|_ctx, _id| {
            Err(anyhow!("boom: network unreachable"))
        })),
    });
    let rt = RemoteRuntime::new(client);
    let err = rt
        .set_current_agent(&Context::background(), "anything")
        .unwrap_err();
    // ruagent_core::Error is an opaque enum; the anyhow chain lives in the
    // Other variant (set_current_agent wraps with Error::Other).
    let inner = match &err {
        ruagent_core::Error::Other(e) => e,
        other => panic!("unexpected error variant: {other:?}"),
    };
    let chain: Vec<String> = inner.chain().map(|e| e.to_string()).collect();
    assert!(
        chain
            .iter()
            .any(|message| message.contains("boom: network unreachable")),
        "error chain must carry the client failure: {chain:?}"
    );
    assert!(
        rt.current_agent().is_empty(),
        "current agent must not be mutated when validation fails"
    );
}

/// Additive (no Go test in remote_contract_test.go): pins
/// `first_elicitation_id` — empty → "", else the first ID.
#[test]
fn first_elicitation_id_takes_the_first_or_empty() {
    assert_eq!(first_elicitation_id(&[]), "");
    assert_eq!(
        first_elicitation_id(&["a".to_string(), "b".to_string()]),
        "a"
    );
}
