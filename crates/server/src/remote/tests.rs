//! Port of docker-agent `pkg/runtime/remote/remote_contract_test.go`
//! (`stubBackend` + the two Runtime contract tests) + an additive pin for
//! `first_elicitation_id`.
//!
//! Both Go contract tests drive `NewRuntime(stubBackend)` — the
//! remote_runtime slice has not landed — so they port as `#[ignore]`
//! compile-only stubs. `StubBackend` itself is fully ported (all 30
//! `Backend` methods, including Go's loud panics on the streaming paths),
//! so the trait surface is pinned now and the stub is ready when
//! `NewRuntime` lands. Go has no HTTP-level test in this file (the stub
//! never touches the network), so no wiremock is needed for this slice.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use ruagent_config::latest::Config;
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_runtime::runtime::{ElicitationAction, Event};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use super::*;
use crate::api::Message;

/// Go `stubBackend`'s `getAgent` override field; named to keep the
/// struct field readable (clippy::type_complexity).
type GetAgentFn = Arc<dyn Fn(&Context, &str) -> Result<Config> + Send + Sync>;

/// Go `stubBackend`: a `Backend` that returns enough state for the
/// non-streaming Runtime contract to exercise Runtime end-to-end.
///
/// Methods used only by streaming paths (RunAgent, RunAgentWithAgentName,
/// CreateSession) panic so an accidental wiring against them is loud
/// rather than silent.
#[allow(dead_code)] // constructed by the contract tests once remote_runtime lands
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
}

/// Go TestRuntime_Contract: runs the same surface contract LocalRuntime
/// passes against a Runtime backed by a stub client. Any silent no-op on
/// Runtime that the contract considers a failure surfaces here as a red
/// test rather than a runtime user complaint.
///
/// `#[ignore]`: needs the remote_runtime slice — Go constructs
/// `NewRuntime(&stubBackend{cfg: Config with Agents [{Name: "test",
/// Description: "test agent"}]})`, seeds `rt.sessionID = "test-session"`
/// (so Steer / FollowUp / Resume / ResumeElicitation reach the stubbed
/// client instead of returning "no active session"), and runs
/// `runRuntimeContract`.
#[tokio::test]
#[ignore = "needs remote_runtime slice"]
async fn runtime_contract() {
    todo!("remote_runtime slice: NewRuntime(StubBackend) + runRuntimeContract")
}

/// Go TestRuntime_SetCurrentAgent_PropagatesClientError: pins the fixed
/// behaviour reviewers flagged — when GetAgent fails (network, auth,
/// missing remote config), SetCurrentAgent must NOT silently accept the
/// name. That would re-introduce the silent-gap pattern the PR set out to
/// close.
///
/// `#[ignore]`: needs the remote_runtime slice — Go constructs
/// `NewRuntime(&stubBackend{getAgent: err "boom: network unreachable"})`
/// and asserts the error propagates (`require.ErrorIs`) and `currentAgent`
/// stays empty.
#[tokio::test]
#[ignore = "needs remote_runtime slice"]
async fn runtime_set_current_agent_propagates_client_error() {
    todo!("remote_runtime slice: NewRuntime(StubBackend) + SetCurrentAgent error propagation")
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
