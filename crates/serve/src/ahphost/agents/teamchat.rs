//! Port of `docker-agent/pkg/ahphost/agents/teamchat.go`.

use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_runtime::runtime::{ElicitationAction, Event, QueuedMessage, ResumeRequest, Runtime};
use ruagent_runtime::session::{self, branch_session, SafetyPolicy, Session, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_tools::status::ToolsetStatus;
use tokio::sync::mpsc;

use super::{dispose_team, Backend};
use crate::ahphost::chats::{self, ElicitationHandler};

/// A conversation with an agent of a team (`teamChat`).
pub struct TeamChat {
    backend: Backend,
    team: Arc<Team>,
    provider: String,
    working_dir: String,
    rt: Arc<dyn Runtime>,
    // Guards sess, which truncation replaces between turns, and the tools of
    // the session's active clients.
    mu: Mutex<State>,
}

struct State {
    sess: SharedSession,
    client_tools: Vec<Tool>,
}

impl TeamChat {
    pub(super) fn new(
        backend: Backend,
        team: Arc<Team>,
        provider: String,
        working_dir: String,
        rt: Arc<dyn Runtime>,
        sess: SharedSession,
    ) -> Self {
        Self {
            backend,
            team,
            provider,
            working_dir,
            rt,
            mu: Mutex::new(State {
                sess,
                client_tools: Vec::new(),
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.mu.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn history(&self) -> SharedSession {
        Arc::clone(&self.state().sess)
    }

    /// The history ready for a run, offering the client tools of the moment
    /// (`runnable`).
    pub(super) fn runnable(&self) -> SharedSession {
        let st = self.state();
        write(&st.sess).client_tools = st.client_tools.clone();
        Arc::clone(&st.sess)
    }

    /// Adds a user message to the history and runs a turn (`Run`).
    pub fn run(&self, ctx: &Context, prompt: session::Message) -> mpsc::UnboundedReceiver<Event> {
        let sess = self.runnable();
        write(&sess).add_message(prompt);
        self.rt.run_stream(ctx, sess)
    }

    /// Switches the agent to one of its models, by ID (`SetModel`).
    pub fn set_model(&self, ctx: &Context, id: &str) -> Result<()> {
        Ok(self.rt.set_agent_model(ctx, &self.provider, id)?)
    }

    /// Holds the lock through the change: a truncation must not copy the
    /// history between (`SetSafety`).
    pub fn set_safety(&self, policy: SafetyPolicy) {
        let st = self.state();
        write(&st.sess).set_safety_policy(policy);
    }

    /// Runs a turn on the history as it is, to resume a failed one
    /// (`Continue`).
    pub fn r#continue(&self, ctx: &Context) -> mpsc::UnboundedReceiver<Event> {
        self.rt.run_stream(ctx, self.runnable())
    }

    /// Answers the tool confirmation the running turn waits for (`Resume`).
    pub fn resume(&self, ctx: &Context, req: ResumeRequest) {
        self.rt.resume(ctx, req);
    }

    /// Routes the agent's questions to `handle` (`OnElicitation`).
    pub fn on_elicitation(&self, handle: Arc<dyn Fn(Event) + Send + Sync>) {
        self.rt
            .on_elicitation_request(Some(Arc::new(move |event: Event| {
                if matches!(event, Event::ElicitationRequest { .. }) {
                    handle(event);
                }
            })));
    }

    /// Go `AnswerElicitation`.
    pub fn answer_elicitation(
        &self,
        ctx: &Context,
        id: &str,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
    ) -> Result<()> {
        Ok(self.rt.resume_elicitation(ctx, action, content, Some(id))?)
    }

    /// Hands a message to the running turn (`Steer`).
    pub fn steer(&self, ctx: &Context, id: &str, message: &session::Message) -> Result<()> {
        Ok(self.rt.steer(
            ctx,
            QueuedMessage {
                id: id.to_string(),
                content: message.message.content.clone(),
                multi_content: message.message.multi_content.clone(),
                recall: false,
            },
        )?)
    }

    /// Withdraws a steered message the turn has not read yet
    /// (`CancelSteer`).
    pub fn cancel_steer(&self, _ctx: &Context, id: &str) -> bool {
        self.rt.cancel_steer(id)
    }

    /// The tools the agent may call (`Tools`).
    pub async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        Ok(self.rt.current_agent_tools(ctx).await?)
    }

    /// Sets the tools of the session's active clients, for the runs that
    /// start next (`SetClientTools`).
    pub fn set_client_tools(&self, list: Vec<Tool>) {
        self.state().client_tools = list;
    }

    /// Go `Toolsets`.
    pub fn toolsets(&self) -> Vec<ToolsetStatus> {
        self.rt.current_agent_toolset_statuses()
    }

    /// Go `RestartToolset`.
    pub async fn restart_toolset(&self, ctx: &Context, name: &str) -> Result<()> {
        Ok(self.rt.restart_toolset(ctx, name).await?)
    }

    /// The length of the history, to cut or copy it at (`Position`).
    pub fn position(&self) -> usize {
        read(&self.history()).messages.len()
    }

    /// Go `Truncate`.
    pub fn truncate(&self, position: usize) -> Result<()> {
        let mut st = self.state();
        let mut cut = {
            let cur = read(&st.sess);
            let mut cut = branch_session(&cur, position).map_err(|e| anyhow!("{e}"))?;
            cut.id = cur.id.clone();
            cut.set_title(&cur.title_snapshot());
            cut.extra_tool_sets = cur.extra_tool_sets.clone();
            cut
        };
        cut.non_interactive = true;
        cut.tool_approval = true;
        st.sess = Arc::new(std::sync::RwLock::new(cut));
        Ok(())
    }

    /// Starts a new conversation on the history up to `position`, with extra
    /// context the agent sees but the user did not write (`Branch`).
    pub async fn branch(&self, ctx: &Context, position: usize, note: &str) -> Result<TeamChat> {
        let mut branched: Session = {
            let sess = self.history();
            let cur = read(&sess);
            branch_session(&cur, position).map_err(|e| anyhow!("{e}"))?
        };
        // Tools the user always allowed are allowed in this chat only: a
        // branch is another chat, which asks again.
        branched.permissions = None;
        if !note.is_empty() {
            branched.add_message(session::Message::implicit_user(note));
        }
        self.backend
            .branch(ctx, &self.provider, &self.working_dir, branched)
            .await
    }

    /// Go `Close`.
    pub async fn close(&self, ctx: &Context) -> Result<()> {
        let closed = self.rt.close();
        dispose_team(ctx, &self.team).await;
        Ok(closed?)
    }

    #[cfg(test)]
    pub(super) fn client_tools(&self) -> Vec<Tool> {
        self.state().client_tools.clone()
    }
}

#[async_trait]
impl chats::Conversation for TeamChat {
    fn run(&self, ctx: &Context, prompt: session::Message) -> mpsc::UnboundedReceiver<Event> {
        TeamChat::run(self, ctx, prompt)
    }

    async fn set_model(&self, ctx: &Context, id: &str) -> Result<()> {
        TeamChat::set_model(self, ctx, id)
    }

    fn set_safety(&self, policy: SafetyPolicy) {
        TeamChat::set_safety(self, policy);
    }

    fn r#continue(&self, ctx: &Context) -> mpsc::UnboundedReceiver<Event> {
        TeamChat::r#continue(self, ctx)
    }

    fn resume(&self, ctx: &Context, req: ResumeRequest) {
        TeamChat::resume(self, ctx, req);
    }

    fn on_elicitation(&self, handle: ElicitationHandler) {
        TeamChat::on_elicitation(self, handle);
    }

    fn answer_elicitation(
        &self,
        ctx: &Context,
        id: &str,
        action: ElicitationAction,
        content: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> Result<()> {
        TeamChat::answer_elicitation(self, ctx, id, action, content.unwrap_or_default())
    }

    fn steer(&self, ctx: &Context, id: &str, message: &session::Message) -> Result<()> {
        TeamChat::steer(self, ctx, id, message)
    }

    fn cancel_steer(&self, ctx: &Context, id: &str) -> bool {
        TeamChat::cancel_steer(self, ctx, id)
    }

    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        TeamChat::tools(self, ctx).await
    }

    fn set_client_tools(&self, list: Vec<Tool>) {
        TeamChat::set_client_tools(self, list);
    }

    fn toolsets(&self) -> Vec<ToolsetStatus> {
        TeamChat::toolsets(self)
    }

    async fn restart_toolset(&self, ctx: &Context, name: &str) -> Result<()> {
        TeamChat::restart_toolset(self, ctx, name).await
    }

    fn position(&self) -> usize {
        TeamChat::position(self)
    }

    fn truncate(&self, position: usize) -> Result<()> {
        TeamChat::truncate(self, position)
    }

    async fn branch(
        &self,
        ctx: &Context,
        position: usize,
        note: &str,
    ) -> Result<Arc<dyn chats::Conversation>> {
        Ok(Arc::new(TeamChat::branch(self, ctx, position, note).await?))
    }

    async fn close(&self, ctx: &Context) -> Result<()> {
        TeamChat::close(self, ctx).await
    }
}

fn read(s: &SharedSession) -> std::sync::RwLockReadGuard<'_, Session> {
    s.read().unwrap_or_else(PoisonError::into_inner)
}

fn write(s: &SharedSession) -> std::sync::RwLockWriteGuard<'_, Session> {
    s.write().unwrap_or_else(PoisonError::into_inner)
}
