//! Port of `pkg/ahphost/chats/state.go`: the session and chat channels on
//! the hub, and the store that reads and changes them.
//!
//! Go aliases channel state through pointers that only the hub lock
//! guards. The port keeps each state behind its own mutex, shared by `Arc`
//! (its pointer is the identity Go compares), and still touches it only
//! under the hub lock. A state lock is never held across a dispatch: the
//! dispatched action reduces, and may follow, on the same thread.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
};

use serde_json::Value;

use crate::ahphost::protocol::{Channel, Follower, Hub, HubError, ReduceOutcome, Tx};
use crate::ahphost::reduce::{apply_action_to_chat, apply_action_to_session};
use crate::ahphost::types::{
    ActionType, ChatPendingMessageRemovedAction, ChatState, ChatSummary, ChatTurnStartedAction,
    Message, PartialChatSummary, PartialSessionSummary, PendingMessageKind, ResponsePart,
    RootActiveSessionsChangedAction, SessionAddedParams, SessionChatAddedAction,
    SessionChatRemovedAction, SessionChatSummary, SessionChatUpdatedAction,
    SessionChatsReorderedAction, SessionDefaultChatChangedAction, SessionInputNeededRemovedAction,
    SessionInputNeededSetAction, SessionRemovedParams, SessionState, SessionStatus, SessionSummary,
    SessionSummaryChangedParams, SnapshotState, StateAction, Turn, ROOT_RESOURCE_URI, URI,
};

use super::inputneeded::{input_needed, input_needed_id};
use super::prompt::transcript_text;

pub(crate) const SESSION_SCHEME: &str = "ahp-session:";
pub(crate) const CHAT_SCHEME: &str = "ahp-chat:";

const SESSION_FLAGS: SessionStatus =
    SessionStatus(SessionStatus::IS_READ.0 | SessionStatus::IS_ARCHIVED.0);

/// Go `errDefaultChat`.
pub(crate) const ERR_DEFAULT_CHAT: &str = "the default chat lives as long as its session";

pub(crate) type SharedSession = Arc<Mutex<SessionState>>;
pub(crate) type SharedChat = Arc<Mutex<ChatState>>;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Go `sessionChannel`: a session. Its summary on the root channel follows
/// its state and its chats'.
pub(crate) struct SessionShared {
    pub(crate) uri: URI,
    pub(crate) state: SharedSession,
    created_at: String,
    /// dir is the native working directory of its agents.
    pub(crate) dir: String,
    /// published is the summary root subscribers last saw.
    published: Mutex<SessionSummary>,
    /// Go tells a never-listed session by its nil `Customizations`; a Rust
    /// `Vec` has no nil, so the first listing is recorded here.
    pub(crate) customizations_listed: AtomicBool,
}

pub(crate) struct SessionChannel(pub(crate) Arc<SessionShared>);

impl Channel for SessionChannel {
    fn snapshot(&self) -> SnapshotState {
        SnapshotState::SessionState(lock(&self.0.state).clone())
    }

    fn reduce(&self, action: &StateAction) -> ReduceOutcome {
        apply_action_to_session(&mut lock(&self.0.state), action)
    }

    fn follower(&self) -> Option<&dyn Follower> {
        Some(self)
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

impl Follower for SessionChannel {
    fn applied(&self, tx: &mut Tx<'_>, action: &StateAction) {
        match action {
            StateAction::SessionDefaultChatChanged(_) => self.0.sync_movable(tx),
            StateAction::SessionCustomizationsChanged(_) => {
                self.0.customizations_listed.store(true, Ordering::Release)
            }
            _ => {}
        }
        self.0.publish_summary(tx);
    }
}

/// Go `chatChannel`: a chat of a session. Its summary in the session's
/// catalog, and the input it waits for, follow its state.
pub(crate) struct ChatShared {
    pub(crate) state: SharedChat,
    pub(crate) session: Arc<SessionShared>,
    /// needed is the chat's open input published on its session, encoded,
    /// by ID.
    pub(crate) needed: Mutex<HashMap<String, Vec<u8>>>,
    /// before is the summary ahead of the action being applied.
    before: Mutex<ChatSummary>,
}

pub(crate) struct ChatChannel(pub(crate) Arc<ChatShared>);

impl Channel for ChatChannel {
    fn snapshot(&self) -> SnapshotState {
        SnapshotState::ChatState(lock(&self.0.state).clone())
    }

    fn reduce(&self, action: &StateAction) -> ReduceOutcome {
        let mut state = lock(&self.0.state);
        *lock(&self.0.before) = chat_summary_of(&state);
        apply_action_to_chat(&mut state, action)
    }

    fn follower(&self) -> Option<&dyn Follower> {
        Some(self)
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

impl Follower for ChatChannel {
    fn applied(&self, tx: &mut Tx<'_>, _action: &StateAction) {
        self.0.sync_summary(tx);
        self.0.sync_input_needed(tx);
        self.0.session.publish_summary(tx);
    }
}

pub(crate) fn session_of(tx: &Tx<'_>, uri: &URI) -> Option<Arc<SessionShared>> {
    let ch = tx.channel(uri)?;
    ch.as_any()?
        .downcast_ref::<SessionChannel>()
        .map(|s| s.0.clone())
}

pub(crate) fn chat_of(tx: &Tx<'_>, uri: &URI) -> Option<Arc<ChatShared>> {
    let ch = tx.channel(uri)?;
    ch.as_any()?
        .downcast_ref::<ChatChannel>()
        .map(|c| c.0.clone())
}

impl ChatShared {
    /// Go `syncSummary`: mirrors a chat's inlined summary fields into its
    /// session's catalog, as the protocol requires of producers.
    fn sync_summary(&self, tx: &mut Tx<'_>) {
        let before = lock(&self.before).clone();
        let (after, resource) = {
            let state = lock(&self.state);
            (chat_summary_of(&state), state.resource.clone())
        };
        let mut changes = PartialChatSummary::default();
        let mut changed = false;
        if after.status != before.status {
            changes.status = Some(after.status);
            changed = true;
        }
        if after.modified_at != before.modified_at {
            changes.modified_at = Some(after.modified_at.clone());
            changed = true;
        }
        if after.activity != before.activity && after.activity.is_some() {
            changes.activity = after.activity.clone();
            changed = true;
        }
        // A partial summary can neither clear activity nor carry movable:
        // republish the whole summary.
        if after.movable != before.movable
            || (before.activity.is_some() && after.activity.is_none())
        {
            tx.dispatch(
                self.session.uri.clone(),
                StateAction::SessionChatAdded(SessionChatAddedAction {
                    r#type: ActionType::SessionChatAdded,
                    summary: after,
                }),
            );
            return;
        }
        if !changed {
            return;
        }
        tx.dispatch(
            self.session.uri.clone(),
            StateAction::SessionChatUpdated(SessionChatUpdatedAction {
                r#type: ActionType::SessionChatUpdated,
                chat: resource,
                changes,
            }),
        );
    }

    /// Go `syncInputNeeded`: mirrors what a chat waits for from the user
    /// into its session's inputNeeded, so clients see it without
    /// subscribing to the chat.
    fn sync_input_needed(&self, tx: &mut Tx<'_>) {
        let requests = input_needed(&lock(&self.state));
        let mut next: HashMap<String, Vec<u8>> = HashMap::new();
        let mut order = Vec::new();
        for request in &requests {
            let Ok(raw) = serde_json::to_vec(request) else {
                continue;
            };
            let id = input_needed_id(request).unwrap_or_default();
            next.insert(id.clone(), raw);
            order.push((id, request.clone()));
        }
        let previous = std::mem::take(&mut *lock(&self.needed));
        for id in previous.keys() {
            if !next.contains_key(id) {
                tx.dispatch(
                    self.session.uri.clone(),
                    StateAction::SessionInputNeededRemoved(SessionInputNeededRemovedAction {
                        r#type: ActionType::SessionInputNeededRemoved,
                        id: id.clone(),
                    }),
                );
            }
        }
        for (id, request) in order {
            if previous.get(&id) == next.get(&id) {
                continue;
            }
            // Go decodes a copy: its reducer keeps mutating its own. The
            // port's request is already an owned clone.
            tx.dispatch(
                self.session.uri.clone(),
                StateAction::SessionInputNeededSet(SessionInputNeededSetAction {
                    r#type: ActionType::SessionInputNeededSet,
                    request,
                }),
            );
        }
        *lock(&self.needed) = next;
    }
}

impl SessionShared {
    /// Go `syncMovable`: makes every chat but the default movable, as the
    /// protocol requires of the default chat.
    fn sync_movable(&self, tx: &mut Tx<'_>) {
        let (entries, default_chat) = {
            let st = lock(&self.state);
            let entries: Vec<URI> = st.chats.iter().map(|c| c.resource.clone()).collect();
            (entries, st.default_chat.clone())
        };
        for resource in entries {
            let Some(c) = chat_of(tx, &resource) else {
                continue;
            };
            let movable = default_chat.as_ref() != Some(&resource);
            let current = lock(&c.state).movable;
            if current != Some(movable) {
                tx.dispatch(
                    resource.clone(),
                    StateAction::ChatMovableChanged(
                        crate::ahphost::types::ChatMovableChangedAction {
                            r#type: ActionType::ChatMovableChanged,
                            movable,
                        },
                    ),
                );
            }
        }
    }

    /// Go `publishSummary`: tells root subscribers which summary fields of
    /// the session changed since they last heard about it.
    fn publish_summary(&self, tx: &mut Tx<'_>) {
        let next = self.summary(tx);
        let prev = std::mem::replace(&mut *lock(&self.published), next.clone());

        let mut changes = PartialSessionSummary::default();
        let mut changed = false;
        if next.title != prev.title {
            changes.title = Some(next.title.clone());
            changed = true;
        }
        if next.status != prev.status {
            changes.status = Some(next.status);
            changed = true;
        }
        // Partial summaries omit empty fields, which clients take as
        // unchanged: clearing one takes an explicit value.
        let mut cleared = serde_json::Map::new();
        if prev.activity.is_some() && next.activity.is_none() {
            cleared.insert("activity".into(), Value::Null);
        }
        if prev.default_chat.is_some() && next.default_chat.is_none() {
            cleared.insert("defaultChat".into(), Value::Null);
        }
        if !prev.chats.is_empty() && next.chats.is_empty() {
            cleared.insert("chats".into(), Value::Array(Vec::new()));
        }
        if next.activity != prev.activity && next.activity.is_some() {
            changes.activity = next.activity.clone();
            changed = true;
        }
        if next.modified_at != prev.modified_at {
            changes.modified_at = Some(next.modified_at.clone());
            changed = true;
        }
        if next.default_chat != prev.default_chat && next.default_chat.is_some() {
            changes.default_chat = next.default_chat.clone();
            changed = true;
        }
        let same_chats = next.chats.len() == prev.chats.len()
            && next
                .chats
                .iter()
                .zip(&prev.chats)
                .all(|(a, b)| equal_session_chat(a, b));
        if !same_chats {
            changes.chats = next.chats.clone();
            changed = true;
        }
        if !changed && cleared.is_empty() {
            return;
        }
        tx.notify(
            &ROOT_RESOURCE_URI.to_string(),
            "root/sessionSummaryChanged",
            summary_changed(&self.uri, changes, cleared),
        );
    }

    /// Go `summary`: derives the session's summary. Its activity comes from
    /// the default chat, or the most recently modified one; InputNeeded and
    /// Error from any chat.
    pub(crate) fn summary(&self, tx: &Tx<'_>) -> SessionSummary {
        let st = lock(&self.state).clone();
        let mut summary = SessionSummary {
            provider: st.provider.clone(),
            title: st.title.clone(),
            status: st.status,
            activity: st.activity.clone(),
            working_directories: st.working_directories.clone(),
            resource: self.uri.clone(),
            created_at: self.created_at.clone(),
            modified_at: self.created_at.clone(),
            default_chat: st.default_chat.clone(),
            ..SessionSummary::default()
        };
        // lead gives the session its activity; a chat that waits for input
        // or failed takes over, as it gives the session its status.
        let mut lead: Option<ChatState> = None;
        let mut input_chat: Option<ChatState> = None;
        let mut error_chat: Option<ChatState> = None;
        for entry in &st.chats {
            let Some(c) = chat_of(tx, &entry.resource) else {
                continue;
            };
            let chat = lock(&c.state).clone();
            let status = chat.status;
            summary.chats.push(SessionChatSummary {
                resource: entry.resource.clone(),
                title: entry.title.clone(),
                origin: entry.origin.clone(),
                status: Some(status),
                ..SessionChatSummary::default()
            });
            if chat.modified_at > summary.modified_at {
                summary.modified_at = chat.modified_at.clone();
            }
            if input_chat.is_none() && status.has(SessionStatus::INPUT_NEEDED) {
                input_chat = Some(chat.clone());
            }
            if error_chat.is_none() && status.has(SessionStatus::ERROR) {
                error_chat = Some(chat.clone());
            }
            if lead
                .as_ref()
                .is_none_or(|l| chat.modified_at > l.modified_at)
            {
                lead = Some(chat);
            }
        }
        if let Some(def) = &st.default_chat {
            if let Some(c) = chat_of(tx, def) {
                lead = Some(lock(&c.state).clone());
            }
        }
        if let Some(mut lead) = lead {
            let mut activity = SessionStatus(lead.status.0 & !SESSION_FLAGS.0);
            if let Some(chat) = input_chat {
                lead = chat;
                activity = SessionStatus::INPUT_NEEDED;
            } else if let Some(chat) = error_chat {
                lead = chat;
                activity = SessionStatus::ERROR;
            }
            summary.status = SessionStatus((st.status.0 & SESSION_FLAGS.0) | activity.0);
            summary.activity = lead.activity.or(st.activity);
        }
        summary
    }
}

/// Go `summaryChanged`: the root/sessionSummaryChanged of changes, with the
/// cleared fields' explicit values.
fn summary_changed(
    session: &URI,
    changes: PartialSessionSummary,
    cleared: serde_json::Map<String, Value>,
) -> Value {
    let params = SessionSummaryChangedParams {
        channel: ROOT_RESOURCE_URI.to_string(),
        session: session.clone(),
        changes,
    };
    if cleared.is_empty() {
        return serde_json::to_value(&params).unwrap_or(Value::Null);
    }
    let mut fields = match serde_json::to_value(&params.changes) {
        Ok(Value::Object(fields)) => fields,
        _ => serde_json::Map::new(),
    };
    fields.extend(cleared);
    serde_json::json!({
        "channel": params.channel,
        "session": session,
        "changes": fields,
    })
}

/// Go `store`: the sessions' and chats' state on the hub.
#[derive(Clone)]
pub(crate) struct Store {
    pub(crate) hub: Arc<Hub>,
}

/// Go `sessionRef`: identifies one session — its URI may name another once
/// it is disposed of.
#[derive(Clone)]
pub(crate) struct SessionRef {
    pub(crate) uri: URI,
    pub(crate) state: SharedSession,
}

impl SessionRef {
    /// Go `sessionRef.session`: the session ref names, while it exists.
    pub(crate) fn session(&self, tx: &Tx<'_>) -> Option<Arc<SessionShared>> {
        session_of(tx, &self.uri).filter(|s| Arc::ptr_eq(&s.state, &self.state))
    }
}

fn root_uri() -> URI {
    ROOT_RESOURCE_URI.to_string()
}

impl Store {
    /// Go `addSession`: registers a new session and announces it on the
    /// root channel.
    pub(crate) fn add_session(
        &self,
        uri: &URI,
        state: SharedSession,
        created_at: String,
        dir: String,
    ) -> Result<(), HubError> {
        self.hub.r#do(|tx| {
            let s = Arc::new(SessionShared {
                uri: uri.clone(),
                state,
                created_at,
                dir,
                published: Mutex::new(SessionSummary::default()),
                customizations_listed: AtomicBool::new(false),
            });
            tx.add(uri.clone(), Arc::new(SessionChannel(s.clone())))?;
            let published = s.summary(tx);
            *lock(&s.published) = published.clone();
            tx.notify(
                &root_uri(),
                "root/sessionAdded",
                serde_json::to_value(SessionAddedParams {
                    channel: root_uri(),
                    summary: published,
                })
                .unwrap_or(Value::Null),
            );
            update_active_sessions(tx);
            Ok(())
        })
    }

    /// Go `removeSession`: drops a session and its chats, and returns the
    /// URIs of the chats.
    pub(crate) fn remove_session(&self, uri: &URI) -> Result<Vec<URI>, HubError> {
        self.hub.r#do(|tx| {
            let s = session_of(tx, uri).ok_or(HubError::ChannelNotFound)?;
            let chats: Vec<URI> = lock(&s.state)
                .chats
                .iter()
                .map(|c| c.resource.clone())
                .collect();
            for c in &chats {
                tx.remove(c);
            }
            tx.remove(uri);
            tx.notify(
                &root_uri(),
                "root/sessionRemoved",
                serde_json::to_value(SessionRemovedParams {
                    channel: root_uri(),
                    session: uri.clone(),
                })
                .unwrap_or(Value::Null),
            );
            update_active_sessions(tx);
            Ok(chats)
        })
    }

    /// Go `dispatchOn`: dispatches action on the session ref names, while
    /// it exists.
    pub(crate) fn dispatch_on(&self, owner: &SessionRef, action: StateAction) {
        self.hub.r#do(|tx| {
            if owner.session(tx).is_some() {
                tx.dispatch(owner.uri.clone(), action);
            }
        });
    }

    /// Go `addChat`: registers a chat and adds it to its session's catalog.
    pub(crate) fn add_chat(
        &self,
        owner: &SessionRef,
        state: SharedChat,
        make_default: bool,
    ) -> Result<(), HubError> {
        self.hub.r#do(|tx| {
            let s = owner.session(tx).ok_or(HubError::ChannelNotFound)?;
            let (resource, summary) = {
                let mut st = lock(&state);
                st.movable = Some(!make_default);
                (st.resource.clone(), chat_summary_of(&st))
            };
            tx.add(
                resource.clone(),
                Arc::new(ChatChannel(Arc::new(ChatShared {
                    state,
                    session: s,
                    needed: Mutex::new(HashMap::new()),
                    before: Mutex::new(ChatSummary::default()),
                }))),
            )?;
            tx.dispatch(
                owner.uri.clone(),
                StateAction::SessionChatAdded(SessionChatAddedAction {
                    r#type: ActionType::SessionChatAdded,
                    summary,
                }),
            );
            if make_default {
                tx.dispatch(
                    owner.uri.clone(),
                    StateAction::SessionDefaultChatChanged(SessionDefaultChatChangedAction {
                        r#type: ActionType::SessionDefaultChatChanged,
                        default_chat: Some(resource),
                    }),
                );
            }
            Ok(())
        })
    }

    /// Go `removeChat`: drops a chat from its session, unless it is the
    /// default chat. `Err(None)` is Go's `ErrChannelNotFound`.
    pub(crate) fn remove_chat(&self, uri: &URI) -> Result<(), Option<&'static str>> {
        self.hub.r#do(|tx| {
            let c = chat_of(tx, uri).ok_or(None)?;
            if lock(&c.session.state).default_chat.as_ref() == Some(uri) {
                return Err(Some(ERR_DEFAULT_CHAT));
            }
            let needed: Vec<String> = lock(&c.needed).keys().cloned().collect();
            for id in needed {
                tx.dispatch(
                    c.session.uri.clone(),
                    StateAction::SessionInputNeededRemoved(SessionInputNeededRemovedAction {
                        r#type: ActionType::SessionInputNeededRemoved,
                        id,
                    }),
                );
            }
            tx.dispatch(
                c.session.uri.clone(),
                StateAction::SessionChatRemoved(SessionChatRemovedAction {
                    r#type: ActionType::SessionChatRemoved,
                    chat: uri.clone(),
                }),
            );
            tx.remove(uri);
            Ok(())
        })
    }

    /// Go `removeActiveClient`: takes a client out of every session it is
    /// active in, and returns those sessions.
    pub(crate) fn remove_active_client(&self, client_id: &str) -> Vec<URI> {
        self.hub.r#do(|tx| {
            let mut left = Vec::new();
            for (uri, ch) in tx.channels() {
                let Some(s) = ch.as_any().and_then(|a| a.downcast_ref::<SessionChannel>()) else {
                    continue;
                };
                let active = lock(&s.0.state)
                    .active_clients
                    .iter()
                    .any(|c| c.client_id == client_id);
                if !active {
                    continue;
                }
                tx.dispatch(
                    uri.clone(),
                    StateAction::SessionActiveClientRemoved(
                        crate::ahphost::types::SessionActiveClientRemovedAction {
                            r#type: ActionType::SessionActiveClientRemoved,
                            client_id: client_id.to_string(),
                        },
                    ),
                );
                left.push(uri);
            }
            left
        })
    }

    /// Go `sessionState`: runs read with the state of a session.
    pub(crate) fn session_state(
        &self,
        uri: &URI,
        read: impl FnOnce(&SharedSession, &SessionState),
    ) -> bool {
        self.hub.r#do(|tx| match session_of(tx, uri) {
            Some(s) => {
                let state = lock(&s.state).clone();
                read(&s.state, &state);
                true
            }
            None => false,
        })
    }

    /// Go `sessionDir`: the working directory of a session.
    pub(crate) fn session_dir(&self, uri: &URI) -> Option<String> {
        self.hub
            .r#do(|tx| session_of(tx, uri).map(|s| s.dir.clone()))
    }

    /// Go `listSessions`.
    pub(crate) fn list_sessions(&self) -> Vec<SessionSummary> {
        let mut items: Vec<SessionSummary> = self.hub.r#do(|tx| {
            tx.channels()
                .into_iter()
                .filter_map(|(_, ch)| {
                    ch.as_any()
                        .and_then(|a| a.downcast_ref::<SessionChannel>())
                        .map(|s| s.0.summary(tx))
                })
                .collect()
        });
        items.sort_by(|a, b| {
            b.modified_at
                .cmp(&a.modified_at)
                .then_with(|| a.resource.cmp(&b.resource))
        });
        items
    }

    /// Go `reorderChat`: moves a movable chat of a session right after
    /// another, or first. `Err(None)` is Go's `ErrChannelNotFound`.
    pub(crate) fn reorder_chat(
        &self,
        chat: &URI,
        after: Option<&URI>,
    ) -> Result<URI, Option<&'static str>> {
        self.hub.r#do(|tx| {
            let c = chat_of(tx, chat).ok_or(None)?;
            if lock(&c.state).movable != Some(true) {
                return Err(Some("the chat is not movable"));
            }
            let mut order: Vec<URI> = lock(&c.session.state)
                .chats
                .iter()
                .filter(|e| &e.resource != chat)
                .map(|e| e.resource.clone())
                .collect();
            let mut at = 0;
            if let Some(after) = after {
                if after == chat {
                    return Err(Some("a chat cannot follow itself"));
                }
                let Some(i) = order.iter().position(|u| u == after) else {
                    return Err(Some("the anchor is not a chat of this session"));
                };
                at = i + 1;
            }
            order.insert(at, chat.clone());
            tx.dispatch(
                c.session.uri.clone(),
                StateAction::SessionChatsReordered(SessionChatsReorderedAction {
                    r#type: ActionType::SessionChatsReordered,
                    chats: order,
                }),
            );
            Ok(c.session.uri.clone())
        })
    }

    /// Go `chatSession`: the session that owns a chat.
    pub(crate) fn chat_session(&self, chat: &URI) -> Option<URI> {
        self.hub
            .r#do(|tx| chat_of(tx, chat).map(|c| c.session.uri.clone()))
    }

    /// Go `turnsThrough`: copies a chat's completed turns up to and
    /// including turnID, and reports whether turnID is one of them.
    pub(crate) fn turns_through(&self, chat: &URI, turn_id: &str) -> Option<Vec<Turn>> {
        self.hub.r#do(|tx| {
            let c = chat_of(tx, chat)?;
            let state = lock(&c.state);
            let i = state.turns.iter().position(|t| t.id == turn_id)?;
            Some(state.turns[..=i].to_vec())
        })
    }

    /// Go `activeReply`: the text a chat's running turn turnID has replied
    /// so far.
    pub(crate) fn active_reply(&self, chat: &URI, turn_id: &str) -> String {
        self.hub.r#do(|tx| {
            let Some(c) = chat_of(tx, chat) else {
                return String::new();
            };
            let state = lock(&c.state);
            let Some(active) = state.active_turn.as_ref().filter(|t| t.id == turn_id) else {
                return String::new();
            };
            active
                .response_parts
                .iter()
                .filter_map(|p| match p {
                    ResponsePart::Markdown(md) => Some(md.content.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    /// Go `takeQueued`: starts a turn with the oldest queued message of an
    /// idle chat, as the protocol asks — the message leaves the queue, then
    /// the turn starts.
    pub(crate) fn take_queued(
        &self,
        chat: &URI,
        turn_id: &str,
        started_at: &str,
    ) -> Option<Message> {
        self.hub.r#do(|tx| {
            let c = chat_of(tx, chat)?;
            let (id, message) = {
                let state = lock(&c.state);
                if state.active_turn.is_some() {
                    return None;
                }
                let m = state
                    .queued_messages
                    .iter()
                    .find(|m| m.kind.is_none() || m.kind == Some(PendingMessageKind::Queued))?;
                (m.id.clone(), m.message.clone())
            };
            tx.dispatch(
                chat.clone(),
                StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
                    r#type: ActionType::ChatPendingMessageRemoved,
                    kind: PendingMessageKind::Queued,
                    id: id.clone(),
                }),
            );
            tx.dispatch(
                chat.clone(),
                StateAction::ChatTurnStarted(ChatTurnStartedAction {
                    r#type: ActionType::ChatTurnStarted,
                    turn_id: turn_id.to_string(),
                    started_at: started_at.to_string(),
                    message: message.clone(),
                    queued_message_id: Some(id),
                    ..ChatTurnStartedAction::default()
                }),
            );
            Some(message)
        })
    }

    /// Go `transcript`: renders a chat's completed turns through endTurn,
    /// or through its latest completed turn.
    pub(crate) fn transcript(&self, chat: &URI, end_turn: Option<&str>) -> Result<String, String> {
        self.hub.r#do(|tx| {
            let c = chat_of(tx, chat).ok_or_else(|| format!("no chat {chat}"))?;
            let state = lock(&c.state);
            let mut turns: &[Turn] = &state.turns;
            if let Some(end) = end_turn {
                let i = turns
                    .iter()
                    .position(|t| t.id == end)
                    .ok_or_else(|| format!("no completed turn {end}"))?;
                turns = &turns[..=i];
            }
            Ok(transcript_text(turns))
        })
    }
}

fn update_active_sessions(tx: &mut Tx<'_>) {
    let n = tx
        .channels()
        .iter()
        .filter(|(_, ch)| {
            ch.as_any()
                .is_some_and(|a| a.downcast_ref::<SessionChannel>().is_some())
        })
        .count() as i64;
    tx.dispatch(
        root_uri(),
        StateAction::RootActiveSessionsChanged(RootActiveSessionsChangedAction {
            r#type: ActionType::RootActiveSessionsChanged,
            active_sessions: n,
        }),
    );
}

/// Go `chatSummaryOf`.
pub(crate) fn chat_summary_of(c: &ChatState) -> ChatSummary {
    ChatSummary {
        resource: c.resource.clone(),
        title: c.title.clone(),
        status: c.status,
        activity: c.activity.clone(),
        modified_at: c.modified_at.clone(),
        origin: c.origin.clone(),
        provider: c.provider.clone(),
        working_directories: c.working_directories.clone(),
        movable: c.movable,
        ..ChatSummary::default()
    }
}

/// Go `equalSessionChat`.
fn equal_session_chat(a: &SessionChatSummary, b: &SessionChatSummary) -> bool {
    a.resource == b.resource && a.title == b.title && a.status == b.status
}
