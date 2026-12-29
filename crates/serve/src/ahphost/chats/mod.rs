//! Port of `pkg/ahphost/chats` (`chats.go`): serves agents as AHP sessions
//! and chats — their state, the turns their agents run, and the commands
//! and actions on them.
//!
//! Seams and deviations (ledger in `docs/port/serve-ahphost.md`):
//! - Go threads the server's lifetime through each handler's ctx; the
//!   port keeps one [`Context`] per [`Chats`], cancelled by
//!   [`Chats::close`], and parents turns and agents on it.
//! - The protocol engine's closers are plain functions (S-4): `OnClose`
//!   spawns [`Chats::close`]; embedders that must wait call it directly.

mod chat_actions;
mod chat_commands;
mod clienttools;
mod completions;
mod customizations;
mod elicitation;
mod inputneeded;
mod prompt;
mod runner;
mod servertools;
mod session_actions;
mod sessionconfig;
mod sessions;
mod state;

#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_runtime::runtime::{ElicitationAction, Event, ResumeRequest};
use ruagent_runtime::session::{self, safety::SafetyPolicy};
use ruagent_tools::status::ToolsetStatus;
use tokio::sync::{mpsc, Notify};

use crate::ahphost::protocol::{invalid_params, ActionKind, Ctx, Error, Hub, Server};
use crate::ahphost::types::{
    ActionType, AgentCapabilities, AgentInfo, AuthenticateParams, CompletionsParams,
    CreateChatParams, CreateSessionParams, DisposeChatParams, DisposeSessionParams,
    FetchTurnsParams, ListSessionsParams, MoveChatParams, MultipleChatsCapability,
    ResolveSessionConfigParams, SessionConfigCompletionsParams, URI,
};
use crate::ahphost::wire;
use runner::ChatRunner;

/// The clock chats read (Go `func() time.Time`).
pub type Now = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// The handler a conversation routes its agent's questions to.
pub type ElicitationHandler = Arc<dyn Fn(Event) + Send + Sync>;

/// Go `Conversation`: one conversation with an agent — the history of an
/// AHP chat. Run and Continue streams must be drained to closure; at most
/// one runs at a time.
///
/// Methods the hub's effects call (Go runs them inline on the connection's
/// goroutine) are synchronous; the rest are async.
#[async_trait]
pub trait Conversation: Send + Sync {
    /// Go `Run`: adds a user message to the history and runs a turn.
    fn run(&self, ctx: &Context, prompt: session::Message) -> mpsc::UnboundedReceiver<Event>;
    /// Go `SetModel`: switches the agent to one of its models, by ID.
    async fn set_model(&self, ctx: &Context, id: &str) -> anyhow::Result<()>;
    /// Go `SetSafety`: changes the safety policy of the coming tool calls.
    fn set_safety(&self, policy: SafetyPolicy);
    /// Go `Continue`: runs a turn on the history as it is, to resume a
    /// failed one.
    fn r#continue(&self, ctx: &Context) -> mpsc::UnboundedReceiver<Event>;
    /// Go `Resume`: answers the tool confirmation the running turn waits
    /// for.
    fn resume(&self, ctx: &Context, req: ResumeRequest);
    /// Go `OnElicitation`: routes the agent's questions
    /// (`Event::ElicitationRequest`) to handle; set before the first turn.
    fn on_elicitation(&self, handle: ElicitationHandler);
    fn answer_elicitation(
        &self,
        ctx: &Context,
        id: &str,
        action: ElicitationAction,
        content: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> anyhow::Result<()>;
    /// Go `Steer`: hands a message to the running turn.
    fn steer(&self, ctx: &Context, id: &str, message: &session::Message) -> anyhow::Result<()>;
    /// Go `CancelSteer`: withdraws a steered message the turn has not read
    /// yet.
    fn cancel_steer(&self, ctx: &Context, id: &str) -> bool;
    /// Go `Tools`: those the agent may call.
    async fn tools(&self, ctx: &Context) -> anyhow::Result<Vec<Tool>>;
    /// Go `SetClientTools`: sets the tools of the session's active clients,
    /// for the runs that start next.
    fn set_client_tools(&self, list: Vec<Tool>);
    /// Go `Toolsets`: reports the conversation's toolsets.
    fn toolsets(&self) -> Vec<ToolsetStatus>;
    /// Go `RestartToolset`.
    async fn restart_toolset(&self, ctx: &Context, name: &str) -> anyhow::Result<()>;
    /// Go `Position`: the length of the history, to cut or copy it at.
    fn position(&self) -> usize;
    fn truncate(&self, position: usize) -> anyhow::Result<()>;
    /// Go `Branch`: starts a new conversation on the history up to
    /// position, with extra context the agent sees but the user did not
    /// write.
    async fn branch(
        &self,
        ctx: &Context,
        position: usize,
        note: &str,
    ) -> anyhow::Result<Arc<dyn Conversation>>;
    async fn close(&self, ctx: &Context) -> anyhow::Result<()>;
}

/// Go `Backend`: provides the agents a host serves.
#[async_trait]
pub trait Backend: Send + Sync {
    fn agents(&self) -> Vec<AgentInfo>;
    fn default_provider(&self) -> String;
    /// Go `Safety`: the policy the server allows at most for an agent's
    /// sessions.
    fn safety(&self, provider: &str) -> SafetyPolicy;
    async fn new_chat(
        &self,
        ctx: &Context,
        provider: &str,
        working_dir: &str,
    ) -> anyhow::Result<Arc<dyn Conversation>>;
}

/// Go `FolderPolicy`: says where sessions may work.
pub trait FolderPolicy: Send + Sync {
    fn check(&self, dir: &str) -> Result<(), Error>;
}

/// Go's `*trust.Trust` satisfies `FolderPolicy` implicitly.
impl FolderPolicy for crate::ahphost::trust::Trust {
    fn check(&self, dir: &str) -> Result<(), Error> {
        crate::ahphost::trust::Trust::check(self, dir)
    }
}

/// Go `sync.WaitGroup` for the work [`Chats::close`] waits for.
#[derive(Default)]
struct Tasks {
    count: Mutex<usize>,
    idle: Notify,
}

impl Tasks {
    fn add(&self) {
        *state::lock(&self.count) += 1;
    }

    fn done(&self) {
        let mut count = state::lock(&self.count);
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.idle.notify_waiters();
        }
    }

    async fn wait(&self) {
        loop {
            let idle = self.idle.notified();
            if *state::lock(&self.count) == 0 {
                return;
            }
            idle.await;
        }
    }
}

#[derive(Default)]
struct ChatsInner {
    runners: HashMap<URI, Arc<ChatRunner>>,
    closing: bool,
}

type DisposedFn = Arc<dyn Fn(&URI) + Send + Sync>;

/// Go `Chats`: serves the agents of a backend.
pub struct Chats {
    hub: Arc<Hub>,
    store: state::Store,
    backend: Arc<dyn Backend>,
    trust: Arc<dyn FolderPolicy>,
    working_dir: String,
    now: Now,
    /// The host's lifetime: sessions' agents and turns run under it.
    ctx: Context,
    /// applying serializes [`Chats::apply_session`].
    applying: Mutex<()>,
    mu: Mutex<ChatsInner>,
    disposed: Mutex<Vec<DisposedFn>>,
    tasks: Tasks,
}

impl Chats {
    /// Go `New`: lists the backend's agents on the root channel. Sessions
    /// work in workingDir unless they choose another folder that trust
    /// allows.
    pub fn new(
        hub: Arc<Hub>,
        backend: Arc<dyn Backend>,
        working_dir: impl Into<String>,
        trust: Arc<dyn FolderPolicy>,
    ) -> Arc<Self> {
        Self::with_clock(hub, backend, working_dir, trust, Arc::new(Utc::now))
    }

    /// [`Chats::new`] with the clock replaced (Go sets `cs.now` in tests).
    pub fn with_clock(
        hub: Arc<Hub>,
        backend: Arc<dyn Backend>,
        working_dir: impl Into<String>,
        trust: Arc<dyn FolderPolicy>,
        now: Now,
    ) -> Arc<Self> {
        let agents = agents_of(backend.as_ref());
        hub.r#do(|tx| {
            let mut root = tx.root();
            root.agents = agents;
            root.active_sessions = Some(0);
        });
        Arc::new(Self {
            store: state::Store { hub: hub.clone() },
            hub,
            backend,
            trust,
            working_dir: working_dir.into(),
            now,
            ctx: Context::background(),
            applying: Mutex::new(()),
            mu: Mutex::new(ChatsInner::default()),
            disposed: Mutex::new(Vec::new()),
            tasks: Tasks::default(),
        })
    }

    fn inner(&self) -> MutexGuard<'_, ChatsInner> {
        state::lock(&self.mu)
    }

    /// Go `Register`.
    pub fn register(self: &Arc<Self>, s: &Server) {
        let cs = self.clone();
        s.handle_query("listSessions", move |_ctx: Ctx, p: ListSessionsParams| {
            let cs = cs.clone();
            async move { cs.list_sessions(p) }
        });
        let cs = self.clone();
        s.handle_query(
            "resolveSessionConfig",
            move |_ctx: Ctx, p: ResolveSessionConfigParams| {
                let cs = cs.clone();
                async move { cs.resolve_session_config(p) }
            },
        );
        let cs = self.clone();
        s.handle_query(
            "sessionConfigCompletions",
            move |_ctx: Ctx, p: SessionConfigCompletionsParams| {
                let cs = cs.clone();
                async move { cs.session_config_completions(p) }
            },
        );
        let cs = self.clone();
        s.handle_command("createSession", move |ctx: Ctx, p: CreateSessionParams| {
            let cs = cs.clone();
            async move { cs.create_session(ctx.client_id(), p) }
        });
        let cs = self.clone();
        s.handle_command("disposeSession", move |_ctx: Ctx, p: DisposeSessionParams| {
            let cs = cs.clone();
            async move { cs.dispose_session(&p.channel) }
        });
        let cs = self.clone();
        s.handle_command("createChat", move |_ctx: Ctx, p: CreateChatParams| {
            let cs = cs.clone();
            async move { cs.create_chat(p).await }
        });
        let cs = self.clone();
        s.handle_command("disposeChat", move |_ctx: Ctx, p: DisposeChatParams| {
            let cs = cs.clone();
            async move { cs.dispose_chat(&p.channel) }
        });
        let cs = self.clone();
        s.handle("moveChat", move |_ctx: Ctx, p: MoveChatParams| {
            let cs = cs.clone();
            async move { cs.move_chat(p) }
        });
        let cs = self.clone();
        s.handle_query("completions", move |_ctx: Ctx, p: CompletionsParams| {
            let cs = cs.clone();
            async move { cs.completions(p) }
        });
        s.handle_command("fetchTurns", |_ctx: Ctx, _p: FetchTurnsParams| async {
            // Snapshots hold every turn: no cursor is ever handed out.
            Err(invalid_params("unknown cursor"))
        });
        s.handle_command("authenticate", |_ctx: Ctx, p: AuthenticateParams| async move {
            // No agent of this host declares protected resources.
            Err(invalid_params(format!("no protected resource {:?}", p.resource)))
        });
        self.register_session_actions(s);
        self.register_chat_actions(s);
        let default_directory = wire::file_uri(&self.working_dir);
        s.on_initialize(move |r| {
            r.default_directory = Some(default_directory.clone());
            r.completion_trigger_characters = vec![completions::MENTION_TRIGGER.to_string()];
        });
        // A client that left runs no more tools: its waiting calls fail.
        let cs = self.clone();
        s.on_disconnect(move |client_id| {
            for session in cs.store.remove_active_client(&client_id) {
                cs.apply_session(&session, &[]);
            }
        });
        let cs = self.clone();
        s.on_close(move || {
            let cs = cs.clone();
            tokio::spawn(async move { cs.close().await });
        });
    }

    /// Go `ChatSession`: the session a chat belongs to.
    pub fn chat_session(&self, chat: &URI) -> Option<URI> {
        self.store.chat_session(chat)
    }

    /// Go `OnSessionDisposed`: runs fn with each session disposed of, once
    /// it is gone. Call it while the host is assembled.
    pub fn on_session_disposed(&self, f: impl Fn(&URI) + Send + Sync + 'static) {
        state::lock(&self.disposed).push(Arc::new(f));
    }
}

/// Go `agentsOf`: lists the backend's agents with what this host supports
/// for them.
fn agents_of(b: &dyn Backend) -> Vec<AgentInfo> {
    let mut agents = b.agents();
    for a in &mut agents {
        a.capabilities = Some(AgentCapabilities {
            multiple_chats: Some(MultipleChatsCapability {
                fork: Some(true),
                side_chat: Some(true),
            }),
            ..AgentCapabilities::default()
        });
    }
    agents
}

/// Go keys action rules on the action's Go type; the port keys them on the
/// wire type each action names here (see `protocol::ActionKind`).
macro_rules! action_kinds {
    ($($action:ident => $kind:ident),* $(,)?) => {
        $(impl ActionKind for crate::ahphost::types::$action {
            fn action_type() -> ActionType {
                ActionType::$kind
            }
        })*
    };
}

action_kinds! {
    SessionTitleChangedAction => SessionTitleChanged,
    SessionIsReadChangedAction => SessionIsReadChanged,
    SessionIsArchivedChangedAction => SessionIsArchivedChanged,
    SessionActiveClientSetAction => SessionActiveClientSet,
    SessionActiveClientRemovedAction => SessionActiveClientRemoved,
    SessionConfigChangedAction => SessionConfigChanged,
    SessionMcpServerStartRequestedAction => SessionMcpServerStartRequested,
    SessionMcpServerStopRequestedAction => SessionMcpServerStopRequested,
    SessionMcpServerBackgroundRequestedAction => SessionMcpServerBackgroundRequested,
    SessionCustomizationToggledAction => SessionCustomizationToggled,
    SessionDefaultChatChangedAction => SessionDefaultChatChanged,
    ChatTurnStartedAction => ChatTurnStarted,
    ChatTurnCancelledAction => ChatTurnCancelled,
    ChatTurnResumeAction => ChatTurnResume,
    ChatTruncatedAction => ChatTruncated,
    ChatToolCallConfirmedAction => ChatToolCallConfirmed,
    ChatToolCallCompleteAction => ChatToolCallComplete,
    ChatToolCallContentChangedAction => ChatToolCallContentChanged,
    ChatToolCallResultConfirmedAction => ChatToolCallResultConfirmed,
    ChatPendingMessageSetAction => ChatPendingMessageSet,
    ChatPendingMessageRemovedAction => ChatPendingMessageRemoved,
    ChatInputAnswerChangedAction => ChatInputAnswerChanged,
    ChatInputCompletedAction => ChatInputCompleted,
    ChatQueuedMessagesReorderedAction => ChatQueuedMessagesReordered,
    ChatDraftChangedAction => ChatDraftChanged,
    ChatIsArchivedChangedAction => ChatIsArchivedChanged,
}
