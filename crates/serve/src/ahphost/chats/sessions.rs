//! Port of `pkg/ahphost/chats/sessions.go`.

use std::sync::Arc;

use super::chat_actions::model_id;
use super::chat_commands::{AddChatError, DEFAULT_TITLE};
use super::clienttools::client_tool_list;
use super::runner::ChatRunner;
use super::sessionconfig::{resolve_session_values, session_config_schema, session_safety};
use super::state::{lock, SessionRef, CHAT_SCHEME, SESSION_SCHEME};
use super::Chats;
use crate::ahphost::protocol::{errorf, invalid_params, Error, HubError};
use crate::ahphost::types::{
    ActionType, CreateSessionParams, ErrorInfo, ListSessionsParams, ListSessionsResult, Message,
    ResolveSessionConfigParams, ResolveSessionConfigResult, SessionActiveClient,
    SessionConfigState, SessionCreationFailedAction, SessionLifecycle, SessionReadyAction,
    SessionState, SessionStatus, StateAction, ERROR_CODE_INTERNAL_ERROR,
    ERROR_CODE_PROVIDER_NOT_FOUND, ERROR_CODE_SESSION_ALREADY_EXISTS, ERROR_CODE_SESSION_NOT_FOUND,
    URI,
};
use crate::ahphost::wire;

impl Chats {
    /// Go `track`: registers work that close waits for; false once closing.
    fn track(&self) -> bool {
        let inner = self.inner();
        if inner.closing {
            return false;
        }
        self.tasks.add();
        true
    }

    /// Go `close`: stops every chat, once the work in flight is done.
    pub async fn close(&self) {
        let runners = {
            let mut inner = self.inner();
            inner.closing = true;
            std::mem::take(&mut inner.runners)
        };
        self.tasks.wait().await;
        futures::future::join_all(runners.values().map(|r| r.close())).await;
        self.ctx.cancel.cancel();
    }

    /// Go `createSession`: registers the session, then readies it in the
    /// background, with a default chat, as the protocol has session/ready
    /// follow creation. The session's agents and turns run under the host's
    /// lifetime: it outlives the request.
    pub(crate) fn create_session(
        self: &Arc<Self>,
        client_id: &str,
        p: CreateSessionParams,
    ) -> Result<(), Error> {
        if !p.channel.starts_with(SESSION_SCHEME) || p.channel.len() == SESSION_SCHEME.len() {
            return Err(invalid_params(format!(
                "session URIs use the {SESSION_SCHEME} scheme"
            )));
        }
        let provider = p
            .provider
            .clone()
            .unwrap_or_else(|| self.backend.default_provider());
        if !self.has_provider(&provider) {
            return Err(errorf(
                ERROR_CODE_PROVIDER_NOT_FOUND,
                format!("no agent provider {provider:?}"),
            ));
        }
        if let Some(client) = &p.active_client {
            claim_active(client_id, client).map_err(invalid_params)?;
        }
        // Without multipleWorkingDirectories, only the first entry counts.
        let mut working_dir = self.working_dir.clone();
        if let Some(first) = p.working_directories.first() {
            let dir = wire::local_dir(first)
                .map_err(|e| invalid_params(format!("working directory: {e}")))?;
            working_dir = dir.to_string_lossy().into_owned();
        }
        self.trust.check(&working_dir)?;
        let ceiling = self.backend.safety(&provider);
        let values = resolve_session_values(ceiling, &p.config).map_err(invalid_params)?;
        if !self.track() {
            return Err(errorf(
                ERROR_CODE_INTERNAL_ERROR,
                "the host is shutting down",
            ));
        }

        let now = wire::timestamp((self.now)());
        let mut state = SessionState {
            provider: provider.clone(),
            title: "New Session".into(),
            status: SessionStatus::IDLE,
            working_directories: vec![wire::file_uri(&working_dir)],
            lifecycle: SessionLifecycle::Creating,
            active_clients: Vec::new(),
            chats: Vec::new(),
            config: Some(SessionConfigState {
                schema: session_config_schema(ceiling),
                values,
            }),
            ..SessionState::default()
        };
        if let Some(client) = &p.active_client {
            state.active_clients.push(client.clone());
        }
        let state = Arc::new(std::sync::Mutex::new(state));
        if let Err(e) = self
            .store
            .add_session(&p.channel, state.clone(), now, working_dir.clone())
        {
            self.tasks.done();
            return Err(match e {
                HubError::ChannelExists => errorf(
                    ERROR_CODE_SESSION_ALREADY_EXISTS,
                    format!("session {} already exists", p.channel),
                ),
                other => errorf(ERROR_CODE_INTERNAL_ERROR, other.to_string()),
            });
        }
        let cs = self.clone();
        tokio::spawn(async move {
            let owner = SessionRef {
                uri: p.channel.clone(),
                state,
            };
            let chat_uri = format!("{CHAT_SCHEME}/{}", uuid::Uuid::new_v4());
            let opened = cs
                .open_chat(
                    &owner,
                    &chat_uri,
                    &provider,
                    &working_dir,
                    DEFAULT_TITLE,
                    true,
                )
                .await;
            if let Err(e) = opened {
                let message = match e {
                    AddChatError::Exists => HubError::ChannelExists.to_string(),
                    AddChatError::Other(e) => e.message,
                };
                tracing::error!(session = %p.channel, error = %message, "Failed to create AHP session");
                cs.store.dispatch_on(
                    &owner,
                    StateAction::SessionCreationFailed(SessionCreationFailedAction {
                        r#type: ActionType::SessionCreationFailed,
                        error: ErrorInfo {
                            error_type: "creationFailed".into(),
                            message,
                            ..ErrorInfo::default()
                        },
                    }),
                );
                cs.tasks.done();
                return;
            }
            cs.publish_server_tools(&cs.ctx, &p.channel, &chat_uri)
                .await;
            cs.refresh_customizations(&p.channel);
            cs.store.dispatch_on(
                &owner,
                StateAction::SessionReady(SessionReadyAction {
                    r#type: ActionType::SessionReady,
                }),
            );
            cs.tasks.done();
        });
        Ok(())
    }

    /// Go `checkModel`: refuses a message whose model the agent does not
    /// offer.
    pub(crate) fn check_model(&self, provider: &str, m: &Message) -> Result<(), String> {
        let model = model_id(m);
        if model.is_empty() {
            return Ok(());
        }
        let offered = self
            .backend
            .agents()
            .iter()
            .any(|a| a.provider == provider && a.models.iter().any(|m| m.id == model));
        if offered {
            Ok(())
        } else {
            Err(format!("agent {provider} has no model {model}"))
        }
    }

    pub(crate) fn has_provider(&self, name: &str) -> bool {
        self.backend.agents().iter().any(|a| a.provider == name)
    }

    /// Go `disposeSession`.
    pub(crate) fn dispose_session(&self, uri: &URI) -> Result<(), Error> {
        let chats = self
            .store
            .remove_session(uri)
            .map_err(|_| errorf(ERROR_CODE_SESSION_NOT_FOUND, format!("no session {uri}")))?;
        let runners: Vec<Arc<ChatRunner>> = {
            let mut inner = self.inner();
            chats
                .iter()
                .filter_map(|c| inner.runners.remove(c))
                .collect()
        };
        for r in runners {
            tokio::spawn(async move { r.close().await });
        }
        let disposed = lock(&self.disposed).clone();
        for f in disposed {
            f(uri);
        }
        Ok(())
    }

    /// Go `resolveSessionConfig`: validates the choices a session would
    /// start with.
    pub(crate) fn resolve_session_config(
        &self,
        p: ResolveSessionConfigParams,
    ) -> Result<ResolveSessionConfigResult, Error> {
        if let Some(provider) = &p.provider {
            if !self.has_provider(provider) {
                return Err(errorf(
                    ERROR_CODE_PROVIDER_NOT_FOUND,
                    format!("no agent provider {provider:?}"),
                ));
            }
        }
        let mut working_dir = self.working_dir.clone();
        if let Some(dir) = &p.working_directory {
            let dir = wire::local_dir(dir)
                .map_err(|e| invalid_params(format!("working directory: {e}")))?;
            working_dir = dir.to_string_lossy().into_owned();
        }
        self.trust.check(&working_dir)?;
        let provider = p
            .provider
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| self.backend.default_provider());
        let ceiling = self.backend.safety(&provider);
        let values = resolve_session_values(ceiling, &p.config).map_err(invalid_params)?;
        Ok(ResolveSessionConfigResult {
            schema: session_config_schema(ceiling),
            values,
        })
    }

    /// Go `applySession`: carries a session's settings and its active
    /// clients' tools to its chats' agents. Passes are serialized, each
    /// applying the state it read: a chat registered during a settings
    /// change gets the newer state. Chats not registered on the session
    /// yet, given as pending, get it too.
    pub(crate) fn apply_session(&self, uri: &URI, pending: &[Arc<ChatRunner>]) {
        let _applying = lock(&self.applying);
        let mut read: Option<(
            ruagent_runtime::session::safety::SafetyPolicy,
            Vec<SessionActiveClient>,
        )> = None;
        self.store.session_state(uri, |_, s| {
            let mut policy = self.backend.safety(&s.provider);
            if let Some(config) = &s.config {
                policy = session_safety(&config.values, policy);
            }
            read = Some((policy, s.active_clients.clone()));
        });
        let Some((policy, clients)) = read else {
            return;
        };
        let mut runners = self.session_runners(uri);
        runners.extend(pending.iter().cloned());
        for r in runners {
            r.chat.set_safety(policy);
            r.client_calls.set_active(&clients);
            r.chat
                .set_client_tools(client_tool_list(&clients, &r.client_calls));
        }
    }

    /// Go `sessionDir`: the working directory of a session's agents.
    pub(crate) fn session_dir(&self, uri: &URI) -> String {
        self.store
            .session_dir(uri)
            .unwrap_or_else(|| self.working_dir.clone())
    }

    pub(crate) fn runner(&self, chat: &URI) -> Option<Arc<ChatRunner>> {
        self.inner().runners.get(chat).cloned()
    }

    /// Go `listSessions`.
    pub(crate) fn list_sessions(&self, p: ListSessionsParams) -> Result<ListSessionsResult, Error> {
        if p.cursor.is_some() {
            // Every list fits in one page: no cursor is ever handed out.
            return Err(invalid_params("unknown cursor"));
        }
        Ok(ListSessionsResult {
            items: self.store.list_sessions(),
            ..ListSessionsResult::default()
        })
    }
}

/// Go `claimActive`: accepts a client only as an active client of its own.
pub(crate) fn claim_active(caller: &str, client: &SessionActiveClient) -> Result<(), String> {
    if client.client_id != caller {
        return Err("a client can only set itself as active".into());
    }
    Ok(())
}
