//! Port of docker-agent `pkg/runtime/sessioncontext_handlers.go`: the
//! runtime-owned handlers behind the `session_context` toolset
//! (`list_sessions`, `read_session`). They reach the live session store and
//! never expose the running session.
//!
//! Deviation: the Rust runtime always has a session store, so Go's
//! "session history is not available" branch has no counterpart.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::SecondsFormat;
use ruagent_core::tools::{ToolCall, ToolCallResult, ToolRuntime};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::builtin::sessioncontext::{
    self, DEFAULT_MAX_CHARS, Header, ListSessionsArgs, ReadSessionArgs, SessionInfo,
};
use serde::de::DeserializeOwned;

use super::toolexec::RuntimeToolHandler;
use crate::session::SharedSession;
use crate::session::store::{Store, is_not_found, resolve_session_id};

fn invalid_arguments(e: impl std::fmt::Display) -> Error {
    Error::Other(anyhow::anyhow!("invalid arguments: {e}"))
}

/// Blank arguments decode as `{}`.
fn parse_args<T: DeserializeOwned + Default>(tc: &ToolCall) -> Result<T> {
    let raw = tc.function.arguments.trim();
    if raw.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_str(raw).map_err(invalid_arguments)
}

/// Go `handleListSessions`: the most recent sessions other than the running
/// one, capped by `sessioncontext::clamp_limit`.
pub(crate) struct ListSessionsHandler {
    pub(crate) store: Arc<dyn Store>,
}

#[async_trait]
impl RuntimeToolHandler for ListSessionsHandler {
    async fn call(
        &self,
        _ctx: &Context,
        sess: &SharedSession,
        tc: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let args: ListSessionsArgs = parse_args(tc)?;
        let current = sess.read().unwrap().id.clone();
        let summaries = self
            .store
            .get_session_summaries()
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!("listing sessions: {e}")))?;
        let limit = usize::try_from(sessioncontext::clamp_limit(args.limit)).unwrap_or(0);
        let infos: Vec<SessionInfo> = summaries
            .into_iter()
            .filter(|s| s.id != current)
            .take(limit)
            .map(|s| SessionInfo {
                id: s.id,
                title: s.title,
                created_at: s.created_at.to_rfc3339_opts(SecondsFormat::Secs, true),
                num_messages: s.num_messages as i64,
                starred: s.starred,
            })
            .collect();
        let json = serde_json::to_string(&infos)?;
        Ok(ToolCallResult::success(json))
    }
}

/// Go `handleReadSession`: renders another session's conversation as a
/// bounded transcript. Unresolvable or missing sessions are tool errors the
/// model can react to; store failures are call errors.
pub(crate) struct ReadSessionHandler {
    pub(crate) store: Arc<dyn Store>,
}

#[async_trait]
impl RuntimeToolHandler for ReadSessionHandler {
    async fn call(
        &self,
        _ctx: &Context,
        sess: &SharedSession,
        tc: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let args: ReadSessionArgs = parse_args(tc)?;
        let reference = args.session_id.trim();
        if reference.is_empty() {
            return Ok(ToolCallResult::error("session_id must not be empty"));
        }
        let id = match resolve_session_id(self.store.as_ref(), reference).await {
            Ok(id) => id,
            Err(e) => {
                return Ok(ToolCallResult::error(format!(
                    "cannot resolve session {reference:?}: {e}"
                )));
            }
        };
        if id == sess.read().unwrap().id {
            return Ok(ToolCallResult::error(
                "cannot read the current session; reference a different one",
            ));
        }
        let target = match self.store.get_session(&id).await {
            Ok(t) => t,
            Err(e) if is_not_found(&e) => {
                return Ok(ToolCallResult::error(format!("session {id:?} not found")));
            }
            Err(e) => {
                return Err(Error::Other(anyhow::anyhow!("reading session {id:?}: {e}")));
            }
        };
        let msgs: Vec<_> = target
            .get_all_conversation_messages()
            .into_iter()
            .map(|m| m.message)
            .collect();
        let header = Header {
            id: target.id.clone(),
            title: target.title.clone(),
            created_at: Some(target.created_at.fixed_offset()),
            num_messages: msgs.len() as i64,
        };
        Ok(ToolCallResult::success(sessioncontext::render_transcript(
            &header,
            &msgs,
            DEFAULT_MAX_CHARS,
        )))
    }
}
