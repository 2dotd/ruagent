//! Port of `pkg/ahphost/chats/chat_commands.go`.

use std::{collections::HashMap, sync::Arc};

use chrono::{DateTime, Utc};
use ruagent_core::Context;
use ruagent_runtime::session;

use super::chat_actions::model_id;
use super::prompt::label_or;
use super::runner::{new_turn_id, ChatRunner, TurnSpan};
use super::state::{lock, SessionRef, SharedChat, CHAT_SCHEME};
use super::{Chats, Conversation};
use crate::ahphost::protocol::{errorf, invalid_params, Error, HubError};
use crate::ahphost::types::{
    ActionType, ChatErrorAction, ChatForkOrigin, ChatMoveDestination, ChatOrigin, ChatOriginKind,
    ChatSideChatOrigin, ChatSource, ChatState, ChatTurnStartedAction, ChatUserOrigin,
    CreateChatParams, ErrorInfo, ErrorResponsePart, Message, MoveChatParams, MoveChatResult,
    ResponsePartKind, SessionLifecycle, SessionStatus, StateAction, ERROR_CODE_ALREADY_EXISTS,
    ERROR_CODE_INTERNAL_ERROR, ERROR_CODE_NOT_FOUND, ERROR_CODE_SESSION_NOT_FOUND, URI,
};
use crate::ahphost::wire;

/// Go `defaultTitle`: names a chat its creator did not name.
pub(crate) const DEFAULT_TITLE: &str = "Chat";

/// Why adding a chat failed: Go's `ErrChannelExists` is told apart.
pub(crate) enum AddChatError {
    Exists,
    Other(Error),
}

impl From<Error> for AddChatError {
    fn from(e: Error) -> Self {
        AddChatError::Other(e)
    }
}

fn internal(message: impl std::fmt::Display) -> Error {
    errorf(ERROR_CODE_INTERNAL_ERROR, message.to_string())
}

impl Chats {
    /// Go `openChat`: starts a conversation with a fresh history.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_chat(
        self: &Arc<Self>,
        owner: &SessionRef,
        chat_uri: &URI,
        provider: &str,
        working_dir: &str,
        title: &str,
        make_default: bool,
    ) -> Result<(), AddChatError> {
        let chat = self
            .backend
            .new_chat(&self.ctx, provider, working_dir)
            .await
            .map_err(internal)?;
        let state = self.new_chat_state(
            chat_uri,
            title,
            ChatOrigin::User(ChatUserOrigin {
                kind: ChatOriginKind::User,
            }),
        );
        self.add_chat(owner, state, chat, HashMap::new(), make_default)
            .await
    }

    fn new_chat_state(&self, uri: &URI, title: &str, origin: ChatOrigin) -> SharedChat {
        Arc::new(std::sync::Mutex::new(ChatState {
            resource: uri.clone(),
            title: title.to_string(),
            status: SessionStatus::IDLE,
            modified_at: wire::timestamp((self.now)()),
            origin: Some(origin),
            turns: Vec::new(),
            ..ChatState::default()
        }))
    }

    /// Go `addChat`: runs chat behind a new chat channel of the session.
    /// spans locate the turns state starts with in the chat's history.
    pub(crate) async fn add_chat(
        self: &Arc<Self>,
        owner: &SessionRef,
        state: SharedChat,
        chat: Arc<dyn Conversation>,
        spans: HashMap<String, TurnSpan>,
        make_default: bool,
    ) -> Result<(), AddChatError> {
        let uri = lock(&state).resource.clone();
        let session_uri = owner.uri.clone();
        let weak = Arc::downgrade(self);
        let (idle_session, idle_chat) = (session_uri.clone(), uri.clone());
        let runner = ChatRunner::new(
            self.ctx.clone(),
            state.clone(),
            session_uri.clone(),
            chat,
            self.hub.clone(),
            self.now.clone(),
            Box::new(move || {
                if let Some(cs) = weak.upgrade() {
                    cs.refresh_customizations(&idle_session);
                    cs.consume_queued(&cs.ctx, &idle_chat);
                }
            }),
        );
        lock(&runner.inner).spans.extend(spans);

        let refused = {
            let mut inner = self.inner();
            if inner.closing {
                Some(AddChatError::Other(internal("the host is shutting down")))
            } else if inner.runners.contains_key(&uri) {
                Some(AddChatError::Exists)
            } else {
                inner.runners.insert(uri.clone(), runner.clone());
                None
            }
        };
        if let Some(err) = refused {
            runner.close().await;
            return Err(err);
        }

        // Under the session's settings before any client can see it, and
        // so start a turn in it.
        self.apply_session(&session_uri, std::slice::from_ref(&runner));
        if let Err(e) = self.store.add_chat(owner, state, make_default) {
            self.inner().runners.remove(&uri);
            runner.close().await;
            return Err(match e {
                HubError::ChannelExists => AddChatError::Exists,
                HubError::ChannelNotFound => {
                    AddChatError::Other(internal(HubError::ChannelNotFound))
                }
            });
        }
        self.apply_session(&session_uri, &[]);
        Ok(())
    }

    /// Go `createChat`.
    pub(crate) async fn create_chat(self: &Arc<Self>, p: CreateChatParams) -> Result<(), Error> {
        if !p.chat.starts_with(CHAT_SCHEME) || p.chat.len() == CHAT_SCHEME.len() {
            return Err(invalid_params(format!(
                "chat URIs use the {CHAT_SCHEME} scheme"
            )));
        }
        if !p.working_directories.is_empty() {
            return Err(invalid_params(
                "this host does not restrict chats to working directories",
            ));
        }
        let mut found: Option<(SessionRef, String, bool)> = None;
        self.store.session_state(&p.channel, |shared, s| {
            found = Some((
                SessionRef {
                    uri: p.channel.clone(),
                    state: shared.clone(),
                },
                s.provider.clone(),
                s.lifecycle == SessionLifecycle::Ready,
            ));
        });
        let Some((owner, provider, ready)) = found else {
            return Err(errorf(
                ERROR_CODE_SESSION_NOT_FOUND,
                format!("no session {}", p.channel),
            ));
        };
        if !ready {
            return Err(invalid_params(format!(
                "session {} is not ready",
                p.channel
            )));
        }
        if p.provider.as_ref().is_some_and(|pr| *pr != provider) {
            return Err(invalid_params(
                "this host does not mix agent providers in a session",
            ));
        }
        if let Some(m) = &p.initial_message {
            self.check_model(&provider, m)
                .map_err(|e| invalid_params(format!("initial message: {e}")))?;
        }

        let title = label_or(p.title.as_deref(), DEFAULT_TITLE);
        let result = match &p.source {
            Some(source) => self.branch_chat(&owner, &p.chat, &title, source).await,
            None => {
                let dir = self.session_dir(&p.channel);
                self.open_chat(&owner, &p.chat, &provider, &dir, &title, false)
                    .await
            }
        };
        match result {
            Err(AddChatError::Exists) => {
                return Err(errorf(
                    ERROR_CODE_ALREADY_EXISTS,
                    format!("{} already exists", p.chat),
                ))
            }
            Err(AddChatError::Other(e)) => return Err(e),
            Ok(()) => {}
        }

        if let Some(message) = p.initial_message {
            let (turn_id, started_at) = (new_turn_id(), (self.now)());
            self.hub.dispatch(
                p.chat.clone(),
                StateAction::ChatTurnStarted(ChatTurnStartedAction {
                    r#type: ActionType::ChatTurnStarted,
                    turn_id: turn_id.clone(),
                    started_at: wire::timestamp(started_at),
                    message: message.clone(),
                    ..ChatTurnStartedAction::default()
                }),
            );
            self.start_turn(&self.ctx, &p.chat, &turn_id, &message, started_at);
        }
        Ok(())
    }

    /// Go `branchChat`: creates a chat on another chat's history — a fork
    /// shows the turns it copies, a side chat only gives them to the agent
    /// as context.
    async fn branch_chat(
        self: &Arc<Self>,
        owner: &SessionRef,
        uri: &URI,
        title: &str,
        source: &ChatSource,
    ) -> Result<(), AddChatError> {
        let mut note = String::new();
        let (fork, source_chat, turn_id, origin) = match source {
            ChatSource::Fork(s) => (
                true,
                s.chat.clone(),
                s.turn_id.clone(),
                ChatOrigin::Fork(ChatForkOrigin {
                    kind: ChatOriginKind::Fork,
                    chat: s.chat.clone(),
                    turn_id: s.turn_id.clone(),
                }),
            ),
            ChatSource::SideChat(s) => {
                if let Some(selection) = &s.selection {
                    if selection.text.is_empty() {
                        return Err(invalid_params("a side chat selection needs text").into());
                    }
                    note = format!(
                        "The user selected this part of the conversation:\n\n{}",
                        selection.text
                    );
                }
                (
                    false,
                    s.chat.clone(),
                    s.turn_id.clone(),
                    ChatOrigin::SideChat(ChatSideChatOrigin {
                        kind: ChatOriginKind::SideChat,
                        chat: s.chat.clone(),
                        turn_id: s.turn_id.clone(),
                        selection: s.selection.clone(),
                    }),
                )
            }
            ChatSource::Unknown(_) => return Err(invalid_params("unknown chat source").into()),
        };
        if &source_chat == uri {
            return Err(invalid_params("a chat cannot be its own source").into());
        }
        if self.store.chat_session(&source_chat).as_ref() != Some(&owner.uri) {
            return Err(invalid_params("the source chat is not in this session").into());
        }
        let runner = self.runner(&source_chat);
        let turns = self.store.turns_through(&source_chat, &turn_id);
        let completed = turns.is_some();
        let Some(runner) = runner.filter(|_| !fork || completed) else {
            return Err(
                invalid_params(format!("no completed turn {turn_id} in the source chat")).into(),
            );
        };
        let Some(position) = runner.branch_point(&turn_id) else {
            return Err(invalid_params(format!("no turn {turn_id} in the source chat")).into());
        };
        if !completed {
            // The running turn's reply is not in the history yet: what the
            // user sees of it goes along.
            let reply = self.store.active_reply(&source_chat, &turn_id);
            if !reply.is_empty() {
                note = format!("The assistant's reply so far:\n\n{reply}\n\n{note}")
                    .trim()
                    .to_string();
            }
        }

        let (chat, mut spans) = runner
            .branch(&self.ctx, position, &note)
            .await
            .map_err(internal)?;
        let state = self.new_chat_state(uri, title, origin);
        if fork {
            lock(&state).turns = turns.unwrap_or_default();
        } else {
            spans.clear();
        }
        self.add_chat(owner, state, chat, spans, false).await
    }

    /// Go `disposeChat`.
    pub(crate) fn dispose_chat(&self, uri: &URI) -> Result<(), Error> {
        match self.store.remove_chat(uri) {
            Err(None) => {
                return Err(errorf(ERROR_CODE_NOT_FOUND, format!("no chat {uri}")));
            }
            Err(Some(e)) => return Err(invalid_params(e)),
            Ok(()) => {}
        }
        let r = self.inner().runners.remove(uri);
        if let Some(r) = r {
            tokio::spawn(async move { r.close().await });
        }
        Ok(())
    }

    /// Go `startTurn`: runs a turn the chat state has started. ctx outlives
    /// the client that started it — the turn goes on for the other clients.
    pub(crate) fn start_turn(
        &self,
        ctx: &Context,
        chat: &URI,
        turn_id: &str,
        message: &Message,
        started_at: DateTime<Utc>,
    ) -> bool {
        match self.prompt(message) {
            Ok(prompt) => self.run_turn(ctx, chat, turn_id, prompt, model_id(message), started_at),
            Err(e) => {
                self.fail_turn(chat, turn_id, &e);
                false
            }
        }
    }

    /// Go `runTurn`: hands a turn whose prompt is ready to its chat, and
    /// reports whether the chat runs it.
    pub(crate) fn run_turn(
        &self,
        ctx: &Context,
        chat: &URI,
        turn_id: &str,
        prompt: session::Message,
        model: String,
        started_at: DateTime<Utc>,
    ) -> bool {
        let Some(r) = self.runner(chat) else {
            return false;
        };
        if let Err(e) = r.start(ctx, turn_id, prompt, model, started_at) {
            self.fail_turn(chat, turn_id, &e);
            return false;
        }
        true
    }

    fn fail_turn(&self, chat: &URI, turn_id: &str, err: &str) {
        self.hub.dispatch(
            chat.clone(),
            StateAction::ChatError(ChatErrorAction {
                r#type: ActionType::ChatError,
                turn_id: turn_id.to_string(),
                part: ErrorResponsePart {
                    kind: ResponsePartKind::Error,
                    error: ErrorInfo {
                        error_type: "error".into(),
                        message: err.to_string(),
                        ..ErrorInfo::default()
                    },
                    resumable: None,
                },
                ..ChatErrorAction::default()
            }),
        );
    }

    /// Go `consumeQueued`: starts a turn with the oldest queued message of
    /// an idle chat. A turn that fails to start ends at once: the next
    /// message follows.
    pub(crate) fn consume_queued(&self, ctx: &Context, chat: &URI) {
        loop {
            let (turn_id, started_at) = (new_turn_id(), (self.now)());
            let Some(message) =
                self.store
                    .take_queued(chat, &turn_id, &wire::timestamp(started_at))
            else {
                return;
            };
            if self.start_turn(ctx, chat, &turn_id, &message, started_at) {
                return;
            }
        }
    }

    /// Go `moveChat`: reorders a chat within its session. Moves to another
    /// session rely on chat/moved, which the protocol does not mark stable
    /// yet: they are refused as unsupported destinations, as it allows.
    pub(crate) fn move_chat(&self, p: MoveChatParams) -> Result<MoveChatResult, Error> {
        let Some(owner) = self.store.chat_session(&p.channel) else {
            return Err(errorf(
                ERROR_CODE_NOT_FOUND,
                format!("no chat {}", p.channel),
            ));
        };
        let dest = match &p.destination {
            ChatMoveDestination::Session(dest) if dest.session == owner => dest,
            _ => {
                return Err(invalid_params(
                    "this host moves chats within their session only",
                ))
            }
        };
        match self.store.reorder_chat(&p.channel, dest.after.as_ref()) {
            Ok(session) => Ok(MoveChatResult { session }),
            Err(Some(e)) => Err(invalid_params(e)),
            Err(None) => Err(invalid_params(HubError::ChannelNotFound.to_string())),
        }
    }
}
