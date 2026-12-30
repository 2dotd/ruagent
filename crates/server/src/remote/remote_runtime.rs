//! Port of docker-agent `pkg/runtime/remote/remote_runtime.go`: the
//! [`Runtime`] implementation backed by a [`Backend`] (HTTP `Client` or a
//! test stub).
//!
//! Deviations from the Go source (frozen-surface constraints):
//! - Go's optional `remoteEventClient` / `versionedTitleClient` interface
//!   assertions become required [`Backend`] methods (see
//!   [`Backend::get_session_snapshot`]); the "backend without cursor
//!   support" degradation path is unreachable.
//! - OAuth elicitation tracking reads the request's `meta`/`session_id`
//!   through [`Backend::elicitation_meta`]: the Rust
//!   `Event::ElicitationRequest` carries neither, so the HTTP client keeps
//!   them from the wire JSON.
//! - `pendingSessionMessages` skips superseded stream-retry attempts in Go
//!   (`session.StreamRetryHistory.Skip`); the Rust chat message has no
//!   `retry_of`, so every user/assistant row is submitted (same shape as
//!   the session-mod ledger note).
//! - The write-only `team.Team` field is dropped (no reader in Go either).
//! - `AgentDetails` carries no `Commands` (Rust
//!   structs); `AgentInfo`'s frozen constructor needs a context limit the
//!   Go remote event does not carry — `0` is passed.
//! - The sync `Runtime` methods that hit the backend bridge through
//!   `block_in_place` (Go makes blocking calls natively); they require a
//!   multi-thread runtime. `resume` spawns instead of blocking (Go logs and
//!   returns `()` either way).
//! - `resume`'s `Context` is dropped by the `session::Store` seam; the
//!   remote store uses `Context::background()`.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use ruagent_config::latest::AgentConfig;
use ruagent_core::chat::MessageRole;
use ruagent_core::tools::Tool;
use ruagent_core::Context;
use ruagent_core::Result as CoreResult;
use ruagent_runtime::runtime::event::{AgentContext, AgentDetails};
use ruagent_runtime::runtime::mcp::PromptInfo;
use ruagent_runtime::runtime::modelcatalog::ModelChoice;
use ruagent_runtime::runtime::{
    CurrentAgentInfo, ElicitationAction, Event, EventSink, QueuedMessage, ResumeRequest, ResumeType,
};
use ruagent_runtime::session::store::{self, Store};
use ruagent_runtime::session::title::TitleChange;
use ruagent_runtime::session::{
    Error as SessionError, Item, Message as SessionMessage, Session, SharedSession, Termination,
    TitleOrder, TitleSource, TitleState,
};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, warn};

use super::client::{
    error_event, wait_event_stream_retry, SessionEventHttpError, INCOMPLETE_STREAM_ERROR,
    SESSION_EVENT_GAP_ERROR,
};
use super::Backend;
use crate::api::{
    Message, SessionSnapshotResponse, TitleSource as ApiTitleSource, UpdateSessionTitleResponse,
};

/// Go retention limits (remote_runtime.go:106).
const REMOTE_HISTORY_MAX_MESSAGES: usize = 4096;
const REMOTE_HISTORY_MAX_BYTES: usize = 8 << 20;
const REMOTE_HISTORY_MAX_ELICITATIONS: usize = 4096;

const RETENTION_LIMIT_ERROR: &str = "remote recovery history exceeded its retention limit";

// ---------------------------------------------------------------------------
// remoteMessageHistory
// ---------------------------------------------------------------------------

/// Go `chat.VisibleAssistantContent` (visible_content.go): preserves the
/// live stream's XML tool-call suppression.
fn visible_assistant_content(content: &str) -> &str {
    content
        .split_once("<tool_call>")
        .map_or(content, |(visible, _)| visible)
}

/// Go `recoverableAssistantText`.
fn recoverable_assistant_text(msg: &SessionMessage) -> bool {
    !msg.implicit
        && msg.message.role == MessageRole::Assistant
        && !visible_assistant_content(&msg.message.content).is_empty()
        && msg.message.tool_calls.is_empty()
        && msg.message.function_call.is_none()
}

/// The mutable part of [`RemoteMessageHistory`] (Go's fields under `h.mu`).
#[derive(Default)]
struct HistoryState {
    content: HashMap<String, String>,
    sessions: HashMap<String, String>,
    complete: HashSet<String>,
    elicitations: HashSet<String>,
    stream_depth: HashMap<String, usize>,
    unidentified: bool,
    retention_err: Option<&'static str>,
    bytes: usize,
}

/// Go `remoteMessageHistory`: snapshots flatten sub-sessions; recovery
/// exposes only plain assistant text.
#[derive(Default)]
struct RemoteMessageHistory {
    state: Mutex<HistoryState>,
}

/// Go `limit`: eviction cannot turn old answers into new answers: disable
/// recovery on overflow.
fn limit(state: &mut HistoryState) {
    if state.retention_err.is_none()
        && state.content.len() + state.complete.len() <= REMOTE_HISTORY_MAX_MESSAGES
        && state.bytes <= REMOTE_HISTORY_MAX_BYTES
        && state.elicitations.len() <= REMOTE_HISTORY_MAX_ELICITATIONS
        && state.stream_depth.len() <= REMOTE_HISTORY_MAX_MESSAGES
    {
        return;
    }
    if state.retention_err.is_none() {
        state.retention_err = Some(RETENTION_LIMIT_ERROR);
    }
    state.content.clear();
    state.sessions.clear();
    state.stream_depth.clear();
    state.bytes = 0;
}

impl RemoteMessageHistory {
    /// Go `newRemoteMessageHistory`.
    fn new(messages: Vec<SessionMessage>) -> Self {
        let history = Self::default();
        history.seed(messages);
        history
    }

    /// The snapshot-replacement path (`subscription.history =
    /// newRemoteMessageHistory(snapshot.Messages)` in Go) resets the state
    /// and re-seeds it.
    fn reseed(&self, messages: Vec<SessionMessage>) {
        *self.state.lock().unwrap() = HistoryState::default();
        self.seed(messages);
    }

    fn seed(&self, messages: Vec<SessionMessage>) {
        for msg in messages {
            if !recoverable_assistant_text(&msg) {
                continue;
            }
            let mut state = self.state.lock().unwrap();
            if msg.message.message_id.is_empty() {
                state.unidentified = true;
            } else {
                state.complete.insert(msg.message.message_id.clone());
            }
            limit(&mut state);
            if state.retention_err.is_some() {
                break;
            }
        }
    }

    /// Go `deliver`.
    fn deliver<F: FnMut(Event) -> bool>(&self, event: Event, mut send: F) -> bool {
        let mut state = self.state.lock().unwrap();
        let (is_elicitation, elicitation_id) = match &event {
            Event::ElicitationRequest { elicitation_id, .. } => (true, elicitation_id.clone()),
            _ => (false, String::new()),
        };
        if is_elicitation
            && !elicitation_id.is_empty()
            && state.elicitations.contains(&elicitation_id)
        {
            return true;
        }
        if is_elicitation
            && !elicitation_id.is_empty()
            && state.elicitations.len() >= REMOTE_HISTORY_MAX_ELICITATIONS
        {
            send(error_event(
                "remote elicitation history exceeded its retention limit; interaction was not delivered",
            ));
            return false;
        }
        let choice = match &event {
            Event::AgentChoice {
                content,
                session_id,
                message_id,
                ..
            } => Some((content.clone(), session_id.clone(), message_id.clone())),
            _ => None,
        };
        if let Some((_, _, message_id)) = &choice {
            if !message_id.is_empty() && state.complete.contains(message_id) {
                return true; // already restored from a snapshot
            }
        }
        // Capture the stream boundary before `send` consumes the event.
        let stream_boundary = match &event {
            Event::StreamStarted { session_id, .. } => Some((true, session_id.clone())),
            Event::StreamStopped { session_id, .. } => Some((false, session_id.clone())),
            _ => None,
        };
        if !send(event) {
            return false;
        }
        if is_elicitation && !elicitation_id.is_empty() {
            state.elicitations.insert(elicitation_id);
        }
        if let Some((true, session_id)) = &stream_boundary {
            if state.retention_err.is_none() {
                let depth = state.stream_depth.get(session_id).copied().unwrap_or(0);
                if depth < REMOTE_HISTORY_MAX_MESSAGES {
                    state.stream_depth.insert(session_id.clone(), depth + 1);
                } else {
                    state.retention_err = Some(RETENTION_LIMIT_ERROR);
                }
            }
        }
        if let Some((false, session_id)) = stream_boundary {
            let depth = state.stream_depth.get(&session_id).copied().unwrap_or(0);
            if depth > 1 {
                state.stream_depth.insert(session_id.clone(), depth - 1);
                return true;
            }
            state.stream_depth.remove(&session_id);
            // Go deletes scoped entries while ranging the content map; the
            // iteration order is irrelevant (each match is dropped).
            let matching: Vec<String> = state
                .content
                .keys()
                .filter(|id| {
                    let scope = state.sessions.get(*id).map(String::as_str).unwrap_or("");
                    scope.is_empty() || scope == session_id
                })
                .cloned()
                .collect();
            for id in matching {
                if let Some(content) = state.content.remove(&id) {
                    if !visible_assistant_content(&content).is_empty() {
                        state.complete.insert(id.clone());
                    }
                    state.bytes -= content.len();
                }
                state.sessions.remove(&id);
            }
        }
        if choice.is_some() && state.retention_err.is_none() {
            if let Some((content, session_id, message_id)) = choice {
                if message_id.is_empty() {
                    state.unidentified = true;
                } else {
                    state
                        .content
                        .entry(message_id.clone())
                        .or_default()
                        .push_str(&content);
                    state.bytes += content.len();
                    state.sessions.insert(message_id, session_id);
                }
            }
        }
        limit(&mut state);
        true
    }

    /// Go `reconcile`.
    fn reconcile<F: FnMut(Event) -> bool>(
        &self,
        snapshot: &SessionSnapshotResponse,
        mut send: F,
    ) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if let Some(err) = state.retention_err {
            return Err(anyhow!(err));
        }
        if state.unidentified {
            return Err(anyhow!(
                "cannot safely reconcile assistant messages without message IDs"
            ));
        }
        // Validate the whole snapshot before emitting any append-only deltas.
        let messages = snapshot.messages.clone().unwrap_or_default();
        let mut seen: HashSet<String> = HashSet::new();
        let mut retained = state.content.len() + state.complete.len();
        for msg in &messages {
            if !recoverable_assistant_text(msg) {
                continue;
            }
            let id = msg.message.message_id.clone();
            let delivered = state
                .content
                .get(&id)
                .map(|content| visible_assistant_content(content).to_string())
                .unwrap_or_default();
            let full = visible_assistant_content(&msg.message.content);
            if id.is_empty()
                || seen.contains(&id)
                || (!state.complete.contains(&id) && !full.starts_with(&delivered))
            {
                return Err(anyhow!(
                    "cannot safely reconcile changed or ambiguous assistant messages"
                ));
            }
            if !state.complete.contains(&id) && !state.content.contains_key(&id) {
                retained += 1;
            }
            if retained > REMOTE_HISTORY_MAX_MESSAGES || seen.len() >= REMOTE_HISTORY_MAX_MESSAGES {
                return Err(anyhow!(RETENTION_LIMIT_ERROR));
            }
            seen.insert(id);
        }
        for msg in &messages {
            if !recoverable_assistant_text(msg) {
                continue;
            }
            let id = msg.message.message_id.clone();
            if state.complete.contains(&id) {
                continue;
            }
            let delivered = match state.content.get(&id) {
                Some(content) => {
                    let text = visible_assistant_content(content).to_string();
                    state.bytes -= content.len();
                    text
                }
                None => String::new(),
            };
            let full = visible_assistant_content(&msg.message.content);
            // Go's strings.TrimPrefix returns the input when the prefix is
            // absent; the validation pass guarantees it is present.
            let suffix = full.strip_prefix(&delivered).unwrap_or(full);
            if !suffix.is_empty() {
                let scoped = state.sessions.get(&id).cloned().unwrap_or_default();
                let session_id = if scoped.is_empty() {
                    snapshot.id.clone()
                } else {
                    scoped
                };
                send(Event::agent_choice(
                    &msg.agent_name,
                    &session_id,
                    suffix,
                    &id,
                ));
            }
            state.content.remove(&id);
            state.sessions.remove(&id);
            state.complete.insert(id);
        }
        state.stream_depth.clear();
        limit(&mut state);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// Go `Runtime.submitted` + `sessionID` under `stateMu`.
struct RuntimeState {
    session_id: String,
    submitted: HashMap<String, usize>,
    /// Go `pendingOAuthElicitations`, keyed by elicitation ID.
    pending_oauth: HashMap<String, PendingOAuth>,
}

/// Go's tracked `*ElicitationRequestEvent` of an `oauth_flow` request: the
/// fields `handleOAuthElicitation` and the recovery sweep read.
#[derive(Debug, Clone)]
struct PendingOAuth {
    elicitation_id: String,
    session_id: String,
    meta: Map<String, Value>,
}

/// Go's `backgroundMu`-guarded trio: handler, subscription, closed.
struct BackgroundState {
    handler: Option<Arc<dyn Fn(Event) + Send + Sync>>,
    subscription: Option<Arc<RemoteEventSubscription>>,
    closed: bool,
}

/// Go `remoteEventSubscription`.
struct RemoteEventSubscription {
    cancel: CancellationToken,
    session_id: String,
    history: RemoteMessageHistory,
}

/// Go `Runtime`'s state, shared with the spawned run/background tasks.
struct Inner {
    client: Arc<dyn Backend>,
    agent_filename: String,
    current_agent: Mutex<String>,
    state: Mutex<RuntimeState>,
    pending_model_override: Mutex<String>,
    resolved_default: Mutex<String>,
    title_orders: Mutex<HashMap<String, TitleOrder>>,
    /// Go `reconcileMu` (RWMutex): the run stream holds the read lock, the
    /// gap reconciler needs the write lock.
    reconcile: RwLock<()>,
    background_init: tokio::sync::Mutex<()>,
    background: Mutex<BackgroundState>,
    /// Go `oauthMu`: serializes elicitation responses, including the
    /// browser flow, so concurrent accepts cannot authorize one request
    /// twice.
    oauth: tokio::sync::Mutex<()>,
}

/// Go `Runtime`: implements [`ruagent_runtime::runtime::Runtime`] using a
/// remote [`Backend`]. It works with any client that implements the
/// backend interface, including the HTTP `Client`.
pub struct RemoteRuntime {
    inner: Arc<Inner>,
}

impl RemoteRuntime {
    /// Go `NewRuntime`. Go rejects a nil client; an `Arc` always holds one,
    /// so the error path is unreachable (deviation).
    pub fn new(client: Arc<dyn Backend>) -> Self {
        Self {
            inner: Arc::new(Inner {
                client,
                // Go's NewRuntime default.
                agent_filename: "agent.yaml".to_string(),
                current_agent: Mutex::new(String::new()),
                state: Mutex::new(RuntimeState {
                    session_id: String::new(),
                    submitted: HashMap::new(),
                    pending_oauth: HashMap::new(),
                }),
                pending_model_override: Mutex::new(String::new()),
                resolved_default: Mutex::new(String::new()),
                title_orders: Mutex::new(HashMap::new()),
                reconcile: RwLock::new(()),
                background_init: tokio::sync::Mutex::new(()),
                background: Mutex::new(BackgroundState {
                    handler: None,
                    subscription: None,
                    closed: false,
                }),
                oauth: tokio::sync::Mutex::new(()),
            }),
        }
    }

    /// Go `WithRemoteCurrentAgent`.
    pub fn with_current_agent(self, agent_name: &str) -> Self {
        *self.inner.current_agent.lock().unwrap() = agent_name.to_string();
        self
    }

    /// Go `WithRemoteAgentFilename`.
    pub fn with_agent_filename(mut self, filename: &str) -> Self {
        // Options run at construction, before the runtime is shared, so the
        // Arc is still uniquely owned.
        Arc::get_mut(&mut self.inner)
            .expect("options must be applied before the runtime is shared")
            .agent_filename = filename.to_string();
        self
    }

    fn require_session_id(&self) -> Result<String> {
        let id = self.inner.active_session_id();
        if id.is_empty() {
            return Err(anyhow!("no active session"));
        }
        Ok(id)
    }

    /// Go `GetSnapshots`: the active session's snapshot list.
    pub async fn get_snapshots(
        &self,
        ctx: &Context,
    ) -> Result<Vec<serde_json::Map<String, serde_json::Value>>> {
        let id = self.require_session_id()?;
        self.inner.client.get_session_snapshots(ctx, &id).await
    }

    /// Go `Undo`: reverts the active session to its previous snapshot.
    pub async fn undo(&self, ctx: &Context) -> Result<()> {
        let id = self.require_session_id()?;
        self.inner.client.undo_session(ctx, &id).await
    }

    /// Go `Reset`: resets the active session.
    pub async fn reset(&self, ctx: &Context) -> Result<()> {
        let id = self.require_session_id()?;
        self.inner.client.reset_session(ctx, &id).await
    }

    /// Go `AddMessageToSession`.
    pub async fn add_message_to_session(&self, ctx: &Context, msg: &SessionMessage) -> Result<()> {
        let id = self.require_session_id()?;
        self.inner.client.add_message(ctx, &id, msg).await
    }

    /// Go `UpdateSessionMessage`.
    pub async fn update_session_message(
        &self,
        ctx: &Context,
        msg_id: &str,
        msg: &SessionMessage,
    ) -> Result<()> {
        let id = self.require_session_id()?;
        self.inner
            .client
            .update_message(ctx, &id, msg_id, msg)
            .await
    }

    /// Go `AddSessionSummary`.
    pub async fn add_session_summary(&self, ctx: &Context, item: Item) -> Result<()> {
        let id = self.require_session_id()?;
        self.inner.client.add_summary(ctx, &id, item).await
    }

    /// Go's contract test seeds the unexported `sessionID` field directly
    /// (remote_contract_test.go:174); this exposes the same seam.
    #[cfg(test)]
    pub(crate) fn seed_session_id(&self, session_id: &str) {
        self.inner.state.lock().unwrap().session_id = session_id.to_string();
    }

    /// Go's contract test reads the unexported `currentAgent` field
    /// directly (remote_contract_test.go:199); this exposes the same seam.
    #[cfg(test)]
    pub(crate) fn current_agent(&self) -> String {
        self.inner.current_agent.lock().unwrap().clone()
    }
}

impl Inner {
    /// Go's sync `Runtime` methods make blocking backend calls; the frozen
    /// Rust trait keeps them sync, so the future runs on a worker thread
    /// via `block_in_place` (precedent: cli `run_listen.rs`
    /// `bridge_recall_handler`). Requires a multi-thread runtime: the CLI
    /// runner and the server build one; App's current-thread host does not
    /// run remote runtimes.
    fn block_on<T>(&self, future: impl Future<Output = T> + Send) -> T {
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(future))
    }

    fn active_session_id(&self) -> String {
        self.state.lock().unwrap().session_id.clone()
    }

    /// Go `trackOAuthElicitation`: keeps `oauth_flow` requests so their
    /// accept runs the browser flow here.
    fn track_oauth_elicitation(&self, event: &Event) {
        let Event::ElicitationRequest { elicitation_id, .. } = event else {
            return;
        };
        if elicitation_id.is_empty() {
            return;
        }
        let Some(wire) = self.client.elicitation_meta(elicitation_id) else {
            return;
        };
        if wire.meta.get("docker-agent/type").and_then(Value::as_str) != Some("oauth_flow") {
            return;
        }
        let mut state = self.state.lock().unwrap();
        if !state.pending_oauth.contains_key(elicitation_id)
            && state.pending_oauth.len() < REMOTE_HISTORY_MAX_ELICITATIONS
        {
            state.pending_oauth.insert(
                elicitation_id.clone(),
                PendingOAuth {
                    elicitation_id: elicitation_id.clone(),
                    session_id: wire.session_id,
                    meta: wire.meta,
                },
            );
        }
    }

    /// Go `ResumeElicitation`: answers a request, running OAuth only for its
    /// explicit ID.
    async fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Map<String, Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        let _serialized = self.oauth.lock().await;
        let id = elicitation_id.unwrap_or_default();
        let (session_id, pending, ambiguous) = {
            let state = self.state.lock().unwrap();
            (
                state.session_id.clone(),
                state.pending_oauth.get(id).cloned(),
                id.is_empty() && !state.pending_oauth.is_empty(),
            )
        };
        if ambiguous {
            return Err(anyhow!(
                "OAuth elicitation requires an explicit elicitation ID"
            ));
        }
        if let Some(pending) = pending {
            let result = if action == ElicitationAction::Accept {
                // handle_oauth_elicitation sends the token response itself.
                Some(
                    self.handle_oauth_elicitation(ctx, &session_id, &pending)
                        .await,
                )
            } else {
                None
            };
            self.state.lock().unwrap().pending_oauth.remove(id);
            if let Some(result) = result {
                return result;
            }
        }
        self.client
            .resume_elicitation(ctx, &session_id, action, content, elicitation_id)
            .await
    }

    /// Declines the request after a failed OAuth step (Go ignores the
    /// decline's own error).
    async fn decline_oauth(&self, ctx: &Context, session_id: &str, req: &PendingOAuth) {
        let _ = self
            .client
            .resume_elicitation(
                ctx,
                session_id,
                ElicitationAction::Decline,
                Map::new(),
                Some(&req.elicitation_id),
            )
            .await;
    }

    /// Go `handleOAuthElicitation`: runs the authorization-code flow in the
    /// local browser and sends the token to the server.
    async fn handle_oauth_elicitation(
        &self,
        ctx: &Context,
        session_id: &str,
        req: &PendingOAuth,
    ) -> Result<()> {
        use ruagent_mcp::oauthflow::{self, server as callback};

        debug!(server_url = ?req.meta.get("docker-agent/server_url"), "Handling OAuth elicitation request");

        let Some(server_url) = req
            .meta
            .get("docker-agent/server_url")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            let err = anyhow!("server_url missing from elicitation metadata");
            error!(error = %err, "Failed to extract server_url");
            self.decline_oauth(ctx, session_id, req).await;
            return Err(err);
        };
        let Some(Value::Object(auth_server_metadata)) = req.meta.get("auth_server_metadata") else {
            let err = anyhow!("auth_server_metadata missing from elicitation metadata");
            error!(error = %err, "Failed to extract auth_server_metadata");
            self.decline_oauth(ctx, session_id, req).await;
            return Err(err);
        };
        let auth_metadata: oauthflow::AuthorizationServerMetadata =
            match serde_json::from_value(Value::Object(auth_server_metadata.clone())) {
                Ok(m) => m,
                Err(e) => {
                    error!(error = %e, "Failed to unmarshal auth_server_metadata");
                    self.decline_oauth(ctx, session_id, req).await;
                    return Err(anyhow!("failed to unmarshal auth_server_metadata: {e}"));
                }
            };

        let resource_indicator = req
            .meta
            .get("resource_metadata")
            .and_then(|m| m.get("resource"))
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
            .map(str::to_string)
            .unwrap_or(server_url);

        debug!(issuer = %auth_metadata.issuer, "Authorization server metadata extracted");

        let oauth_ctx = ctx.child();
        let deadline = {
            let token = oauth_ctx.cancel.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5 * 60)) => token.cancel(),
                    _ = token.cancelled() => {}
                }
            })
        };

        /// What the prepare step resolves for the token exchange.
        #[derive(Default)]
        struct Prepared {
            redirect_uri: String,
            client_id: String,
            client_secret: String,
            auth_method: String,
            verifier: String,
            state: String,
            done: bool,
        }
        let prepared = Arc::new(Mutex::new(Prepared::default()));
        let prepare: callback::PrepareAuthorization = {
            let prepared = Arc::clone(&prepared);
            let auth_metadata = auth_metadata.clone();
            let resource_indicator = resource_indicator.clone();
            Arc::new(move |_ctx: Context, address: callback::CallbackAddress| {
                let prepared = Arc::clone(&prepared);
                let auth_metadata = auth_metadata.clone();
                let resource_indicator = resource_indicator.clone();
                Box::pin(async move {
                    let redirect_uri = address.redirect_uri();
                    if auth_metadata.registration_endpoint.is_empty() {
                        let err = anyhow!(
                            "authorization server does not support dynamic client registration"
                        );
                        error!(error = %err, "Client registration not supported");
                        return Err(err);
                    }
                    debug!("Attempting dynamic client registration");
                    let (client_id, client_secret, auth_method) =
                        oauthflow::register_client(&auth_metadata, &redirect_uri, &[])
                            .await
                            .map_err(|e| {
                                error!(error = %e, "Dynamic client registration failed");
                                anyhow!("failed to register client: {e}")
                            })?;
                    debug!(client_id = %client_id, "Client registered successfully");
                    let state = oauthflow::generate_state().map_err(|e| {
                        error!(error = %e, "Failed to generate state");
                        anyhow!("failed to generate state: {e}")
                    })?;
                    let verifier = oauthflow::generate_pkce_verifier();
                    let url = oauthflow::build_authorization_url(
                        &auth_metadata.authorization_endpoint,
                        &client_id,
                        &redirect_uri,
                        &state,
                        &oauthflow::s256_challenge_from_verifier(&verifier),
                        &resource_indicator,
                        &[],
                    );
                    debug!(url = %url, "Authorization URL built");
                    *prepared.lock().unwrap() = Prepared {
                        redirect_uri,
                        client_id,
                        client_secret,
                        auth_method,
                        verifier,
                        state: state.clone(),
                        done: true,
                    };
                    Ok(callback::AuthorizationRequest { url, state })
                })
            })
        };

        let result = async {
            let (code, received_state) =
                match callback::request_authorization_code(oauth_ctx.clone(), 0, prepare).await {
                    Ok(r) => r,
                    Err(e) => {
                        error!(error = %e, "Failed to get authorization code");
                        self.decline_oauth(ctx, session_id, req).await;
                        if !prepared.lock().unwrap().done {
                            return Err(e);
                        }
                        return Err(anyhow!("failed to get authorization code: {e}"));
                    }
                };
            let p = std::mem::take(&mut *prepared.lock().unwrap());
            if received_state != p.state {
                self.decline_oauth(ctx, session_id, req).await;
                return Err(anyhow!("state mismatch in authorization response"));
            }

            debug!("Authorization code received, exchanging for token");
            let token = match oauthflow::exchange_code_for_token_with_auth_method(
                &auth_metadata.token_endpoint,
                &code,
                &p.verifier,
                &p.client_id,
                &p.client_secret,
                &p.redirect_uri,
                &resource_indicator,
                &p.auth_method,
            )
            .await
            {
                Ok(t) => t,
                Err(e) => {
                    error!(error = %e, "Failed to exchange code for token");
                    self.decline_oauth(ctx, session_id, req).await;
                    return Err(anyhow!("failed to exchange code for token: {e}"));
                }
            };
            debug!(token_type = %token.token_type, "Token obtained successfully");

            let mut token_data = Map::new();
            token_data.insert("access_token".into(), token.access_token.clone().into());
            token_data.insert("token_type".into(), token.token_type.clone().into());
            if token.expires_in > 0 {
                token_data.insert("expires_in".into(), token.expires_in.into());
            }
            if !token.refresh_token.is_empty() {
                token_data.insert("refresh_token".into(), token.refresh_token.clone().into());
            }

            debug!("Sending token to server");
            self.client
                .resume_elicitation(
                    ctx,
                    session_id,
                    ElicitationAction::Accept,
                    token_data,
                    Some(&req.elicitation_id),
                )
                .await
                .map_err(|e| {
                    error!(error = %e, "Failed to send token to server");
                    anyhow!("failed to send token to server: {e}")
                })?;
            debug!("OAuth flow completed successfully");
            Ok(())
        }
        .await;
        oauth_ctx.cancel.cancel();
        let _ = deadline.await;
        result
    }

    /// Go `resolvedAgent`: when no specific agent has been selected, both
    /// the name and the config come from the team's first agent — the
    /// server owns the notion of "default agent".
    async fn resolved_agent(&self, ctx: &Context) -> (String, AgentConfig) {
        let cfg = self.read_current_agent_config(ctx).await;
        let current = self.current_agent.lock().unwrap().clone();
        let name = if !current.is_empty() {
            current
        } else {
            cfg.name.clone()
        };
        (name, cfg)
    }

    /// Go `readCurrentAgentConfig`.
    async fn read_current_agent_config(&self, ctx: &Context) -> AgentConfig {
        let cfg = match self.client.get_agent(ctx, &self.agent_filename).await {
            Ok(cfg) => cfg,
            Err(_) => return AgentConfig::default(),
        };
        if cfg.agents.0.is_empty() {
            return AgentConfig::default();
        }
        let current = self.current_agent.lock().unwrap().clone();
        if current.is_empty() {
            return cfg.agents.0[0].clone();
        }
        cfg.agents
            .0
            .iter()
            .find(|agent| agent.name == current)
            .cloned()
            .unwrap_or_default()
    }

    /// Go `agentDetailsFromConfig`.
    async fn agent_details_from_config(&self, ctx: &Context) -> Vec<AgentDetails> {
        let cfg = match self.client.get_agent(ctx, &self.agent_filename).await {
            Ok(cfg) => cfg,
            Err(_) => return Vec::new(),
        };
        cfg.agents
            .0
            .iter()
            .map(|agent| {
                // Go's strings.Cut on the first "/".
                let (provider, model) = match agent.model.split_once('/') {
                    Some((provider, model)) => (provider.to_string(), model.to_string()),
                    None => (String::new(), agent.model.clone()),
                };
                AgentDetails {
                    name: agent.name.clone(),
                    description: agent.description.clone(),
                    provider,
                    model,
                    // Go never sets Thinking for remote agents; Rust's
                    // AgentDetails has no Commands field.
                    thinking: String::new(),
                }
            })
            .collect()
    }

    /// Go `acceptTitleEvent`.
    fn accept_title_event(
        &self,
        event_session_id: &str,
        title: &str,
        version: i64,
        source: &str,
    ) -> bool {
        if title.trim().is_empty() {
            return true;
        }
        let session_id = if event_session_id.is_empty() {
            self.active_session_id()
        } else {
            event_session_id.to_string()
        };
        if session_id.is_empty() {
            return true;
        }
        let mut orders = self.title_orders.lock().unwrap();
        orders
            .entry(session_id)
            .or_default()
            .accept(title, version, TitleSource::parse(source))
    }

    /// Go `recordManualTitle`.
    fn record_manual_title(&self, session_id: &str, title: &str, version: i64) {
        if session_id.is_empty() {
            return;
        }
        self.title_orders
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_default()
            .record_manual(title, version);
    }

    /// Go `recordSnapshotTitle`.
    fn record_snapshot_title(&self, snapshot: &SessionSnapshotResponse) -> bool {
        if snapshot.id.is_empty() || snapshot.title.trim().is_empty() {
            return false;
        }
        let mut orders = self.title_orders.lock().unwrap();
        let order = orders.entry(snapshot.id.clone()).or_default();
        if snapshot.title_source == ApiTitleSource::Manual {
            let before = order.clone();
            order.record_manual(&snapshot.title, snapshot.title_version);
            *order != before
        } else {
            order.accept(
                &snapshot.title,
                snapshot.title_version,
                runtime_title_source(snapshot.title_source),
            )
        }
    }

    /// Go `startBackgroundEvents`.
    async fn start_background_events(self: Arc<Self>, ctx: &Context, session_id: &str) {
        // Go serialises subscription setup with backgroundInit.
        let _init = self.background_init.lock().await;
        let (subscription, background_ctx, cancel) = {
            let mut bg = self.background.lock().unwrap();
            if bg.closed || bg.handler.is_none() {
                return;
            }
            if let Some(existing) = &bg.subscription {
                if existing.session_id == session_id {
                    return;
                }
                existing.cancel.cancel();
            }
            // Go detaches from the run context: the subscription outlives
            // the turn that started it. Go's `cancel` cancels
            // `backgroundCtx` itself (WithCancel over WithoutCancel), so
            // retire/close wakes the pump (which selects on that context);
            // a child token would not.
            let background_ctx = ctx.without_cancel();
            let cancel = background_ctx.cancel.clone();
            let subscription = Arc::new(RemoteEventSubscription {
                cancel: cancel.clone(),
                session_id: session_id.to_string(),
                history: RemoteMessageHistory::new(Vec::new()),
            });
            bg.subscription = Some(Arc::clone(&subscription));
            (subscription, background_ctx, cancel)
        };

        // Capture the cursor BEFORE submitting a turn; no old answers are
        // replayed. Go cancels the in-flight snapshot via AfterFunc on the
        // background context; the select mirrors that.
        let snapshot = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(anyhow!("context canceled")),
            result = self.client.get_session_snapshot(ctx, session_id) => result,
        };
        let snapshot = match snapshot {
            Ok(snapshot) if snapshot.id != session_id => {
                Err(anyhow!("snapshot session ID does not match subscription"))
            }
            Ok(snapshot) if snapshot.streaming => Err(anyhow!(
                "session is already streaming; no safe background baseline"
            )),
            Ok(snapshot) => Ok(snapshot),
            Err(err) => Err(err),
        };
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(err) => {
                self.emit_background_event(
                    &subscription,
                    Event::warning(&format!("remote background events unavailable: {err}"), ""),
                );
                self.clear_background_subscription(&subscription);
                return;
            }
        };
        {
            let bg = self.background.lock().unwrap();
            let still_current = bg
                .subscription
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, &subscription))
                && !bg.closed;
            if !still_current {
                cancel.cancel();
                return;
            }
        }
        subscription
            .history
            .reseed(snapshot.messages.clone().unwrap_or_default());
        self.record_snapshot_title(&snapshot);

        let session_id = subscription.session_id.clone();
        let since = snapshot.last_event_seq;
        // Release the init guard so `self` can move into the pump task.
        drop(_init);
        tokio::spawn(async move {
            // Go's `defer r.clearBackgroundSubscription(subscription)`.
            run_background_pump(
                Arc::clone(&self),
                Arc::clone(&subscription),
                background_ctx,
                session_id,
                since,
            )
            .await;
            self.clear_background_subscription(&subscription);
        });
    }

    /// Go `emitBackgroundEvent`.
    fn emit_background_event(
        &self,
        subscription: &Arc<RemoteEventSubscription>,
        event: Event,
    ) -> bool {
        if let Event::SessionTitle {
            session_id,
            title,
            version,
            source,
            ..
        } = &event
        {
            if !self.accept_title_event(session_id, title, *version, source) {
                return true;
            }
        }
        subscription.history.deliver(event, |event| {
            self.deliver_background_event(subscription, event)
        })
    }

    /// Go `deliverBackgroundEvent`.
    fn deliver_background_event(
        &self,
        subscription: &Arc<RemoteEventSubscription>,
        event: Event,
    ) -> bool {
        let (handler, active) = {
            let bg = self.background.lock().unwrap();
            let active = bg
                .subscription
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, subscription))
                && !bg.closed;
            (bg.handler.clone(), active)
        };
        let Some(handler) = handler else {
            return false;
        };
        if !active {
            return false;
        }
        if let Event::SessionRecovered { session_id, .. } = &event {
            // Root idleness does not complete detached sub-session requests.
            self.state
                .lock()
                .unwrap()
                .pending_oauth
                .retain(|_, r| !(r.session_id.is_empty() || r.session_id == *session_id));
        } else {
            self.track_oauth_elicitation(&event);
        }
        handler(event);
        true
    }

    /// Go `clearBackgroundSubscription`.
    fn clear_background_subscription(&self, subscription: &Arc<RemoteEventSubscription>) {
        subscription.cancel.cancel();
        let mut bg = self.background.lock().unwrap();
        if bg
            .subscription
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, subscription))
        {
            bg.subscription = None;
        }
    }

    /// Go `reconcileBackgroundSnapshot`.
    async fn reconcile_background_snapshot(
        &self,
        ctx: &Context,
        subscription: &Arc<RemoteEventSubscription>,
    ) -> Result<SessionSnapshotResponse> {
        loop {
            let Ok(guard) = self.reconcile.try_write() else {
                if !wait_event_stream_retry(ctx, Duration::from_millis(250)).await {
                    return Err(anyhow!("context canceled"));
                }
                continue;
            };
            let result = self.reconcile_idle_snapshot(ctx, subscription).await;
            drop(guard);
            let snapshot = match result {
                Ok(snapshot) => snapshot,
                Err(err) => return Err(err),
            };
            if !snapshot.streaming {
                return Ok(snapshot);
            }
            if !wait_event_stream_retry(ctx, Duration::from_millis(250)).await {
                return Err(anyhow!("context canceled"));
            }
        }
    }

    /// Go `reconcileIdleSnapshot`.
    async fn reconcile_idle_snapshot(
        &self,
        ctx: &Context,
        subscription: &Arc<RemoteEventSubscription>,
    ) -> Result<SessionSnapshotResponse> {
        let snapshot = self
            .client
            .get_session_snapshot(ctx, &subscription.session_id)
            .await?;
        if snapshot.id != subscription.session_id {
            return Err(anyhow!("snapshot session ID does not match subscription"));
        }
        if snapshot.streaming {
            // Partial saved messages cannot define a safe cursor.
            return Ok(snapshot);
        }
        let active = {
            let bg = self.background.lock().unwrap();
            bg.subscription
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, subscription))
                && !bg.closed
                && bg.handler.is_some()
        };
        if !active || ctx.is_cancelled() {
            return Err(anyhow!("context canceled"));
        }
        subscription.history.reconcile(&snapshot, |event| {
            self.deliver_background_event(subscription, event)
        })?;
        if self.record_snapshot_title(&snapshot) {
            // Go's SessionTitleVersioned maps onto the frozen
            // Event::SessionTitle (version + source fields).
            if !self.deliver_background_event(
                subscription,
                Event::SessionTitle {
                    ctx: AgentContext::new(""),
                    session_id: snapshot.id.clone(),
                    title: snapshot.title.clone(),
                    version: snapshot.title_version,
                    source: runtime_title_source(snapshot.title_source)
                        .as_str()
                        .to_string(),
                },
            ) {
                return Err(anyhow!("context canceled"));
            }
        }
        if !self.deliver_background_event(
            subscription,
            Event::SessionRecovered {
                ctx: AgentContext::new(""),
                session_id: snapshot.id.clone(),
            },
        ) {
            return Err(anyhow!("context canceled"));
        }
        Ok(snapshot)
    }

    /// Go `RunStream`'s goroutine body.
    async fn run_stream_task(
        self: Arc<Self>,
        ctx: Context,
        session_id: String,
        history: Vec<SessionMessage>,
        tx: mpsc::UnboundedSender<Event>,
    ) {
        debug!(
            agent = %self.current_agent.lock().unwrap(),
            session_id = %session_id,
            "Starting remote runtime stream"
        );

        // Go's reconcileMu.TryRLock retry loop: the gap reconciler holds
        // the write lock while it rewrites recovered history.
        let _reconcile = loop {
            if let Ok(guard) = self.reconcile.try_read() {
                break guard;
            }
            if !wait_event_stream_retry(&ctx, Duration::from_millis(250)).await {
                return;
            }
        };

        let submitted = {
            let mut state = self.state.lock().unwrap();
            if state.session_id != session_id {
                state.pending_oauth.clear();
            }
            state.session_id = session_id.clone();
            state.submitted.get(&session_id).copied().unwrap_or(0)
        };
        let (pending, next) = pending_session_messages(&history, submitted);
        let self_clone = Arc::clone(&self);
        self_clone.start_background_events(&ctx, &session_id).await;

        // Snapshot the queued override but do NOT clear it yet: if the
        // request fails before the server can persist it, clearing here
        // would silently drop the user's switch. It is cleared only after
        // the server accepted the request (RunAgent returned a stream).
        let model = self.pending_model_override.lock().unwrap().clone();
        let current_agent = self.current_agent.lock().unwrap().clone();

        let stream_result = if !current_agent.is_empty() {
            self.client
                .run_agent_with_agent_name(
                    &ctx,
                    &session_id,
                    &self.agent_filename,
                    &current_agent,
                    &pending,
                    &model,
                )
                .await
        } else {
            self.client
                .run_agent(&ctx, &session_id, &self.agent_filename, &pending, &model)
                .await
        };

        // On dispatch failure the messages stay pending and go out with the
        // next run (Go returns before updating `submitted`).
        let mut stream = match stream_result {
            Ok(stream) => stream,
            Err(err) => {
                let _ = try_send(
                    &tx,
                    error_event(format!("failed to start remote agent: {err}")),
                );
                return;
            }
        };

        self.state
            .lock()
            .unwrap()
            .submitted
            .insert(session_id.clone(), next);

        // Server accepted the request, so the override (if any) has been
        // forwarded; clear it but only if no concurrent SetAgentModel
        // queued a newer ref while we were dispatching.
        if !model.is_empty() {
            let mut pending_model = self.pending_model_override.lock().unwrap();
            if *pending_model == model {
                *pending_model = String::new();
            }
        }

        let mut saw_root_stop = false;
        let mut saw_error = false;
        let mut completed = false;
        loop {
            let Some(stream_event) = stream.recv().await else {
                completed = true;
                break;
            };
            match &stream_event {
                Event::StreamStopped {
                    session_id: sid, ..
                } => {
                    saw_root_stop |= sid.is_empty() || *sid == session_id;
                }
                Event::Error { .. } => saw_error = true,
                _ => {}
            }
            // Go's send closure: filter titles, track OAuth requests, then
            // deliver.
            let send = |event: Event| -> bool {
                if let Event::SessionTitle {
                    session_id,
                    title,
                    version,
                    source,
                    ..
                } = &event
                {
                    if !self.accept_title_event(session_id, title, *version, source) {
                        return true;
                    }
                }
                self.track_oauth_elicitation(&event);
                try_send(&tx, event)
            };
            let subscription = self.background.lock().unwrap().subscription.clone();
            let delivered = match subscription {
                Some(sub) if sub.session_id == session_id => {
                    sub.history.deliver(stream_event, send)
                }
                // Go's else: no live subscription (or one for another
                // session) means direct delivery through the sink.
                _ => send(stream_event),
            };
            if !delivered {
                break;
            }
        }
        if completed {
            // Go's post-loop synthesis: a stream that ends without the root
            // stop event (and a live context) is incomplete.
            if !saw_root_stop && !ctx.is_cancelled() {
                if !saw_error {
                    let _ = try_send(&tx, error_event(INCOMPLETE_STREAM_ERROR));
                }
                let _ = try_send(
                    &tx,
                    Event::stream_stopped(
                        &session_id,
                        &self.current_agent.lock().unwrap(),
                        "error",
                        None,
                    ),
                );
            }
        } else {
            // Go's drain defer on early return: consume the stream to
            // closure (alternate clients may finish teardown by emitting
            // events after the context is cancelled).
            while stream.recv().await.is_some() {}
        }
    }
}

/// Go's `sendClientEvent`: an unbounded send never blocks, so the only
/// failure is a dropped receiver (the biased-select cancellation arm in
/// client.rs `send_event` is unreachable for unbounded channels).
fn try_send(tx: &mpsc::UnboundedSender<Event>, event: Event) -> bool {
    tx.send(event).is_ok()
}

/// Go `pendingSessionMessages`: counts user/assistant rows, walks backwards
/// over the unsubmitted tail, and reverses. Go's `StreamRetryHistory.Skip`
/// is not portable (no `retry_of` on the Rust chat message).
fn pending_session_messages(history: &[SessionMessage], submitted: usize) -> (Vec<Message>, usize) {
    let seen = history
        .iter()
        .filter(|msg| matches!(msg.message.role, MessageRole::User | MessageRole::Assistant))
        .count();
    let mut remaining = seen.saturating_sub(submitted);
    let mut pending = Vec::with_capacity(remaining);
    for msg in history.iter().rev() {
        if remaining == 0 {
            break;
        }
        if !matches!(msg.message.role, MessageRole::User | MessageRole::Assistant) {
            continue;
        }
        remaining -= 1;
        pending.push(Message {
            role: msg.message.role,
            content: msg.message.content.clone(),
            ..Default::default()
        });
    }
    pending.reverse();
    (pending, seen)
}

/// Go `openBackgroundEvents`: /events may not exist until the first recall
/// or elicitation creates its log.
async fn open_background_events(
    client: &Arc<dyn Backend>,
    ctx: &Context,
    session_id: &str,
    since: u64,
) -> Result<mpsc::Receiver<Event>> {
    let mut delay = Duration::from_millis(250);
    loop {
        match client
            .stream_session_events_since(ctx, session_id, since)
            .await
        {
            Ok(events) => return Ok(events),
            Err(err) => {
                // 4xx is terminal except 404/429 (log not created yet /
                // rate limited); everything else retries with backoff.
                if let Some(http_err) = err.downcast_ref::<SessionEventHttpError>() {
                    let status = http_err.status;
                    if (400..500).contains(&status) && status != 404 && status != 429 {
                        return Err(err);
                    }
                }
                if !wait_event_stream_retry(ctx, delay).await {
                    return Err(anyhow!("context canceled"));
                }
                delay = (delay * 2).min(Duration::from_secs(5));
            }
        }
    }
}

/// The background pump goroutine: consumes the cursor stream, recovering
/// gaps through idle snapshots.
async fn run_background_pump(
    runtime: Arc<Inner>,
    subscription: Arc<RemoteEventSubscription>,
    ctx: Context,
    session_id: String,
    since: u64,
) {
    let mut events = match open_background_events(&runtime.client, &ctx, &session_id, since).await {
        Ok(events) => events,
        Err(err) => {
            runtime.emit_background_event(
                &subscription,
                error_event(format!("subscribing to remote background events: {err}")),
            );
            return;
        }
    };
    loop {
        tokio::select! {
            _ = ctx.cancelled() => return,
            received = events.recv() => {
                let Some(event) = received else {
                    // Session ended; never blindly replay old history.
                    return;
                };
                if matches!(&event, Event::Error { error, .. } if error.as_str() == SESSION_EVENT_GAP_ERROR)
                {
                    runtime.emit_background_event(
                        &subscription,
                        Event::warning(
                            "remote event gap; recovering saved assistant text when idle (tool and interaction events may be incomplete)",
                            "",
                        ),
                    );
                    if !wait_event_stream_retry(&ctx, Duration::from_millis(250)).await {
                        return;
                    }
                    let snapshot =
                        match runtime.reconcile_background_snapshot(&ctx, &subscription).await {
                            Ok(snapshot) => snapshot,
                            Err(err) => {
                                runtime.emit_background_event(
                                    &subscription,
                                    error_event(format!("recovering remote event gap: {err}")),
                                );
                                return;
                            }
                        };
                    events =
                        match open_background_events(&runtime.client, &ctx, &session_id, snapshot.last_event_seq).await {
                            Ok(events) => events,
                            Err(err) => {
                                runtime.emit_background_event(
                                    &subscription,
                                    error_event(format!("resuming remote background events: {err}")),
                                );
                                return;
                            }
                        };
                    continue;
                }
                if !runtime.emit_background_event(&subscription, event) {
                    return;
                }
            }
        }
    }
}

/// Go `string(req.Type)` (ResumeType is a wire-string enum).
fn resume_type_wire(kind: ResumeType) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

#[async_trait]
impl ruagent_runtime::runtime::Runtime for RemoteRuntime {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo {
        let (name, cfg) = self.inner.block_on(self.inner.resolved_agent(ctx));
        CurrentAgentInfo {
            name,
            description: cfg.description,
            commands: cfg.commands,
        }
    }

    fn current_agent_name(&self, ctx: &Context) -> String {
        let inner = &self.inner;
        let current = inner.current_agent.lock().unwrap().clone();
        if !current.is_empty() {
            return current;
        }
        // Go holds resolvedDefaultMu across the lookup so concurrent callers
        // share one remote fetch.
        let mut cached = inner.resolved_default.lock().unwrap();
        if !cached.is_empty() {
            return cached.clone();
        }
        // First successful call performs and caches the remote lookup;
        // detach cancellation so a cancelled caller cannot poison the cached
        // default.
        let (name, _) = inner.block_on(inner.resolved_agent(&ctx.without_cancel()));
        if !name.is_empty() {
            *cached = name.clone();
        }
        name
    }

    fn set_current_agent(&self, ctx: &Context, agent_name: &str) -> ruagent_core::Result<()> {
        let inner = &self.inner;
        // A failure to fetch the team config is propagated rather than
        // silently accepted — the check exists to close that gap.
        let cfg = inner
            .block_on(inner.client.get_agent(ctx, &inner.agent_filename))
            .map_err(|err| {
                ruagent_core::Error::Other(
                    err.context(format!("validate agent {agent_name:?} against remote team")),
                )
            })?;
        let found = cfg.agents.0.iter().any(|agent| agent.name == agent_name);
        if !found {
            return Err(ruagent_core::Error::Other(anyhow!(format!(
                "agent {agent_name:?} not found in remote team"
            ))));
        }
        *inner.current_agent.lock().unwrap() = agent_name.to_string();
        debug!(agent = agent_name, "Switched current agent (remote)");
        Ok(())
    }

    async fn current_agent_tools(&self, ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
        let session_id = self.inner.active_session_id();
        if session_id.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .inner
            .client
            .get_session_tools(ctx, &session_id)
            .await?)
    }

    async fn restart_toolset(&self, ctx: &Context, name: &str) -> ruagent_core::Result<()> {
        let session_id = self.inner.active_session_id();
        if session_id.is_empty() {
            return Err(anyhow!("no active session").into());
        }
        Ok(self
            .inner
            .client
            .restart_session_toolset(ctx, &session_id, name)
            .await?)
    }

    async fn emit_startup_info(&self, ctx: &Context, _sess: &SharedSession, events: &EventSink) {
        let inner = &self.inner;
        let (agent_name, cfg) = inner.resolved_agent(ctx).await;

        // The frozen AgentInfo constructor needs a context limit; the remote
        // runtime has no model store to compute one (Go carries none).
        events.emit(Event::agent_info(
            &agent_name,
            &cfg.model,
            &cfg.description,
            &cfg.welcome_message,
            0,
        ));
        events.emit(Event::team_info(
            inner.agent_details_from_config(ctx).await,
            &agent_name,
        ));

        // Emit a loading indicator while fetching the real tool count.
        if !cfg.toolsets.is_empty() {
            events.emit(Event::toolset_info(0, true, &agent_name));
        }

        match inner
            .client
            .get_agent_tool_count(ctx, &inner.agent_filename, &agent_name)
            .await
        {
            Err(err) => {
                warn!(error = %err, "Failed to get agent tool count");
            }
            Ok(tool_count) => {
                events.emit(Event::toolset_info(tool_count, false, &agent_name));
            }
        }
    }

    fn emit_agent_info(&self, ctx: &Context, events: &EventSink) {
        let inner = &self.inner;
        let (agent_name, cfg) = inner.block_on(inner.resolved_agent(ctx));
        let details = inner.block_on(inner.agent_details_from_config(ctx));
        events.emit(Event::agent_info(
            &agent_name,
            &cfg.model,
            &cfg.description,
            &cfg.welcome_message,
            0,
        ));
        events.emit(Event::team_info(details, &agent_name));
    }

    fn reset_startup_info(&self) {}

    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        let inner = Arc::clone(&self.inner);
        let ctx = ctx.clone();
        // Extract session data before spawn: RwLockReadGuard is not Send.
        let session_id = sess.read().unwrap().id.clone();
        let history = sess.read().unwrap().get_all_messages();
        tokio::spawn(async move {
            inner.run_stream_task(ctx, session_id, history, tx).await;
        });
        rx
    }

    async fn run(
        &self,
        ctx: &Context,
        sess: SharedSession,
    ) -> ruagent_core::Result<Vec<SessionMessage>> {
        let ctx = ctx.child();
        let mut rx = self.run_stream(&ctx, sess.clone());
        let mut err = None;
        while let Some(event) = rx.recv().await {
            if let Event::Error { error, .. } = event {
                err = Some(error);
                // Cancel before draining so error returns cannot strand the
                // producer.
                ctx.cancel.cancel();
                break;
            }
        }
        while rx.recv().await.is_some() {}
        if let Some(error) = err {
            return Err(ruagent_core::Error::Other(anyhow!(error)));
        }
        Ok(sess.read().unwrap().get_all_messages())
    }

    fn resume(&self, ctx: &Context, req: ResumeRequest) {
        let session_id = self.inner.active_session_id();
        debug!(
            agent = %self.inner.current_agent.lock().unwrap(),
            kind = ?req.kind,
            reason = %req.reason,
            tool_name = %req.tool_name,
            session_id = %session_id,
            "Resuming remote runtime"
        );
        if session_id.is_empty() {
            error!("Cannot resume: no session ID available");
            return;
        }
        // Go blocks on ResumeSession and logs the error; spawning keeps the
        // sync trait method non-blocking with the same log-and-continue
        // semantics.
        let client = Arc::clone(&self.inner.client);
        let ctx = ctx.clone();
        let kind = resume_type_wire(req.kind);
        tokio::spawn(async move {
            if let Err(err) = client
                .resume_session(&ctx, &session_id, &kind, &req.reason, &req.tool_name)
                .await
            {
                error!(error = %err, session_id = %session_id, "Failed to resume remote session");
            }
        });
    }

    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Map<String, Value>,
        elicitation_id: Option<&str>,
    ) -> ruagent_core::Result<()> {
        self.inner
            .block_on(
                self.inner
                    .resume_elicitation(ctx, action, content, elicitation_id),
            )
            .map_err(Into::into)
    }

    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(RemoteSessionStore {
            client: Arc::clone(&self.inner.client),
        })
    }

    async fn summarize(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        _additional_prompt: &str,
        events: &EventSink,
    ) {
        let session_id = self.inner.active_session_id();
        let agent = self.inner.current_agent.lock().unwrap().clone();
        let session_id_for_event = sess.read().unwrap().id.clone();
        if session_id.is_empty() {
            events.emit(Event::session_summary(
                &session_id_for_event,
                "No active session to summarize",
                &agent,
                0,
            ));
            return;
        }
        if let Err(err) = self.inner.client.compact_session(ctx, &session_id).await {
            warn!(error = %err, "Failed to compact session");
            events.emit(Event::session_summary(
                &session_id_for_event,
                &format!("Compaction failed: {err}"),
                &agent,
                0,
            ));
            return;
        }
        events.emit(Event::session_summary(
            &session_id_for_event,
            "Session compacted successfully",
            &agent,
            0,
        ));
    }

    async fn update_session_title(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        title: &str,
    ) -> ruagent_core::Result<()> {
        let session_id = self.inner.active_session_id();
        if session_id.is_empty() {
            return Err(anyhow!("cannot update session title: no session ID available").into());
        }
        let resp: UpdateSessionTitleResponse = self
            .inner
            .client
            .update_session_title_with_state(ctx, &session_id, title)
            .await?;
        let server_version = resp.title_version;
        let title = if resp.title.is_empty() {
            title
        } else {
            &resp.title
        };
        // The frozen trait passes the session by reference (Go's nil branch
        // is unreachable), so the remote-manual-title path always applies.
        let state = sess
            .write()
            .unwrap()
            .apply_remote_manual_title(title, server_version);
        self.inner
            .record_manual_title(&session_id, &state.title, state.version);
        Ok(())
    }

    fn steer(&self, ctx: &Context, msg: QueuedMessage) -> CoreResult<()> {
        let session_id = self.inner.active_session_id();
        if session_id.is_empty() {
            return Err(ruagent_core::Error::Other(anyhow!("no active session")));
        }
        // Go sends the zero-role Message; the frozen wire type defaults the
        // role to user (server treats steer/follow-up as user injection).
        let messages = [Message {
            content: msg.content,
            multi_content: msg.multi_content,
            ..Default::default()
        }];
        self.inner
            .block_on(self.inner.client.steer_session(ctx, &session_id, &messages))
            .map_err(Into::into)
    }

    fn follow_up(&self, ctx: &Context, msg: QueuedMessage) -> CoreResult<()> {
        let session_id = self.inner.active_session_id();
        if session_id.is_empty() {
            return Err(ruagent_core::Error::Other(anyhow!("no active session")));
        }
        let messages = [Message {
            content: msg.content,
            multi_content: msg.multi_content,
            ..Default::default()
        }];
        self.inner
            .block_on(
                self.inner
                    .client
                    .follow_up_session(ctx, &session_id, &messages),
            )
            .map_err(Into::into)
    }

    fn queue_status(&self) -> ruagent_runtime::runtime::QueueStatus {
        ruagent_runtime::runtime::QueueStatus::default()
    }

    fn toggle_pause(&self, ctx: &Context) -> CoreResult<bool> {
        let session_id = self.inner.active_session_id();
        if session_id.is_empty() {
            return Err(ruagent_core::Error::Other(anyhow!("no active session")));
        }
        // Go always reports false (the server owns the pause state).
        self.inner
            .block_on(self.inner.client.pause_session(ctx, &session_id))
            .map(|()| false)
            .map_err(Into::into)
    }

    fn set_agent_model(
        &self,
        _ctx: &Context,
        _agent_name: &str,
        model_ref: &str,
    ) -> CoreResult<()> {
        *self.inner.pending_model_override.lock().unwrap() = model_ref.to_string();
        Ok(())
    }

    fn current_mcp_prompts(&self, ctx: &Context) -> HashMap<String, PromptInfo> {
        let session_id = self.inner.active_session_id();
        if session_id.is_empty() {
            return HashMap::new();
        }
        match self
            .inner
            .block_on(self.inner.client.get_session_mcp_prompts(ctx, &session_id))
        {
            Err(err) => {
                warn!(error = %err, "Failed to get MCP prompts");
                HashMap::new()
            }
            Ok(prompts) => {
                // Go round-trips each map[string]any through JSON; the Rust
                // client already decodes into Values.
                let mut result = HashMap::new();
                for (name, value) in prompts {
                    match serde_json::from_value::<PromptInfo>(value) {
                        Ok(info) => {
                            result.insert(name, info);
                        }
                        Err(err) => {
                            warn!(error = %err, prompt = %name, "Failed to convert MCP prompt info");
                        }
                    }
                }
                result
            }
        }
    }

    fn execute_mcp_prompt(
        &self,
        ctx: &Context,
        prompt_name: &str,
        arguments: &HashMap<String, String>,
    ) -> CoreResult<String> {
        let session_id = self.inner.active_session_id();
        if session_id.is_empty() {
            return Err(ruagent_core::Error::Other(anyhow!("no active session")));
        }
        self.inner
            .block_on(self.inner.client.execute_session_mcp_prompt(
                ctx,
                &session_id,
                prompt_name,
                arguments.clone(),
            ))
            .map_err(Into::into)
    }

    fn available_models(&self, ctx: &Context) -> Vec<ModelChoice> {
        match self
            .inner
            .block_on(self.inner.client.get_available_models(ctx))
        {
            Err(err) => {
                warn!(error = %err, "Failed to get available models");
                Vec::new()
            }
            Ok(models) => models
                .into_iter()
                .map(|model| ModelChoice {
                    name: model.clone(),
                    r#ref: model,
                    ..Default::default()
                })
                .collect(),
        }
    }

    fn supports_model_switching(&self) -> bool {
        // Model switching is handled server-side.
        true
    }

    fn is_remote_runtime(&self) -> bool {
        true
    }

    fn on_background_event(&self, handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {
        let cleared = handler.is_none();
        let mut bg = self.inner.background.lock().unwrap();
        bg.handler = handler;
        if cleared {
            if let Some(subscription) = bg.subscription.take() {
                subscription.cancel.cancel();
            }
        }
    }

    fn retire_background_events(&self) {
        let mut bg = self.inner.background.lock().unwrap();
        if let Some(subscription) = bg.subscription.take() {
            subscription.cancel.cancel();
        }
    }

    fn close(&self) -> CoreResult<()> {
        let mut bg = self.inner.background.lock().unwrap();
        bg.closed = true;
        bg.handler = None;
        if let Some(subscription) = bg.subscription.take() {
            subscription.cancel.cancel();
        }
        Ok(())
    }
}

/// The coordinator seam ([`crate::seams::ServerRuntime`]): every method
/// beyond [`Runtime`] has a default, reproducing Go's remote runtime failing
/// the optional interface assertions `startSessionCoordinator` makes (no
/// recall handler, no MCP apps) — the CLI's `--remote` path attaches it to a
/// session manager like the local runtime (cmd/root/run.go).
impl crate::seams::ServerRuntime for RemoteRuntime {}

// ---------------------------------------------------------------------------
// SessionStore
// ---------------------------------------------------------------------------

/// Go `SessionStore`: wraps a [`Backend`] to implement the session store
/// interface; everything but the remote-backed reads/deletes is unsupported.
struct RemoteSessionStore {
    client: Arc<dyn Backend>,
}

/// Go wraps `agentruntime.ErrUnsupported` in a per-operation message.
fn err_unsupported(operation: &str) -> ruagent_core::Error {
    ruagent_core::Error::Other(anyhow!(
        "{operation}: {}",
        ruagent_runtime::runtime::ERR_UNSUPPORTED
    ))
}

/// The snapshot wire type (`crate::api::TitleSource`) vs the runtime's
/// [`TitleSource`]: same three variants, distinct types.
fn runtime_title_source(source: ApiTitleSource) -> TitleSource {
    match source {
        ApiTitleSource::Unset => TitleSource::Unset,
        ApiTitleSource::Auto => TitleSource::Auto,
        ApiTitleSource::Manual => TitleSource::Manual,
    }
}

#[async_trait]
impl Store for RemoteSessionStore {
    async fn add_session(&self, _s: &Session) -> CoreResult<()> {
        Err(err_unsupported("add session"))
    }

    async fn get_session(&self, _id: &str) -> CoreResult<Session> {
        Err(err_unsupported("get session"))
    }

    async fn get_sessions(&self) -> CoreResult<Vec<Session>> {
        // The Store seam drops the Context (Go threads it through); the
        // remote store uses a background context.
        Ok(self.client.get_all_sessions(&Context::background()).await?)
    }

    async fn get_session_summaries(&self) -> CoreResult<Vec<store::Summary>> {
        Err(err_unsupported("get session summaries"))
    }

    async fn delete_session(&self, id: &str) -> CoreResult<()> {
        Ok(self
            .client
            .delete_remote_session(&Context::background(), id)
            .await?)
    }

    async fn update_session(&self, _s: &Session) -> CoreResult<()> {
        Err(err_unsupported("update session"))
    }

    async fn set_session_starred(&self, _id: &str, _starred: bool) -> CoreResult<()> {
        Err(err_unsupported("set session starred"))
    }

    async fn add_message(&self, _session_id: &str, _msg: &SessionMessage) -> CoreResult<i64> {
        Err(err_unsupported("add message"))
    }

    async fn update_message(
        &self,
        _session_id: &str,
        _message_id: i64,
        _msg: &SessionMessage,
    ) -> CoreResult<()> {
        Err(err_unsupported("update message"))
    }

    async fn add_sub_session(&self, _parent_id: &str, _sub: &Session) -> CoreResult<()> {
        Err(err_unsupported("add sub session"))
    }

    async fn add_summary(&self, _session_id: &str, _item: &Item) -> CoreResult<()> {
        Err(err_unsupported("add summary"))
    }

    async fn add_evaluation(
        &self,
        _session_id: &str,
        _e: &ruagent_runtime::session::Evaluation,
    ) -> CoreResult<()> {
        Err(err_unsupported("add evaluation"))
    }

    async fn persist_compaction(
        &self,
        _s: &Session,
        _input: i64,
        _output: i64,
        _item: &Item,
    ) -> CoreResult<()> {
        Err(err_unsupported("persist compaction"))
    }

    async fn add_error(&self, _session_id: &str, _e: &SessionError) -> CoreResult<()> {
        Err(err_unsupported("add error"))
    }

    async fn add_termination(&self, _session_id: &str, _t: &Termination) -> CoreResult<()> {
        Err(err_unsupported("add termination"))
    }

    async fn update_session_tokens(
        &self,
        _session_id: &str,
        _input: i64,
        _output: i64,
        _cost: f64,
    ) -> CoreResult<()> {
        Err(err_unsupported("update session tokens"))
    }

    async fn update_session_title(&self, _session_id: &str, _title: &str) -> CoreResult<()> {
        Err(err_unsupported("update session title"))
    }

    async fn get_session_by_origin(&self, _id: &str, _origin: &str) -> CoreResult<Session> {
        Err(err_unsupported("get session by origin"))
    }

    async fn update_title_state(
        &self,
        _id: &str,
        _origin: &str,
        _change: TitleChange,
    ) -> CoreResult<(TitleState, bool)> {
        // Go returns the bare ErrUnsupported (no per-operation wrap).
        Err(ruagent_runtime::runtime::unsupported())
    }

    async fn close(&self) -> CoreResult<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Message, SessionSnapshotResponse, UpdateSessionTitleResponse};
    use axum::{body::Body, extract::Request, response::Response};
    use futures::StreamExt;
    use ruagent_config::latest::{Agents, Config};
    use ruagent_core::chat::{Message as ChatMessage, MessageRole};
    use ruagent_core::tools::Tool;
    use ruagent_runtime::runtime::event::AgentContext;
    use ruagent_runtime::runtime::Runtime as _;
    use ruagent_runtime::session::{Item, Message as SessionMessage, Session};
    use serde_json::{Map, Value};
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::Poll;

    /// Go `runStreamRecordingClient`: records model ref and messages forwarded
    /// to RunAgent / RunAgentWithAgentName and allows injecting a dispatch error.
    ///
    /// Go's `recoveryBackend` / `mcpPromptsClient` embed `runStreamRecordingClient`
    /// and override single methods; Rust's 30+ method `Backend` trait has no
    /// embedding, so the override seams live as configurable fields here
    /// (None / empty = the original behaviour).
    struct RunStreamRecordingClient {
        cfg: Option<Config>,
        run_err: Mutex<Option<anyhow::Error>>,
        got_model: Mutex<String>,
        got_invocation: AtomicUsize,
        got_messages: Mutex<Vec<Vec<Message>>>,
        /// Go `recoveryBackend.snapshot` (GetSessionSnapshot override).
        snapshot: Mutex<Option<SessionSnapshotResponse>>,
        /// Go `recoveryBackend.openErr` (StreamSessionEventsSince error).
        open_err: Mutex<Option<anyhow::Error>>,
        /// Go `recoveryBackend.streams` (StreamSessionEventsSince stream;
        /// handed out once per open, Go re-reads the field).
        streams: Mutex<Option<mpsc::Receiver<Event>>>,
        /// Go `mcpPromptsClient.GetSessionMCPPrompts` override: prompts
        /// decoded as nested Values, exactly like the HTTP client decodes them.
        mcp_prompts: Mutex<Map<String, Value>>,
        /// Go `stallingRemoteClient`/`versionedStubClient` RunAgent
        /// overrides: builds the run stream from the request ctx.
        run_script: Mutex<Option<RunScript>>,
        /// Go `versionedStubClient.updateResp`/`updateErr` (consumed per call).
        title_resp: Mutex<Option<Result<UpdateSessionTitleResponse>>>,
    }

    type RunScript = Box<dyn FnOnce(Context) -> mpsc::Receiver<Event> + Send>;

    impl RunStreamRecordingClient {
        fn new(cfg: Config) -> Self {
            Self {
                cfg: Some(cfg),
                run_err: Mutex::new(None),
                got_model: Mutex::new(String::new()),
                got_invocation: AtomicUsize::new(0),
                got_messages: Mutex::new(Vec::new()),
                snapshot: Mutex::new(None),
                open_err: Mutex::new(None),
                streams: Mutex::new(None),
                mcp_prompts: Mutex::new(Map::new()),
                run_script: Mutex::new(None),
                title_resp: Mutex::new(None),
            }
        }
    }

    #[async_trait::async_trait]
    impl Backend for RunStreamRecordingClient {
        async fn get_agent(&self, _ctx: &Context, _id: &str) -> Result<Config> {
            self.cfg.clone().ok_or_else(|| anyhow!("no config"))
        }

        async fn create_session(&self, _ctx: &Context, _sess: &Session) -> Result<Session> {
            unimplemented!("CreateSession not exercised")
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

        async fn run_agent(
            &self,
            _ctx: &Context,
            _session_id: &str,
            _agent: &str,
            messages: &[Message],
            model: &str,
        ) -> Result<mpsc::Receiver<Event>> {
            self.got_invocation.fetch_add(1, Ordering::SeqCst);
            *self.got_model.lock().unwrap() = model.to_string();
            self.got_messages.lock().unwrap().push(messages.to_vec());

            if let Some(err) = self.run_err.lock().unwrap().take() {
                return Err(err);
            }
            if let Some(script) = self.run_script.lock().unwrap().take() {
                return Ok(script(_ctx.clone()));
            }

            let (tx, rx) = mpsc::channel(1);
            drop(tx);
            Ok(rx)
        }

        async fn run_agent_with_agent_name(
            &self,
            ctx: &Context,
            session_id: &str,
            agent: &str,
            _agent_name: &str,
            messages: &[Message],
            model: &str,
        ) -> Result<mpsc::Receiver<Event>> {
            self.run_agent(ctx, session_id, agent, messages, model)
                .await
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

        async fn stream_session_events(
            &self,
            _ctx: &Context,
            _session_id: &str,
        ) -> Result<mpsc::Receiver<Event>> {
            unimplemented!("StreamSessionEvents not exercised")
        }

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
            Ok(self.mcp_prompts.lock().unwrap().clone())
        }

        async fn execute_session_mcp_prompt(
            &self,
            _ctx: &Context,
            _session_id: &str,
            prompt_name: &str,
            _args: HashMap<String, String>,
        ) -> Result<String> {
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
            if let Some(snapshot) = self.snapshot.lock().unwrap().clone() {
                return Ok(snapshot);
            }
            unimplemented!("GetSessionSnapshot not exercised")
        }

        async fn stream_session_events_since(
            &self,
            _ctx: &Context,
            _session_id: &str,
            _since: u64,
        ) -> Result<mpsc::Receiver<Event>> {
            // Go re-reads `c.openErr` per call; `anyhow::Error` is not Clone,
            // so the error is handed out once (the 403 fixture is terminal —
            // no retry re-reads it).
            if let Some(err) = self.open_err.lock().unwrap().take() {
                return Err(err);
            }
            if let Some(streams) = self.streams.lock().unwrap().take() {
                return Ok(streams);
            }
            unimplemented!("StreamSessionEventsSince not exercised")
        }

        async fn update_session_title_with_state(
            &self,
            _ctx: &Context,
            _session_id: &str,
            _title: &str,
        ) -> Result<UpdateSessionTitleResponse> {
            self.title_resp
                .lock()
                .unwrap()
                .take()
                .expect("UpdateSessionTitleWithState not exercised")
        }
    }

    /// Go `newRecordingRuntime`: creates a Runtime with a recording client.
    fn new_recording_runtime() -> (RemoteRuntime, Arc<RunStreamRecordingClient>) {
        // Config has private fields, so build via Default + assignment.
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![ruagent_config::latest::AgentConfig {
            name: "test".to_string(),
            ..Default::default()
        }]);
        let client = Arc::new(RunStreamRecordingClient::new(cfg));
        let rt = RemoteRuntime::new(client.clone());
        (rt, client)
    }

    /// Go `runTurn`: adds prompts to sess as user messages, then runs it to completion.
    async fn run_turn(rt: &RemoteRuntime, sess: &mut Session, prompts: &[&str]) {
        for prompt in prompts {
            sess.add_message(SessionMessage::user(*prompt));
        }
        let ctx = Context::background();
        let shared_sess: SharedSession = Arc::new(std::sync::RwLock::new(sess.clone()));
        let mut rx = rt.run_stream(&ctx, shared_sess);
        // Drain to closure: the receiver closes when the run ends. A
        // try_recv drain would race the spawned task and observe nothing.
        while rx.recv().await.is_some() {}
    }

    /// Go `submittedContents`: returns the text of the messages each run submitted.
    fn submitted_contents(runs: &[Vec<Message>]) -> Vec<Vec<String>> {
        runs.iter()
            .map(|run| run.iter().map(|msg| msg.content.clone()).collect())
            .collect()
    }

    /// Go TestRuntime_RunStream_SubmitsOnlyNewMessages: pins the fix for remote
    /// turns resubmitting the whole conversation: the server appends every
    /// submitted message to the session, so a run must carry only input it does
    /// not hold yet.
    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_run_stream_submits_only_new_messages() {
        let (rt, client) = new_recording_runtime();
        let mut sess = Session::new().with_id("s1");

        run_turn(&rt, &mut sess, &["first"]).await;
        run_turn(&rt, &mut sess, &["second"]).await;
        run_turn(&rt, &mut sess, &["third"]).await;

        let contents = submitted_contents(&client.got_messages.lock().unwrap());
        assert_eq!(
            contents,
            vec![
                vec!["first".to_string()],
                vec!["second".to_string()],
                vec!["third".to_string()]
            ]
        );
    }

    /// Go TestRuntime_RunStream_RetrySubmitsNothing: a retry adds no message:
    /// the server resumes from the history it holds.
    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_run_stream_retry_submits_nothing() {
        let (rt, client) = new_recording_runtime();
        let mut sess = Session::new().with_id("s1");

        run_turn(&rt, &mut sess, &["first"]).await;
        run_turn(&rt, &mut sess, &[]).await;

        let contents = submitted_contents(&client.got_messages.lock().unwrap());
        assert_eq!(contents, vec![vec!["first".to_string()], vec![]]);
    }

    /// Go TestRuntime_RunStream_ResubmitsAfterDispatchError: a message the
    /// server never accepted goes out with the next run instead of being dropped.
    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_run_stream_resubmits_after_dispatch_error() {
        let (rt, client) = new_recording_runtime();
        let mut sess = Session::new().with_id("s1");

        *client.run_err.lock().unwrap() = Some(anyhow!("dial tcp: connection refused"));
        run_turn(&rt, &mut sess, &["first"]).await;

        *client.run_err.lock().unwrap() = None;
        run_turn(&rt, &mut sess, &["second"]).await;
        run_turn(&rt, &mut sess, &["third"]).await;

        let contents = submitted_contents(&client.got_messages.lock().unwrap());
        assert_eq!(
            contents,
            vec![
                vec!["first".to_string()],
                vec!["first".to_string(), "second".to_string()],
                vec!["third".to_string()]
            ]
        );
    }

    /// Go TestRuntime_SetAgentModel_RetainsOverrideOnDispatchError: pins the
    /// fix for the silent-drop bug: when the next RunStream's HTTP dispatch
    /// fails, the queued override MUST remain queued so the next attempt still
    /// applies the user's chosen model.
    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_set_agent_model_retains_override_on_dispatch_error() {
        // Config has private fields, so build via Default + assignment.
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![ruagent_config::latest::AgentConfig {
            name: "test".to_string(),
            ..Default::default()
        }]);
        let client = Arc::new(RunStreamRecordingClient::new(cfg));
        *client.run_err.lock().unwrap() = Some(anyhow!("dial tcp: connection refused"));
        let rt = RemoteRuntime::new(client.clone());

        rt.set_agent_model(&Context::background(), "test", "openai/gpt-4o")
            .unwrap();

        // First RunStream fails to dispatch
        let sess = Arc::new(std::sync::RwLock::new(Session::new().with_id("s1")));
        let ctx = Context::background();
        let mut rx = rt.run_stream(&ctx, sess.clone());
        while rx.recv().await.is_some() {}
        assert_eq!(client.got_invocation.load(Ordering::SeqCst), 1);
        assert_eq!(*client.got_model.lock().unwrap(), "openai/gpt-4o");

        // Second RunStream must re-forward the override
        *client.run_err.lock().unwrap() = None;
        let mut rx = rt.run_stream(&ctx, sess.clone());
        while rx.recv().await.is_some() {}
        assert_eq!(client.got_invocation.load(Ordering::SeqCst), 2);
        assert_eq!(
            *client.got_model.lock().unwrap(),
            "openai/gpt-4o",
            "override must persist after dispatch error"
        );

        // Once successfully forwarded, a subsequent call without a new
        // SetAgentModel must NOT re-send the same override
        *client.got_model.lock().unwrap() = "sentinel".to_string();
        let mut rx = rt.run_stream(&ctx, sess);
        while rx.recv().await.is_some() {}
        assert_eq!(client.got_invocation.load(Ordering::SeqCst), 3);
        assert!(
            client.got_model.lock().unwrap().is_empty(),
            "override must clear after successful dispatch"
        );
    }

    /// Go TestRuntime_SetAgentModel_LatestQueuedWins: guards the
    /// concurrent-update path: if SetAgentModel is called between the snapshot
    /// and the post-dispatch clear, the newer ref must NOT be silently overwritten.
    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_set_agent_model_latest_queued_wins() {
        // Config has private fields, so build via Default + assignment.
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![ruagent_config::latest::AgentConfig {
            name: "test".to_string(),
            ..Default::default()
        }]);
        let client = Arc::new(RunStreamRecordingClient::new(cfg));
        let rt = RemoteRuntime::new(client);

        rt.set_agent_model(&Context::background(), "test", "first")
            .unwrap();
        rt.set_agent_model(&Context::background(), "test", "second")
            .unwrap();

        // Check the pending model override
        let got = rt.inner.pending_model_override.lock().unwrap().clone();
        assert_eq!(got, "second");
    }

    /// Go TestRuntime_ForegroundEOFHasErrorStop: when the stream ends without
    /// a root stop event, the runtime must emit an error event followed by a
    /// stream_stopped event with reason "error".
    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_foreground_eof_has_error_stop() {
        // Config has private fields, so build via Default + assignment.
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![ruagent_config::latest::AgentConfig {
            name: "test".to_string(),
            ..Default::default()
        }]);
        let client = Arc::new(RunStreamRecordingClient::new(cfg));
        let rt = RemoteRuntime::new(client.clone());
        let sess = Arc::new(std::sync::RwLock::new(Session::new().with_id("s")));
        let ctx = Context::background();
        let mut rx = rt.run_stream(&ctx, sess);

        // Drain to closure: the channel closes when the run task finishes.
        let mut got = Vec::new();
        while let Some(event) = rx.recv().await {
            got.push(event);
        }

        assert_eq!(got.len(), 2);
        assert!(matches!(got[0], Event::Error { .. }));
        if let Event::StreamStopped {
            ref reason,
            ref session_id,
            ..
        } = got[1]
        {
            assert_eq!(reason, "error");
            assert_eq!(session_id, "s");
        } else {
            panic!("expected StreamStopped event");
        }
        assert_eq!(client.got_invocation.load(Ordering::SeqCst), 1);
    }

    // -----------------------------------------------------------------------
    // Fixtures and HTTP scaffolding
    // -----------------------------------------------------------------------

    /// Go `chat.Message` snapshot fixture.
    fn chat_message(message_id: &str, role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            message_id: message_id.into(),
            role,
            content: content.into(),
            ..Default::default()
        }
    }

    /// Go `session.Message{Message: chat.Message{Role: assistant, ...}}`.
    fn assistant_message(message_id: &str, content: &str) -> SessionMessage {
        SessionMessage {
            id: 0,
            agent_name: String::new(),
            message: chat_message(message_id, MessageRole::Assistant, content),
            implicit: false,
        }
    }

    /// Go `&agentruntime.ElicitationRequestEvent{ElicitationID: id}`. Rust's
    /// frozen variant carries no `meta`/`session_id` (module deviation note),
    /// so the OAuth-flavoured Go fixtures reduce to the bare id.
    fn elicitation_request(elicitation_id: &str) -> Event {
        Event::ElicitationRequest {
            ctx: AgentContext::new(""),
            message: String::new(),
            mode: String::new(),
            schema: None,
            url: String::new(),
            elicitation_id: elicitation_id.into(),
            server_elicitation_id: String::new(),
        }
    }

    /// Full `SessionSnapshotResponse` for unit tests: Go struct literals omit
    /// zero-valued fields, Rust requires every one.
    fn snapshot_response(
        id: &str,
        last_event_seq: u64,
        messages: Option<Vec<SessionMessage>>,
    ) -> SessionSnapshotResponse {
        SessionSnapshotResponse {
            id: id.into(),
            title: String::new(),
            title_version: 0,
            title_source: Default::default(),
            created_at: chrono::Utc::now(),
            working_dir: String::new(),
            messages,
            tools_approved: false,
            safety_policy: Default::default(),
            permissions: None,
            input_tokens: 0,
            output_tokens: 0,
            streaming: false,
            agent: String::new(),
            last_event_seq,
            cost: 0.0,
            unpriced: false,
        }
    }

    /// Snapshot JSON for the test servers: every non-defaulted field of
    /// `SessionSnapshotResponse` must be present or the client's strict
    /// decode fails (Go's minimal `{"id":"s","last_event_seq":12}` relies on
    /// Go's zero-value defaults).
    fn snapshot_body(last_event_seq: u64, streaming: bool, messages: &str) -> String {
        format!(
            r#"{{"id":"s","title":"","created_at":"2026-01-01T00:00:00Z","messages":{messages},"tools_approved":false,"input_tokens":0,"output_tokens":0,"streaming":{streaming},"last_event_seq":{last_event_seq},"cost":0}}"#
        )
    }

    /// Go `httptest.Server`: axum on an ephemeral port (mirrors
    /// `client/tests.rs`, whose helpers are private to that module).
    struct TestServer {
        url: String,
        task: tokio::task::JoinHandle<()>,
    }

    impl TestServer {
        async fn start<F, Fut>(handler: F) -> TestServer
        where
            F: Fn(Request) -> Fut + Clone + Send + Sync + 'static,
            Fut: Future<Output = Response> + Send + 'static,
        {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let app = axum::Router::new().fallback(handler);
            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            TestServer { url, task }
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn frame(data: &str) -> Vec<u8> {
        format!("data: {data}\n\n").into_bytes()
    }

    fn id_frame(id: u64, data: &str) -> Vec<u8> {
        format!("id: {id}\ndata: {data}\n\n").into_bytes()
    }

    /// SSE response that ends (EOF) after `frames` — the Go handlers that
    /// simply return.
    fn sse_response(frames: Vec<Vec<u8>>) -> Response {
        let stream = futures::stream::iter(frames).map(Ok::<_, Infallible>);
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(stream))
            .unwrap()
    }

    /// SSE response that holds the connection open after `frames` (Go: the
    /// handler blocks on the request context).
    fn sse_response_hold(frames: Vec<Vec<u8>>) -> Response {
        let stream = futures::stream::iter(frames)
            .map(Ok::<_, Infallible>)
            .chain(futures::stream::pending::<Result<Vec<u8>, Infallible>>());
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(stream))
            .unwrap()
    }

    /// A body that never yields: signals `stopped` when the connection goes
    /// away (Go: the handler blocks on `<-req.Context().Done()`, then closes
    /// the stopped channel). Hyper drops the body when the client leaves.
    struct HoldOpen {
        stopped: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    }

    impl futures::Stream for HoldOpen {
        type Item = Result<Vec<u8>, Infallible>;

        fn poll_next(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> Poll<Option<Self::Item>> {
            Poll::Pending
        }
    }

    impl Drop for HoldOpen {
        fn drop(&mut self) {
            if let Some(stopped) = self.stopped.take() {
                let _ = stopped.send(());
            }
        }
    }

    /// Go asserts inside request handlers; a panic there would abort the
    /// connection, so violations are recorded and asserted empty afterwards.
    fn violation(violations: &Mutex<Vec<String>>, msg: String) {
        violations.lock().unwrap().push(msg);
    }

    fn header(req: &Request, name: &str) -> String {
        req.headers()
            .get(name)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("")
            .to_string()
    }

    /// Bounded wait for a `Notify`+flag pair (race-free: enable the notified
    /// future before re-checking the flag). Go: `select` + `time.After`.
    async fn wait_for_flag(set: &AtomicBool, notify: &tokio::sync::Notify, what: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !set.load(Ordering::SeqCst) {
            let fut = notify.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            if set.load(Ordering::SeqCst) {
                break;
            }
            if tokio::time::timeout_at(deadline, fut.as_mut())
                .await
                .is_err()
            {
                panic!("timed out waiting for {what}");
            }
        }
    }

    /// Handler-side wait without a deadline (the stream dies with the
    /// connection, so a missed notify cannot hang the test forever).
    async fn wait_flag_forever(set: &AtomicBool, notify: &tokio::sync::Notify) {
        while !set.load(Ordering::SeqCst) {
            let fut = notify.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            if set.load(Ordering::SeqCst) {
                break;
            }
            fut.as_mut().await;
        }
    }

    /// Go `background := make(chan agentruntime.Event, N);
    /// rt.OnBackgroundEvent(func(e agentruntime.Event) { background <- e })`.
    fn background_sink(rt: &RemoteRuntime) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        rt.on_background_event(Some(Arc::new(move |event: Event| {
            let _ = tx.send(event);
        })));
        rx
    }

    /// Go `drainEvents`: non-blocking drain.
    fn drain_events(rx: &mut mpsc::UnboundedReceiver<Event>) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    // -----------------------------------------------------------------------
    // Go test ports: run stream / MCP prompts
    // -----------------------------------------------------------------------

    /// Go TestRuntime_RunStream_TracksSubmissionsPerSession: the submitted
    /// ledger is keyed per session — switching sessions does not double-submit.
    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_run_stream_tracks_submissions_per_session() {
        let (rt, client) = new_recording_runtime();
        let mut first = Session::new().with_id("s1");
        let mut second = Session::new().with_id("s2");

        run_turn(&rt, &mut first, &["a1"]).await;
        run_turn(&rt, &mut second, &["b1"]).await;
        run_turn(&rt, &mut first, &["a2"]).await;

        assert_eq!(
            submitted_contents(&client.got_messages.lock().unwrap()),
            vec![
                vec!["a1".to_string()],
                vec!["b1".to_string()],
                vec!["a2".to_string()]
            ]
        );
    }

    /// Go TestRuntime_CurrentMCPPrompts: pins the JSON-decoded-map conversion —
    /// prompts arrive as nested `Value`s (the HTTP client's decode shape), so a
    /// plain type assertion would silently drop every prompt. Go's
    /// `mcpPromptsClient` embedding becomes the configurable `mcp_prompts`
    /// field on the recording client.
    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_current_mcp_prompts() {
        let (rt, client) = new_recording_runtime();
        *client.mcp_prompts.lock().unwrap() = serde_json::json!({
            "review": {
                "name": "review",
                "description": "Review code",
                "arguments": [
                    {"name": "path", "description": "File to review", "required": true}
                ],
            }
        })
        .as_object()
        .unwrap()
        .clone();
        rt.seed_session_id("session-1");

        let prompts = rt.current_mcp_prompts(&Context::background());
        assert_eq!(prompts.len(), 1);
        let review = prompts.get("review").expect("review prompt");
        assert_eq!(review.name, "review");
        assert_eq!(review.description, "Review code");
        assert_eq!(review.arguments.len(), 1);
        assert_eq!(review.arguments[0].name, "path");
        assert!(review.arguments[0].required);
    }

    // -----------------------------------------------------------------------
    // Go test ports: remoteMessageHistory
    // -----------------------------------------------------------------------

    /// Go TestRemoteMessageHistoryRejectsUnsafeRecovery: recovery refuses to
    /// replay when IDs are missing or saved text no longer extends what was
    /// delivered.
    #[test]
    fn history_rejects_unsafe_recovery() {
        let cases: Vec<(&str, Event, &str, &str)> = vec![
            (
                "unidentified delivered message",
                Event::agent_choice("root", "s", "partial", ""),
                "id",
                "partial final",
            ),
            (
                "unidentified saved message",
                Event::agent_choice("root", "s", "partial", "id"),
                "",
                "partial final",
            ),
            (
                "changed prefix",
                Event::agent_choice("root", "s", "partial", "id"),
                "id",
                "rewritten final",
            ),
        ];
        for (name, delivered, saved_id, saved) in cases {
            let history = RemoteMessageHistory::new(vec![]);
            assert!(history.deliver(delivered, |_| true), "{name}");
            let snapshot = snapshot_response(
                "s",
                0,
                Some(vec![
                    assistant_message("new", "must not partially replay"),
                    assistant_message(saved_id, saved),
                ]),
            );
            let mut got = Vec::new();
            let err = history
                .reconcile(&snapshot, |event| {
                    got.push(event);
                    true
                })
                .expect_err(name);
            assert!(got.is_empty(), "{name}: {err}");
        }
    }

    /// Go TestRemoteMessageHistoryPreservesKnownSubSessionScope: a scoped
    /// (sub-session) answer keeps its scope through recovery.
    #[test]
    fn history_preserves_known_sub_session_scope() {
        let history = RemoteMessageHistory::new(vec![]);
        assert!(history.deliver(
            Event::agent_choice("worker", "child", "partial ", "id"),
            |_| true
        ));
        let mut saved = assistant_message("id", "partial final");
        saved.agent_name = "worker".into();
        let snapshot = snapshot_response("parent", 0, Some(vec![saved]));
        let mut got = Vec::new();
        history
            .reconcile(&snapshot, |event| {
                got.push(event);
                true
            })
            .unwrap();
        assert_eq!(got.len(), 1);
        match &got[0] {
            Event::AgentChoice {
                session_id,
                content,
                message_id,
                ..
            } => {
                assert_eq!(session_id, "child");
                assert_eq!(content, "final");
                assert_eq!(message_id, "id");
            }
            other => panic!("expected AgentChoice, got {other:?}"),
        }
    }

    /// Go TestRemoteMessageHistoryDeduplicatesElicitationEitherDeliveryOrder:
    /// whichever delivery path (foreground or background) records an
    /// elicitation first, the other copy is suppressed.
    #[test]
    fn history_deduplicates_elicitation_either_delivery_order() {
        for id in ["foreground-first", "background-first"] {
            let history = RemoteMessageHistory::new(vec![]);
            let mut deliveries = 0;
            for _ in 0..2 {
                assert!(history.deliver(elicitation_request(id), |_event| {
                    deliveries += 1;
                    true
                }));
            }
            assert_eq!(deliveries, 1);
        }
    }

    /// Go TestRemoteMessageHistoryRejectsDuplicateSnapshotIDs.
    #[test]
    fn history_rejects_duplicate_snapshot_ids() {
        let history = RemoteMessageHistory::new(vec![]);
        let snapshot = snapshot_response(
            "s",
            0,
            Some(vec![
                assistant_message("id", "first"),
                assistant_message("id", "second"),
            ]),
        );
        let mut got = Vec::new();
        assert!(history
            .reconcile(&snapshot, |event| {
                got.push(event);
                true
            })
            .is_err());
        assert!(got.is_empty());
    }

    /// Go TestRemoteMessageHistoryUsesVisibleContent: tool-call content is
    /// invisible for dedup/reconcile purposes; only visible text counts.
    #[test]
    fn history_uses_visible_content() {
        let history = RemoteMessageHistory::new(vec![
            assistant_message("old", "visible<tool_call>PRIVATE"),
            assistant_message("hidden", "<tool_call>PRIVATE"),
        ]);
        {
            let state = history.state.lock().unwrap();
            assert!(state.complete.contains("old"));
            assert!(
                !state.complete.contains("hidden"),
                "hidden-only text must not mask later visible chunks"
            );
            assert!(
                state.content.is_empty(),
                "baseline needs IDs, not copies of old answers"
            );
        }
        assert!(history.deliver(
            Event::agent_choice("root", "s", "answer<tool_call>PRIVATE", "new"),
            |_| true
        ));
        let snapshot = snapshot_response(
            "s",
            0,
            Some(vec![
                assistant_message("old", "visible<tool_call>PRIVATE"),
                assistant_message("new", "answer<tool_call>PRIVATE MORE"),
                assistant_message("recovered", "safe<tool_call>SECRET"),
            ]),
        );
        let mut got = Vec::new();
        history
            .reconcile(&snapshot, |event| {
                got.push(event);
                true
            })
            .unwrap();
        assert_eq!(got.len(), 1);
        match &got[0] {
            Event::AgentChoice { content, .. } => assert_eq!(content, "safe"),
            other => panic!("expected AgentChoice, got {other:?}"),
        }
        {
            let state = history.state.lock().unwrap();
            assert!(
                state.content.is_empty(),
                "finalized answers retain only dedup IDs"
            );
        }
    }

    /// Go TestRemoteMessageHistoryRetentionFailsClosed: overflow disables
    /// recovery instead of forgetting IDs (forgotten IDs must never cause
    /// blind replay).
    #[test]
    fn history_retention_fails_closed() {
        let history = RemoteMessageHistory::new(vec![]);
        for i in 0..(REMOTE_HISTORY_MAX_MESSAGES + 2) {
            assert!(history.deliver(
                Event::agent_choice("root", "s", "answer", &i.to_string()),
                |_| true
            ));
        }
        {
            let state = history.state.lock().unwrap();
            assert!(state.content.is_empty());
            assert!(state.sessions.is_empty());
            assert_eq!(state.bytes, 0);
        }
        let snapshot = snapshot_response("s", 0, None);
        let mut got = Vec::new();
        let err = history
            .reconcile(&snapshot, |event| {
                got.push(event);
                true
            })
            .expect_err("retention must fail closed");
        assert!(
            err.to_string().contains("retention limit"),
            "unexpected error: {err}"
        );
        assert!(
            got.is_empty(),
            "forgotten IDs must never cause blind replay"
        );
    }

    /// Go TestRemoteMessageHistoryReleasesStoppedTextAndKeepsNestedScope: a
    /// root stop finalizes only the root scope; nested streams keep their
    /// partial text.
    #[test]
    fn history_releases_stopped_text_and_keeps_nested_scope() {
        let history = RemoteMessageHistory::new(vec![]);
        let events = vec![
            Event::agent_choice("root", "s", "answer", "root"),
            Event::agent_choice("root", "s", "<tool_call>PRIVATE", "hidden"),
            Event::agent_choice("worker", "child", "partial", "child"),
            Event::stream_stopped("s", "root", "", None),
        ];
        for event in events {
            assert!(history.deliver(event, |_| true));
        }
        let state = history.state.lock().unwrap();
        assert!(state.complete.contains("root"));
        assert!(!state.complete.contains("hidden"));
        assert!(
            !state.content.contains_key("root"),
            "parent stop cannot finalize a nested stream"
        );
        assert!(!state.content.contains_key("hidden"));
        assert!(
            state.content.contains_key("child"),
            "parent stop cannot finalize a nested stream"
        );
        assert_eq!(state.bytes, "partial".len());
    }

    /// Go TestRemoteMessageHistoryNestedStopDoesNotCompleteOuterMessage: a
    /// nested stop only decrements depth; the outer message completes on the
    /// root stop, and the appended suffix is delivered.
    #[test]
    fn history_nested_stop_does_not_complete_outer_message() {
        let history = RemoteMessageHistory::new(vec![]);
        let events = vec![
            Event::stream_started("s", "root"),
            Event::stream_started("s", "worker"),
            Event::agent_choice("root", "s", "partial", "id"),
            Event::stream_stopped("s", "worker", "", None),
        ];
        for event in events {
            assert!(history.deliver(event, |_| true));
        }
        assert!(!history.state.lock().unwrap().complete.contains("id"));
        let mut got = Vec::new();
        assert!(
            history.deliver(Event::agent_choice("root", "s", " final", "id"), |event| {
                got.push(event);
                true
            })
        );
        assert_eq!(got.len(), 1);
        assert!(history.deliver(Event::stream_stopped("s", "root", "", None), |_| true));
        let state = history.state.lock().unwrap();
        assert!(state.complete.contains("id"));
        assert!(state.content.is_empty());
        assert!(state.stream_depth.is_empty());
    }

    /// Go TestRemoteMessageHistoryElicitationRetentionDoesNotPermitDuplicates:
    /// at the elicitation retention limit, an unknown request is refused with
    /// an error event (it cannot bypass bounded duplicate protection) and the
    /// retained set stays bounded.
    #[test]
    fn history_elicitation_retention_does_not_permit_duplicates() {
        let history = RemoteMessageHistory::new(vec![]);
        {
            let mut state = history.state.lock().unwrap();
            for i in 0..REMOTE_HISTORY_MAX_ELICITATIONS {
                state.elicitations.insert(i.to_string());
            }
        }
        let mut got = Vec::new();
        assert!(!history.deliver(elicitation_request("overflow"), |event| {
            got.push(event);
            true
        }));
        assert_eq!(got.len(), 1);
        assert!(
            matches!(got[0], Event::Error { .. }),
            "unknown request cannot bypass bounded duplicate protection"
        );
        assert_eq!(
            history.state.lock().unwrap().elicitations.len(),
            REMOTE_HISTORY_MAX_ELICITATIONS
        );
    }

    /// Go TestRemoteMessageHistoryBoundsUnmatchedStreamStarts: unmatched
    /// stream starts are bounded; overflow fails closed so recovery never
    /// replays messages.
    #[test]
    fn history_bounds_unmatched_stream_starts() {
        let history = RemoteMessageHistory::new(vec![]);
        for _ in 0..(REMOTE_HISTORY_MAX_MESSAGES + 2) {
            assert!(history.deliver(Event::stream_started("s", "root"), |_| true));
        }
        assert!(history.state.lock().unwrap().stream_depth.is_empty());
        let snapshot = snapshot_response("s", 0, None);
        let err = history
            .reconcile(&snapshot, |_event| {
                panic!("overflowed history must not replay messages")
            })
            .expect_err("retention limit");
        assert!(
            err.to_string().contains("retention limit"),
            "unexpected error: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // Go test ports: background subscription seams
    // -----------------------------------------------------------------------

    /// Go `rt.background = sub`: installs the subscription directly.
    fn install_subscription(rt: &RemoteRuntime, subscription: Arc<RemoteEventSubscription>) {
        rt.inner.background.lock().unwrap().subscription = Some(subscription);
    }

    /// Go TestRuntimeRetiredBackgroundSubscriptionDoesNotEmit: retiring the
    /// background events cancels and drops the subscription; a retired
    /// subscription delivers nothing to the handler.
    #[tokio::test(flavor = "multi_thread")]
    async fn retired_background_subscription_does_not_emit() {
        let (rt, _client) = new_recording_runtime();
        let cancel = CancellationToken::new();
        let sub = Arc::new(RemoteEventSubscription {
            cancel: cancel.clone(),
            session_id: "old".into(),
            history: RemoteMessageHistory::new(vec![]),
        });
        install_subscription(&rt, Arc::clone(&sub));
        let delivered = Arc::new(Mutex::new(Vec::new()));
        {
            let delivered = Arc::clone(&delivered);
            rt.on_background_event(Some(Arc::new(move |event: Event| {
                delivered.lock().unwrap().push(event);
            })));
        }

        rt.retire_background_events();
        assert!(cancel.is_cancelled());

        rt.inner.emit_background_event(
            &sub,
            Event::agent_choice("root", "old", "OLD-ANSWER", "old"),
        );
        assert!(delivered.lock().unwrap().is_empty());
        assert!(rt.inner.background.lock().unwrap().subscription.is_none());
    }

    /// Go TestRuntimeRecoveryStopsReplayAfterRetirement: the captured handler
    /// retires mid-recovery; it must not receive the rest of a retired
    /// snapshot.
    #[tokio::test(flavor = "multi_thread")]
    async fn recovery_stops_replay_after_retirement() {
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![ruagent_config::latest::AgentConfig {
            name: "test".to_string(),
            ..Default::default()
        }]);
        let client = Arc::new(RunStreamRecordingClient::new(cfg));
        *client.snapshot.lock().unwrap() = Some(snapshot_response(
            "s",
            0,
            Some(vec![
                assistant_message("first", "first"),
                assistant_message("second", "stale"),
            ]),
        ));
        let rt = RemoteRuntime::new(client);
        let sub = Arc::new(RemoteEventSubscription {
            cancel: CancellationToken::new(),
            session_id: "s".into(),
            history: RemoteMessageHistory::new(vec![]),
        });
        install_subscription(&rt, Arc::clone(&sub));
        let got = Arc::new(Mutex::new(Vec::new()));
        {
            // Go: rt.RetireBackgroundEvents() inside the handler.
            let got = Arc::clone(&got);
            let inner = Arc::clone(&rt.inner);
            rt.on_background_event(Some(Arc::new(move |event: Event| {
                got.lock().unwrap().push(event);
                let mut bg = inner.background.lock().unwrap();
                if let Some(subscription) = bg.subscription.take() {
                    subscription.cancel.cancel();
                }
            })));
        }

        let err = rt
            .inner
            .reconcile_idle_snapshot(&Context::background(), &sub)
            .await
            .expect_err("retired mid-recovery");
        assert!(
            err.to_string().contains("context canceled"),
            "unexpected error: {err}"
        );
        assert_eq!(
            got.lock().unwrap().len(),
            1,
            "captured handler must not receive the rest of a retired snapshot"
        );
        match &got.lock().unwrap()[0] {
            Event::AgentChoice { content, .. } => assert_eq!(content, "first"),
            other => panic!("expected AgentChoice, got {other:?}"),
        };
    }

    /// Go TestRuntimeFailedBackgroundSubscriptionCanRestart: a terminal (403)
    /// open failure surfaces as an error event and clears the subscription; a
    /// later start re-subscribes successfully.
    #[tokio::test(flavor = "multi_thread")]
    async fn failed_background_subscription_can_restart() {
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![ruagent_config::latest::AgentConfig {
            name: "test".to_string(),
            ..Default::default()
        }]);
        let client = Arc::new(RunStreamRecordingClient::new(cfg));
        *client.snapshot.lock().unwrap() = Some(snapshot_response("s", 0, None));
        *client.open_err.lock().unwrap() = Some(anyhow::Error::new(SessionEventHttpError {
            status: 403,
            body: String::new(),
        }));
        let rt = RemoteRuntime::new(client.clone());
        let mut background = background_sink(&rt);

        let ctx = Context::background();
        rt.inner.clone().start_background_events(&ctx, "s").await;
        let event = tokio::time::timeout(Duration::from_secs(2), background.recv())
            .await
            .expect("subscription did not fail")
            .expect("background channel closed");
        assert!(
            matches!(event, Event::Error { .. }),
            "expected an error event, got {event:?}"
        );
        // Go: require.Eventually(rt.background == nil, 1s, 1ms).
        let cleared = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if rt.inner.background.lock().unwrap().subscription.is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        assert!(cleared.is_ok(), "subscription was not cleared");

        *client.open_err.lock().unwrap() = None;
        let (tx, rx) = mpsc::channel(1);
        tx.send(Event::warning("retry succeeded", "root"))
            .await
            .unwrap();
        drop(tx);
        *client.streams.lock().unwrap() = Some(rx);

        rt.inner.clone().start_background_events(&ctx, "s").await;
        let event = tokio::time::timeout(Duration::from_secs(2), background.recv())
            .await
            .expect("subscription did not restart")
            .expect("background channel closed");
        match event {
            Event::Warning { message, .. } => assert_eq!(message, "retry succeeded"),
            other => panic!("expected Warning, got {other:?}"),
        }
    }

    /// Go TestRuntimeRecoveryIsAnIdleResetNotAStop: idle recovery resets
    /// lifecycle state (one SessionRecovered) instead of emitting stops.
    #[tokio::test(flavor = "multi_thread")]
    async fn recovery_is_an_idle_reset_not_a_stop() {
        let mut cfg = Config::default();
        cfg.agents = Agents(vec![ruagent_config::latest::AgentConfig {
            name: "test".to_string(),
            ..Default::default()
        }]);
        let client = Arc::new(RunStreamRecordingClient::new(cfg));
        *client.snapshot.lock().unwrap() = Some(snapshot_response("s", 42, None));
        let rt = RemoteRuntime::new(client);
        let sub = Arc::new(RemoteEventSubscription {
            cancel: CancellationToken::new(),
            session_id: "s".into(),
            history: RemoteMessageHistory::new(vec![]),
        });
        install_subscription(&rt, Arc::clone(&sub));

        let depth = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
        let stops = Arc::new(AtomicUsize::new(0));
        let resets = Arc::new(AtomicUsize::new(0));
        {
            let (depth, stops, resets) =
                (Arc::clone(&depth), Arc::clone(&stops), Arc::clone(&resets));
            rt.on_background_event(Some(Arc::new(move |event: Event| match &event {
                Event::StreamStarted { session_id, .. } => {
                    *depth.lock().unwrap().entry(session_id.clone()).or_default() += 1;
                }
                Event::StreamStopped { session_id, .. } => {
                    stops.fetch_add(1, Ordering::SeqCst);
                    let mut depth = depth.lock().unwrap();
                    let entry = depth.entry(session_id.clone()).or_insert(0);
                    *entry = entry.saturating_sub(1);
                }
                Event::SessionRecovered { .. } => {
                    resets.fetch_add(1, Ordering::SeqCst);
                    depth.lock().unwrap().clear();
                }
                _ => {}
            })));
        }

        for id in ["s", "s", "child"] {
            rt.inner
                .emit_background_event(&sub, Event::stream_started(id, "root"));
        }
        assert_eq!(depth.lock().unwrap().get("s"), Some(&2));

        rt.inner
            .reconcile_idle_snapshot(&Context::background(), &sub)
            .await
            .unwrap();
        assert!(
            depth.lock().unwrap().is_empty(),
            "one boundary resets all nested starts lost to the gap"
        );
        assert_eq!(resets.load(Ordering::SeqCst), 1);
        assert_eq!(
            stops.load(Ordering::SeqCst),
            0,
            "recovery cannot trigger queued stop actions"
        );
    }

    // -----------------------------------------------------------------------
    // Go test ports: httptest-backed background flows (axum on ephemeral ports)
    // -----------------------------------------------------------------------

    /// Go TestRuntime_BackgroundEventsSurviveTurnsWithoutReplayingHistory: the
    /// background subscription outlives turns; between turns it does not
    /// re-snapshot, skip pending events, or replay history; Close stops it.
    #[tokio::test(flavor = "multi_thread")]
    async fn background_events_survive_turns_without_replaying_history() {
        let runs = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(AtomicUsize::new(0));
        let subscriptions = Arc::new(AtomicUsize::new(0));
        let violations = Arc::new(Mutex::new(Vec::<String>::new()));
        let ready = Arc::new(AtomicBool::new(false));
        let ready_notify = Arc::new(tokio::sync::Notify::new());
        let recall = Arc::new(AtomicBool::new(false));
        let recall_notify = Arc::new(tokio::sync::Notify::new());
        let (stopped_tx, mut stopped_rx) = tokio::sync::mpsc::unbounded_channel();

        let state = (
            Arc::clone(&runs),
            Arc::clone(&snapshots),
            Arc::clone(&subscriptions),
            Arc::clone(&violations),
            Arc::clone(&ready),
            Arc::clone(&ready_notify),
            Arc::clone(&recall),
            Arc::clone(&recall_notify),
            stopped_tx.clone(),
        );
        let srv = TestServer::start(move |req: Request| {
            let (
                runs,
                snapshots,
                subscriptions,
                violations,
                ready,
                ready_notify,
                recall,
                recall_notify,
                stopped_tx,
            ) = state.clone();
            async move {
                let path = req.uri().path().to_string();
                if path.ends_with("/snapshot") {
                    snapshots.fetch_add(1, Ordering::SeqCst);
                    return Response::builder()
                        .header("content-type", "application/json")
                        .body(Body::from(snapshot_body(12, false, "[]")))
                        .unwrap();
                }
                if path.ends_with("/events") {
                    subscriptions.fetch_add(1, Ordering::SeqCst);
                    let cursor = header(&req, "last-event-id");
                    if cursor != "12" {
                        violation(
                            &violations,
                            format!("Last-Event-ID = {cursor:?}, want \"12\""),
                        );
                    }
                    ready.store(true, Ordering::SeqCst);
                    ready_notify.notify_waiters();
                    // Go: block until deliverRecall is closed, write the
                    // recall frame, then hold until the client disconnects.
                    let body = futures::stream::once(async move {
                        wait_flag_forever(&recall, &recall_notify).await;
                        Ok::<Vec<u8>, Infallible>(id_frame(
                            13,
                            r#"{"type":"agent_choice","message_id":"recall","content":"recall answer"}"#,
                        ))
                    })
                    .chain(HoldOpen {
                        stopped: Some(stopped_tx),
                    });
                    return Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(body))
                        .unwrap();
                }
                if req.method() == axum::http::Method::POST {
                    let run = runs.fetch_add(1, Ordering::SeqCst) + 1;
                    let taken = snapshots.load(Ordering::SeqCst);
                    if taken != 1 {
                        violation(
                            &violations,
                            format!(
                                "run {run}: snapshots = {taken}, want 1 (cursor must be taken before RunAgent)"
                            ),
                        );
                    }
                    return sse_response(vec![
                        frame(r#"{"type":"agent_choice","message_id":"foreground","content":"foreground answer"}"#),
                        frame(r#"{"type":"stream_stopped"}"#),
                    ]);
                }
                Response::builder().status(404).body(Body::empty()).unwrap()
            }
        })
        .await;

        let client = crate::remote::client::new_client(&srv.url, []).unwrap();
        let rt = RemoteRuntime::new(Arc::new(client));
        let mut background = background_sink(&rt);

        let mut sess = Session::new().with_id("s");
        run_turn(&rt, &mut sess, &["first"]).await;
        // Go: cancel() the turn context — the subscription is detached from
        // the run context (Go: WithCancel(WithoutCancel(ctx))), so dropping
        // the turn context changes nothing.

        wait_for_flag(&ready, &ready_notify, "background subscription to connect").await;

        recall.store(true, Ordering::SeqCst);
        recall_notify.notify_waiters();
        let event = tokio::time::timeout(Duration::from_secs(2), background.recv())
            .await
            .expect("idle recall was not delivered")
            .expect("background channel closed");
        match event {
            Event::AgentChoice { content, .. } => assert_eq!(content, "recall answer"),
            other => panic!("got {other:?}"),
        }

        run_turn(&rt, &mut sess, &[]).await;
        assert_eq!(
            runs.load(Ordering::SeqCst),
            2,
            "subscription must not spawn extra runs"
        );
        assert_eq!(
            snapshots.load(Ordering::SeqCst),
            1,
            "do not re-snapshot and skip pending events between turns"
        );
        assert_eq!(subscriptions.load(Ordering::SeqCst), 1);
        assert!(
            drain_events(&mut background).is_empty(),
            "foreground answers must not also reach the background sink"
        );

        rt.close().unwrap();
        let stopped = tokio::time::timeout(Duration::from_secs(2), stopped_rx.recv())
            .await
            .expect("Close did not stop background subscription");
        assert!(stopped.is_some());

        let violations = violations.lock().unwrap();
        assert!(violations.is_empty(), "handler violations: {violations:?}");
    }

    /// Go TestRuntime_BackgroundSubscriptionWaitsForEventLogAndDeliversElicitationOnce:
    /// /events may 404 until the first turn enables the event log; the
    /// subscription retries, and foreground/background copies of the same
    /// elicitation are delivered exactly once.
    #[tokio::test(flavor = "multi_thread")]
    async fn background_subscription_waits_for_event_log_and_delivers_elicitation_once() {
        let log_available = Arc::new(AtomicBool::new(false));
        let attempts = Arc::new(AtomicUsize::new(0));
        let runs = Arc::new(AtomicUsize::new(0));
        let violations = Arc::new(Mutex::new(Vec::<String>::new()));

        let state = (
            Arc::clone(&log_available),
            Arc::clone(&attempts),
            Arc::clone(&runs),
            Arc::clone(&violations),
        );
        let srv = TestServer::start(move |req: Request| {
            let (log_available, attempts, runs, violations) = state.clone();
            async move {
                let path = req.uri().path().to_string();
                if path.ends_with("/snapshot") {
                    return Response::builder()
                        .header("content-type", "application/json")
                        .body(Body::from(snapshot_body(0, false, "[]")))
                        .unwrap();
                }
                if path.ends_with("/events") {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    let cursor = header(&req, "last-event-id");
                    if cursor != "0" {
                        violation(
                            &violations,
                            format!("Last-Event-ID = {cursor:?}, want \"0\""),
                        );
                    }
                    if !log_available.load(Ordering::SeqCst) {
                        // Go: the log does not exist until the POST enables it.
                        return Response::builder().status(404).body(Body::empty()).unwrap();
                    }
                    return sse_response(vec![
                        // Rust's frozen ElicitationRequest requires `message`
                        // (Go's lenient decode zero-fills the omitted field).
                        id_frame(
                            1,
                            r#"{"type":"elicitation_request","message":"","elicitation_id":"eid"}"#,
                        ),
                        id_frame(2, r#"{"type":"session_exited"}"#),
                    ]);
                }
                if req.method() == axum::http::Method::POST {
                    runs.fetch_add(1, Ordering::SeqCst);
                    // Go: assert.Eventually(attempts > 0, 2s, 1ms) — POST can
                    // enable the log as soon as the attempt is published.
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                    while attempts.load(Ordering::SeqCst) == 0
                        && tokio::time::Instant::now() < deadline
                    {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    if attempts.load(Ordering::SeqCst) == 0 {
                        violation(&violations, "no /events attempt within 2s".into());
                    }
                    log_available.store(true, Ordering::SeqCst);
                    return sse_response(vec![
                        frame(
                            r#"{"type":"elicitation_request","message":"","elicitation_id":"eid"}"#,
                        ),
                        frame(r#"{"type":"stream_stopped"}"#),
                    ]);
                }
                Response::builder().status(404).body(Body::empty()).unwrap()
            }
        })
        .await;

        let client = crate::remote::client::new_client(&srv.url, []).unwrap();
        let rt = RemoteRuntime::new(Arc::new(client));
        let mut background = background_sink(&rt);

        // Go collects the foreground events, so the run is drained here
        // instead of via run_turn.
        let mut sess = Session::new().with_id("s");
        sess.add_message(SessionMessage::user("first"));
        let ctx = Context::background();
        let shared_sess: SharedSession = Arc::new(std::sync::RwLock::new(sess.clone()));
        let mut rx = rt.run_stream(&ctx, shared_sess);
        let mut requests: Vec<String> = Vec::new();
        while let Some(event) = rx.recv().await {
            if let Event::ElicitationRequest { elicitation_id, .. } = &event {
                requests.push(elicitation_id.clone());
            }
        }

        // Go: require.Eventually(rt.background == nil, 3s, 1ms) — the
        // session_exited frame ends the stream and clears the subscription.
        let cleared = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if rt.inner.background.lock().unwrap().subscription.is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        assert!(cleared.is_ok(), "background subscription was not cleared");

        // Go: select with a default — the background copy (if the
        // foreground had not already deduped it) arrives here.
        if let Ok(Some(Event::ElicitationRequest { elicitation_id, .. })) =
            tokio::time::timeout(Duration::from_secs(1), background.recv())
                .await
                .as_ref()
        {
            requests.push(elicitation_id.clone());
        }
        assert_eq!(
            requests.len(),
            1,
            "foreground/background copies must be delivered once"
        );
        assert_eq!(requests[0], "eid");
        assert!(drain_events(&mut background).is_empty());
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert!(attempts.load(Ordering::SeqCst) >= 2);
        let violations = violations.lock().unwrap();
        assert!(violations.is_empty(), "handler violations: {violations:?}");
    }

    /// Go TestRuntime_BackgroundGapReconcilesSavedTextWithoutReplay: a gap in
    /// the event log recovers through an idle snapshot — append-only suffixes
    /// only, never a blind replay of overlapping or unrecoverable rows.
    #[tokio::test(flavor = "multi_thread")]
    async fn background_gap_reconciles_saved_text_without_replay() {
        let runs = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(AtomicUsize::new(0));
        let subscriptions = Arc::new(AtomicUsize::new(0));
        let violations = Arc::new(Mutex::new(Vec::<String>::new()));
        let foreground_done = Arc::new(AtomicBool::new(false));
        let foreground_notify = Arc::new(tokio::sync::Notify::new());
        let stream_ready = Arc::new(AtomicBool::new(false));
        let stream_ready_notify = Arc::new(tokio::sync::Notify::new());

        let state = (
            Arc::clone(&runs),
            Arc::clone(&snapshots),
            Arc::clone(&subscriptions),
            Arc::clone(&violations),
            Arc::clone(&foreground_done),
            Arc::clone(&foreground_notify),
            Arc::clone(&stream_ready),
            Arc::clone(&stream_ready_notify),
        );
        let srv = TestServer::start(move |req: Request| {
            let (
                runs,
                snapshots,
                subscriptions,
                violations,
                foreground_done,
                foreground_notify,
                stream_ready,
                stream_ready_notify,
            ) = state.clone();
            async move {
                let path = req.uri().path().to_string();
                if path.ends_with("/snapshot") {
                    let n = snapshots.fetch_add(1, Ordering::SeqCst) + 1;
                    let body = if n == 1 {
                        snapshot_body(
                            10,
                            false,
                            r#"[{"agent_name":"root","message":{"role":"assistant","message_id":"old","content":"old answer"}}]"#,
                        )
                    } else {
                        // Snapshot/log overlap is possible; tool, tool-call,
                        // reasoning and implicit rows are unrecoverable.
                        snapshot_body(
                            30,
                            false,
                            concat!(
                                r#"[{"agent_name":"root","message":{"role":"assistant","message_id":"old","content":"old answer"}},"#,
                                r#"{"agent_name":"root","message":{"role":"assistant","message_id":"foreground","content":"foreground answer"}},"#,
                                r#"{"agent_name":"root","message":{"role":"assistant","message_id":"recall","content":"recall final","reasoning_content":"PRIVATE reasoning"}},"#,
                                r#"{"message":{"role":"tool","message_id":"tool","content":"PRIVATE tool output"}},"#,
                                r#"{"message":{"role":"assistant","message_id":"tool-call","content":"PRIVATE tool content","tool_calls":[{"id":"call","type":"function"}]}},"#,
                                r#"{"implicit":true,"message":{"role":"assistant","message_id":"implicit","content":"PRIVATE implicit"}}]"#
                            ),
                        )
                    };
                    return Response::builder()
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap();
                }
                if path.ends_with("/events") {
                    let n = subscriptions.fetch_add(1, Ordering::SeqCst) + 1;
                    let cursor = header(&req, "last-event-id");
                    if n == 1 {
                        if cursor != "10" {
                            violation(
                                &violations,
                                format!("first /events: Last-Event-ID = {cursor:?}, want \"10\""),
                            );
                        }
                        // Go: wait for foregroundDone, write the partial
                        // answer + gap (+ a blind-replay frame the client must
                        // never read: the gap terminates the stream), EOF.
                        let body = futures::stream::once(async move {
                            wait_flag_forever(&foreground_done, &foreground_notify).await;
                            Ok::<Vec<u8>, Infallible>(
                                [
                                    id_frame(
                                        11,
                                        r#"{"type":"agent_choice","message_id":"recall","content":"recall "}"#,
                                    ),
                                    frame(r#"{"type":"gap"}"#),
                                    id_frame(
                                        20,
                                        r#"{"type":"agent_choice","message_id":"recall","content":"blind replay"}"#,
                                    ),
                                ]
                                .concat(),
                            )
                        });
                        return Response::builder()
                            .header("content-type", "text/event-stream")
                            .body(Body::from_stream(body))
                            .unwrap();
                    }
                    if cursor != "30" {
                        violation(
                            &violations,
                            format!("second /events: Last-Event-ID = {cursor:?}, want \"30\""),
                        );
                    }
                    // The completed ID must not append twice; the stream holds
                    // until the client disconnects.
                    stream_ready.store(true, Ordering::SeqCst);
                    stream_ready_notify.notify_waiters();
                    return sse_response_hold(vec![
                        id_frame(
                            31,
                            r#"{"type":"agent_choice","message_id":"recall","content":"recall final"}"#,
                        ),
                        id_frame(
                            32,
                            r#"{"type":"agent_choice","message_id":"later","content":"later answer"}"#,
                        ),
                    ]);
                }
                if req.method() == axum::http::Method::POST {
                    runs.fetch_add(1, Ordering::SeqCst);
                    return sse_response(vec![
                        frame(r#"{"type":"agent_choice","message_id":"foreground","content":"foreground answer"}"#),
                        frame(r#"{"type":"stream_stopped","session_id":"s"}"#),
                    ]);
                }
                Response::builder().status(404).body(Body::empty()).unwrap()
            }
        })
        .await;

        let client = crate::remote::client::new_client(&srv.url, []).unwrap();
        let rt = RemoteRuntime::new(Arc::new(client));
        let mut background = background_sink(&rt);

        let mut sess = Session::new().with_id("s");
        run_turn(&rt, &mut sess, &[]).await;
        foreground_done.store(true, Ordering::SeqCst);
        foreground_notify.notify_waiters();

        wait_for_flag(
            &stream_ready,
            &stream_ready_notify,
            "gap recovery to reconnect",
        )
        .await;

        let mut choices: Vec<Event> = Vec::new();
        let mut recovered = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while choices.len() < 3 {
            tokio::select! {
                received = background.recv() => {
                    let Some(event) = received else {
                        panic!("background channel closed before reconciliation");
                    };
                    if let Event::AgentChoice { .. } = &event {
                        choices.push(event);
                    } else if let Event::Warning { message, .. } = &event {
                        assert!(message.contains("gap"), "unexpected warning: {message}");
                    } else if let Event::SessionRecovered { session_id, .. } = &event {
                        recovered += 1;
                        assert_eq!(session_id, "s");
                    } else {
                        panic!("unexpected event {event:?}");
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    panic!("saved final answer was not reconciled");
                }
            }
        }
        assert_eq!(
            recovered, 1,
            "idle recovery must reset lifecycle state exactly once"
        );
        match (&choices[0], &choices[1], &choices[2]) {
            (
                Event::AgentChoice { content: first, .. },
                Event::AgentChoice {
                    content: second,
                    message_id,
                    session_id,
                    ..
                },
                Event::AgentChoice { content: third, .. },
            ) => {
                assert_eq!(first, "recall ");
                assert_eq!(second, "final", "append only the missing suffix");
                assert_eq!(message_id, "recall");
                assert_eq!(session_id, "s");
                assert_eq!(third, "later answer");
            }
            other => panic!("expected AgentChoices, got {other:?}"),
        }
        assert!(drain_events(&mut background).is_empty());
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(snapshots.load(Ordering::SeqCst), 2);
        assert_eq!(subscriptions.load(Ordering::SeqCst), 2);
        let violations = violations.lock().unwrap();
        assert!(violations.is_empty(), "handler violations: {violations:?}");
    }

    /// Go TestRuntime_BackgroundGapWaitsForIdleAndCloseCancelsRecovery: the
    /// gap reconciler waits for an idle (non-streaming) snapshot and never
    /// advances the cursor from a running one; Close cancels the recovery.
    #[tokio::test(flavor = "multi_thread")]
    async fn background_gap_waits_for_idle_and_close_cancels_recovery() {
        let runs = Arc::new(AtomicUsize::new(0));
        let snapshots = Arc::new(AtomicUsize::new(0));
        let subscriptions = Arc::new(AtomicUsize::new(0));
        let recovering = Arc::new(AtomicBool::new(false));
        let recovering_notify = Arc::new(tokio::sync::Notify::new());
        let (recovery_stopped_tx, mut recovery_stopped_rx) = tokio::sync::mpsc::unbounded_channel();

        let state = (
            Arc::clone(&runs),
            Arc::clone(&snapshots),
            Arc::clone(&subscriptions),
            Arc::clone(&recovering),
            Arc::clone(&recovering_notify),
            recovery_stopped_tx.clone(),
        );
        let srv = TestServer::start(move |req: Request| {
            let (runs, snapshots, subscriptions, recovering, recovering_notify, recovery_stopped_tx) =
                state.clone();
            async move {
                let path = req.uri().path().to_string();
                if path.ends_with("/snapshot") {
                    let n = snapshots.fetch_add(1, Ordering::SeqCst) + 1;
                    match n {
                        1 => Response::builder()
                            .header("content-type", "application/json")
                            .body(Body::from(snapshot_body(0, false, "[]")))
                            .unwrap(),
                        2 => Response::builder()
                            .header("content-type", "application/json")
                            .body(Body::from(snapshot_body(
                                20,
                                true,
                                r#"[{"message":{"role":"assistant","message_id":"id","content":"not final"}}]"#,
                            )))
                            .unwrap(),
                        _ => {
                            // Go: close(recovering), block until the request
                            // context is done, then close(recoveryStopped).
                            recovering.store(true, Ordering::SeqCst);
                            recovering_notify.notify_waiters();
                            Response::builder()
                                .header("content-type", "application/json")
                                .body(Body::from_stream(HoldOpen {
                                    stopped: Some(recovery_stopped_tx),
                                }))
                                .unwrap()
                        }
                    }
                } else if path.ends_with("/events") {
                    subscriptions.fetch_add(1, Ordering::SeqCst);
                    sse_response(vec![frame(r#"{"type":"gap"}"#)])
                } else if req.method() == axum::http::Method::POST {
                    runs.fetch_add(1, Ordering::SeqCst);
                    sse_response(vec![frame(r#"{"type":"stream_stopped"}"#)])
                } else {
                    Response::builder().status(404).body(Body::empty()).unwrap()
                }
            }
        })
        .await;

        let client = crate::remote::client::new_client(&srv.url, []).unwrap();
        let rt = RemoteRuntime::new(Arc::new(client));
        let mut background = background_sink(&rt);

        let mut sess = Session::new().with_id("s");
        run_turn(&rt, &mut sess, &[]).await;

        wait_for_flag(&recovering, &recovering_notify, "an idle snapshot").await;
        rt.close().unwrap();
        let stopped = tokio::time::timeout(Duration::from_secs(2), recovery_stopped_rx.recv())
            .await
            .expect("Close did not cancel snapshot recovery");
        assert!(stopped.is_some());

        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(
            subscriptions.load(Ordering::SeqCst),
            1,
            "never advance the cursor from a running snapshot"
        );
        for event in drain_events(&mut background) {
            assert!(
                matches!(event, Event::Warning { .. }),
                "partial saved text must not be emitted, got {event:?}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // run_drain_test.go / title_supersession_test.go
    // -----------------------------------------------------------------------

    /// Go TestRemoteRuntime_RunCancelsAndDrainsStreamOnError (run_drain_test.go):
    /// the stream fails, waits for the caller's cancel, then floods more
    /// events than the buffer holds; only a consumer that cancels and drains
    /// lets the producer finish. Go uses synctest; the real clock suffices
    /// (no timers on the path).
    #[tokio::test(flavor = "multi_thread")]
    async fn remote_runtime_run_cancels_and_drains_stream_on_error() {
        let (rt, client) = new_recording_runtime();
        let done = Arc::new(AtomicBool::new(false));
        let producer_done = Arc::clone(&done);
        *client.run_script.lock().unwrap() = Some(Box::new(move |ctx: Context| {
            let (tx, rx) = mpsc::channel(1);
            tokio::spawn(async move {
                let _ = tx
                    .send(Event::Error {
                        session_id: String::new(),
                        error: "remote failure".into(),
                        code: String::new(),
                    })
                    .await;
                ctx.cancel.cancelled().await;
                for _ in 0..2 * crate::remote::DEFAULT_EVENT_CHANNEL_CAPACITY {
                    let _ = tx.send(Event::warning("trailing", "test")).await;
                }
                producer_done.store(true, Ordering::SeqCst);
            });
            rx
        }));
        let mut sess = Session::new();
        sess.add_message(SessionMessage::user("hi"));
        let sess: SharedSession = Arc::new(std::sync::RwLock::new(sess));

        let err = rt.run(&Context::background(), sess).await.unwrap_err();
        assert_eq!(err.to_string(), "remote failure");
        // The producer finishes once the forwarding task drained it; allow
        // the spawned tasks to settle (Go: synctest bubble quiescence).
        for _ in 0..200 {
            if done.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("Run returned without cancelling and draining its stream");
    }

    /// Go TestRemoteRuntime_ManualTitleProtectionAndEventOrdering
    /// (title_supersession_test.go).
    #[tokio::test(flavor = "multi_thread")]
    async fn remote_runtime_manual_title_protection_and_event_ordering() {
        use crate::api::TitleSource as ApiTitleSource;
        use ruagent_runtime::session::title::TitleSource;

        let (rt, client) = new_recording_runtime();
        let sess_id = "sess-title";
        rt.seed_session_id(sess_id);
        let sess: SharedSession = Arc::new(std::sync::RwLock::new(Session::new().with_id(sess_id)));
        let ctx = Context::background();

        // Failed PATCH must not mutate the local title or mark it manual.
        *client.title_resp.lock().unwrap() = Some(Err(anyhow!("network down")));
        assert!(rt
            .update_session_title(&ctx, &sess, "Manual Title")
            .await
            .is_err());
        assert_eq!(sess.read().unwrap().title_snapshot(), "");
        assert_eq!(
            sess.read().unwrap().title_state().source,
            TitleSource::Unset
        );

        // A successful PATCH adopts the server version and rejects delayed
        // auto titles on RunStream.
        *client.title_resp.lock().unwrap() = Some(Ok(UpdateSessionTitleResponse {
            id: sess_id.into(),
            title: "Manual Title".into(),
            title_version: 2,
            title_source: ApiTitleSource::Manual,
        }));
        rt.update_session_title(&ctx, &sess, "Manual Title")
            .await
            .unwrap();
        assert_eq!(sess.read().unwrap().title_snapshot(), "Manual Title");
        assert_eq!(sess.read().unwrap().title_state().version, 2);

        let title = |t: &str, version: i64, source: &str| Event::SessionTitle {
            ctx: AgentContext::new(""),
            session_id: sess_id.into(),
            title: t.into(),
            version,
            source: source.into(),
        };
        let stream_evs = vec![
            title("Delayed Auto V1", 1, "auto"),
            title("Unversioned Auto", 0, ""),
            title("", 0, ""), // spinner clear passes through
            Event::stream_stopped(sess_id, "root", "normal", None),
        ];
        *client.run_script.lock().unwrap() = Some(Box::new(move |_ctx: Context| {
            let (tx, rx) = mpsc::channel(stream_evs.len());
            for ev in stream_evs {
                tx.try_send(ev).unwrap();
            }
            rx
        }));
        sess.write()
            .unwrap()
            .add_message(SessionMessage::user("hi"));
        let mut rx = rt.run_stream(&ctx, Arc::clone(&sess));
        let mut titles = Vec::new();
        while let Some(ev) = rx.recv().await {
            if let Event::SessionTitle { title, .. } = ev {
                titles.push(title);
            }
        }
        assert_eq!(titles, vec![String::new()]);

        // Snapshot reconciliation adopts a newer manual version and rejects
        // a stale auto one.
        let snap = |t: &str, version: i64, source: ApiTitleSource| SessionSnapshotResponse {
            title: t.into(),
            title_version: version,
            title_source: source,
            ..snapshot_response(sess_id, 0, None)
        };
        assert!(rt
            .inner
            .record_snapshot_title(&snap("Manual V3", 3, ApiTitleSource::Manual)));
        assert!(!rt
            .inner
            .record_snapshot_title(&snap("Stale Auto", 4, ApiTitleSource::Auto)));
    }

    /// Go `GetSnapshots`/`Undo`/`Reset`/`AddMessageToSession`/
    /// `UpdateSessionMessage`/`AddSessionSummary`: every session-scoped
    /// call fails with "no active session" before a session is known.
    #[tokio::test(flavor = "multi_thread")]
    async fn session_scoped_calls_require_an_active_session() {
        let (rt, _client) = new_recording_runtime();
        let ctx = Context::background();
        let msg = SessionMessage::user("x");
        let errs = [
            rt.get_snapshots(&ctx).await.err().map(|e| e.to_string()),
            rt.undo(&ctx).await.err().map(|e| e.to_string()),
            rt.reset(&ctx).await.err().map(|e| e.to_string()),
            rt.add_message_to_session(&ctx, &msg)
                .await
                .err()
                .map(|e| e.to_string()),
            rt.update_session_message(&ctx, "1", &msg)
                .await
                .err()
                .map(|e| e.to_string()),
            rt.add_session_summary(&ctx, Item::default())
                .await
                .err()
                .map(|e| e.to_string()),
        ];
        for e in errs {
            assert_eq!(e.as_deref(), Some("no active session"));
        }
    }
}
