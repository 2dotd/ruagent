//! Port of docker-agent `pkg/runtime/remote/remote_client.go`: the
//! [`Backend`] surface that both the HTTP and Connect-RPC clients
//! implement for communicating with a remote server.
//!
//! `Client` itself (client.go) and the `RemoteRuntime: Runtime` wrapper
//! (remote_runtime.go) land in later slices — Go's
//! `var _ Backend = (*Client)(nil)` assertion comes with `Client`.

use anyhow::Result;
use async_trait::async_trait;
use ruagent_config::latest::Config;
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_runtime::runtime::{ElicitationAction, Event};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use crate::api::{Message, SessionSnapshotResponse, UpdateSessionTitleResponse};

/// Go `Backend`: the interface that both HTTP and Connect-RPC clients
/// implement for communicating with a remote server. It provides methods
/// for creating sessions, running agents, and streaming events.
///
/// Type mappings (ledger §5): Go `*latest.Config`/`*session.Session`
/// pointers become owned values inside the `Result` (Go's `(nil, nil)`
/// pairing is meaningless for a client — a nil config always comes with
/// an error); Go slices become `&[..]`; Go `map[string]any` becomes
/// `serde_json::Map`; Go `<-chan Event` becomes a bounded
/// [`mpsc::Receiver`] (the producer sizes it with Go
/// `defaultEventChannelCapacity`); Go's variadic elicitation ID becomes
/// `Option<&str>` (same shape as the `Runtime` trait's
/// `resume_elicitation`).
#[async_trait]
pub trait Backend: Send + Sync {
    /// The `meta`/`session_id` of a decoded `elicitation_request` event,
    /// which the Rust event type does not carry (Go reads
    /// `ElicitationRequestEvent.Meta`). Taken once; backends that never see
    /// wire JSON have none.
    fn elicitation_meta(&self, _elicitation_id: &str) -> Option<super::client::ElicitationMeta> {
        None
    }

    /// Go `Backend.GetAgent`: retrieves an agent configuration by ID.
    async fn get_agent(&self, ctx: &Context, id: &str) -> Result<Config>;

    /// Go `Backend.CreateSession`: creates a new session.
    async fn create_session(&self, ctx: &Context, sess: &Session) -> Result<Session>;

    /// Go `Backend.ResumeSession`: resumes a paused session with optional
    /// rejection reason or tool name.
    async fn resume_session(
        &self,
        ctx: &Context,
        id: &str,
        confirmation: &str,
        reason: &str,
        tool_name: &str,
    ) -> Result<()>;

    /// Go `Backend.ResumeElicitation`: sends an elicitation response.
    /// `elicitation_id` is additive: pass `None` (Go `""`) to fall back
    /// to the sole-pending-request behavior. Go's variadic exists for
    /// API-compatibility reasons; at most one value is meaningful.
    async fn resume_elicitation(
        &self,
        ctx: &Context,
        session_id: &str,
        action: ElicitationAction,
        content: Map<String, Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()>;

    /// Go `Backend.RunAgent`: executes an agent and returns a channel of
    /// streaming events. `model`, when non-empty, is applied as a
    /// persistent override on the session's current agent before the turn
    /// starts.
    async fn run_agent(
        &self,
        ctx: &Context,
        session_id: &str,
        agent: &str,
        messages: &[Message],
        model: &str,
    ) -> Result<mpsc::Receiver<Event>>;

    /// Go `Backend.RunAgentWithAgentName`: executes an agent with a
    /// specific agent name. See [`Backend::run_agent`] for the meaning of
    /// `model`.
    async fn run_agent_with_agent_name(
        &self,
        ctx: &Context,
        session_id: &str,
        agent: &str,
        agent_name: &str,
        messages: &[Message],
        model: &str,
    ) -> Result<mpsc::Receiver<Event>>;

    /// Go `Backend.SteerSession`: injects user messages into a running
    /// session mid-turn.
    async fn steer_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[Message],
    ) -> Result<()>;

    /// Go `Backend.FollowUpSession`: queues messages for end-of-turn
    /// processing.
    async fn follow_up_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[Message],
    ) -> Result<()>;

    /// Go `Backend.UpdateSessionTitle`: updates the title of a session.
    async fn update_session_title(
        &self,
        ctx: &Context,
        session_id: &str,
        title: &str,
    ) -> Result<()>;

    /// Go `Backend.GetAgentToolCount`: returns the number of tools
    /// available for an agent. Go `int` becomes `usize` (counts are
    /// never negative).
    async fn get_agent_tool_count(
        &self,
        ctx: &Context,
        agent_filename: &str,
        agent_name: &str,
    ) -> Result<usize>;

    /// Go `Backend.StreamSessionEvents`: streams runtime events for a
    /// session as they occur.
    async fn stream_session_events(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<mpsc::Receiver<Event>>;

    /// Go `Backend.GetAllSessions`: retrieves all sessions from the
    /// remote store. Go's nil slice becomes an empty `Vec`.
    async fn get_all_sessions(&self, ctx: &Context) -> Result<Vec<Session>>;

    /// Go `Backend.DeleteRemoteSession`: deletes a session from the
    /// remote store.
    async fn delete_remote_session(&self, ctx: &Context, session_id: &str) -> Result<()>;

    /// Go `Backend.GetSessionTools`: retrieves tools available in a
    /// session.
    async fn get_session_tools(&self, ctx: &Context, session_id: &str) -> Result<Vec<Tool>>;

    /// Go `Backend.GetAvailableModels`: returns available models for the
    /// agent.
    async fn get_available_models(&self, ctx: &Context) -> Result<Vec<String>>;

    /// Go `Backend.GetSessionMCPPrompts`: returns available MCP prompts
    /// for a session.
    async fn get_session_mcp_prompts(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<Map<String, Value>>;

    /// Go `Backend.ExecuteSessionMCPPrompt`: executes an MCP prompt in a
    /// session. Go `map[string]string` becomes a `HashMap`.
    async fn execute_session_mcp_prompt(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt_name: &str,
        args: std::collections::HashMap<String, String>,
    ) -> Result<String>;

    /// Go `Backend.GetSessionSkills`: returns available skills for a
    /// session.
    async fn get_session_skills(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<Map<String, Value>>;

    /// Go `Backend.CompactSession`: triggers session compaction on the
    /// server.
    async fn compact_session(&self, ctx: &Context, session_id: &str) -> Result<()>;

    /// Go `Backend.GetSessionToolsets`: returns toolset statuses for a
    /// session.
    async fn get_session_toolsets(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<Vec<Map<String, Value>>>;

    /// Go `Backend.RestartSessionToolset`: restarts a toolset in a
    /// session.
    async fn restart_session_toolset(
        &self,
        ctx: &Context,
        session_id: &str,
        toolset_name: &str,
    ) -> Result<()>;

    /// Go `Backend.PauseSession`: pauses a session.
    async fn pause_session(&self, ctx: &Context, session_id: &str) -> Result<()>;

    /// Go `Backend.GetSessionSnapshots`: retrieves snapshots for a
    /// session.
    async fn get_session_snapshots(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<Vec<Map<String, Value>>>;

    /// Go `Backend.UndoSession`: reverts a session to the previous
    /// snapshot.
    async fn undo_session(&self, ctx: &Context, session_id: &str) -> Result<()>;

    /// Go `Backend.ResetSession`: resets a session to initial state.
    async fn reset_session(&self, ctx: &Context, session_id: &str) -> Result<()>;

    /// Go `Backend.AddMessage`: adds a message to a session.
    async fn add_message(
        &self,
        ctx: &Context,
        session_id: &str,
        msg: &SessionMessage,
    ) -> Result<()>;

    /// Go `Backend.UpdateMessage`: updates a message in a session.
    async fn update_message(
        &self,
        ctx: &Context,
        session_id: &str,
        msg_id: &str,
        msg: &SessionMessage,
    ) -> Result<()>;

    /// Go `Backend.AddSummary`: adds a summary item to a session. Go
    /// passes the item by value; so does the Rust trait.
    async fn add_summary(&self, ctx: &Context, session_id: &str, item: Item) -> Result<()>;

    /// Go `Backend.UpdateSessionTokens`: updates token counts for a
    /// session.
    async fn update_session_tokens(
        &self,
        ctx: &Context,
        session_id: &str,
        input_tokens: i64,
        output_tokens: i64,
        cost: f64,
    ) -> Result<()>;

    /// Go `Backend.SetSessionStarred`: sets the starred status for a
    /// session.
    async fn set_session_starred(
        &self,
        ctx: &Context,
        session_id: &str,
        starred: bool,
    ) -> Result<()>;

    /// Go `remoteEventClient.GetSessionSnapshot`: full session state plus
    /// the last `/events` sequence number, so a client can tail
    /// `/events?since=<last_event_seq>` without a gap.
    ///
    /// Go keeps this on an optional interface so backends without cursor
    /// support never replay foreground history through the background sink
    /// (remote_runtime.go:80); the Rust [`Backend`] is the only surface, so
    /// every backend implements it (deviation, docs/port/server.md).
    async fn get_session_snapshot(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> Result<SessionSnapshotResponse>;

    /// Go `remoteEventClient.StreamSessionEventsSince`: cursor-based event
    /// stream for background delivery. See [`Backend::get_session_snapshot`]
    /// for the trait-shape deviation.
    async fn stream_session_events_since(
        &self,
        ctx: &Context,
        session_id: &str,
        since: u64,
    ) -> Result<mpsc::Receiver<Event>>;

    /// Go `versionedTitleClient.UpdateSessionTitleWithState`: title update
    /// returning the server-assigned version and normalized title. Same
    /// trait-shape deviation as [`Backend::get_session_snapshot`]: Go's
    /// interface-assertion fallback to plain [`Backend::update_session_title`]
    /// is unreachable here.
    async fn update_session_title_with_state(
        &self,
        ctx: &Context,
        session_id: &str,
        title: &str,
    ) -> Result<UpdateSessionTitleResponse>;
}
