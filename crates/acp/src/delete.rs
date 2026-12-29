//! Port of docker-agent `pkg/acp/delete.go`: the unstable `session/delete`
//! RPC. One deletion runs at a time; it closes and drains the session,
//! then deletes the stored subtree. Construction and reconnects refuse
//! while it is in flight.
//!
//! Deviations:
//! - Go runs the deletion in a goroutine so a canceled waiter returns at
//!   once while the owner keeps draining. Rust spawns it when the agent
//!   has its weak self handle (bound with the connection or
//!   [`Agent::bind_self`]); an unbound agent runs it inline in the first
//!   caller, so that caller waits for the drain even when cancelled.
//! - Go hands ctx to `Store.DeleteSession`; the Rust store has no ctx, so
//!   a cancelled deletion abandons the store future (a blocking test store
//!   is dropped instead of observing ctx and returning on release).
//! - Go's descendant candidates also include sessions whose lifecycle
//!   cleanup failed (`a.lifecycles[id].err`); the lifecycle map is not
//!   ported, so only registered and still-closing sessions are checked.

use std::collections::HashSet;
use std::sync::Arc;

use ruagent_core::Context;
use ruagent_runtime::session::store::is_not_found;
use serde_json::json;
use tokio::sync::watch;

use crate::agent::{internal_error, Agent};
use crate::sdk::errors::RequestError;
use crate::sdk::types_gen::{UnstableDeleteSessionRequest, UnstableDeleteSessionResponse};

/// Go `sessionDeletion` (delete.go:13-17): `done` closes with `err`.
pub(crate) struct SessionDeletion {
    pub(crate) id: String,
    cancel: tokio_util::sync::CancellationToken,
    done: watch::Sender<Option<Result<(), RequestError>>>,
}

impl SessionDeletion {
    /// Go Stop's `op.cancel()` for the deletion operation.
    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Go `<-deletion.done` then `deletion.err`.
    pub(crate) async fn wait(&self) -> Result<(), RequestError> {
        let mut rx = self.done.subscribe();
        let result = rx
            .wait_for(Option::is_some)
            .await
            .expect("sender outlives waiters");
        result.clone().expect("checked by wait_for")
    }
}

fn invalid_request(msg: &str) -> RequestError {
    RequestError::invalid_request(Some(json!(msg)))
}

impl Agent {
    /// Go `(*Agent).UnstableDeleteSession` (delete.go:20-71).
    pub(crate) async fn delete_session_rpc(
        &self,
        ctx: Context,
        params: UnstableDeleteSessionRequest,
    ) -> Result<UnstableDeleteSessionResponse, RequestError> {
        let sid = params.session_id;
        if sid.is_empty() {
            return Err(RequestError::invalid_params(Some(json!(
                "sessionId is required"
            ))));
        }
        let (deletion, owner) = {
            let mut current = self.deletion.lock().unwrap();
            if ctx.cancel.is_cancelled() {
                return Err(crate::prompt::cancel_error());
            }
            self.authentication_error_locked()?;
            if self.is_stopped() || !self.is_initialized_team() {
                return Err(invalid_request("agent is stopped or not initialized"));
            }
            match current.as_ref() {
                Some(deletion) if deletion.id != sid => {
                    return Err(invalid_request("another session deletion is in progress"));
                }
                Some(deletion) => (Arc::clone(deletion), false),
                None => {
                    // An unrelated constructor could be loading a descendant
                    // not yet registered.
                    if self.has_pending_construction_except(&sid) {
                        return Err(invalid_request(
                            "session construction in progress; retry deletion after it finishes",
                        ));
                    }
                    let deletion = Arc::new(SessionDeletion {
                        id: sid.clone(),
                        cancel: ctx.cancel.child_token(),
                        done: watch::channel(None).0,
                    });
                    *current = Some(Arc::clone(&deletion));
                    (deletion, true)
                }
            }
        };
        if owner {
            let mut delete_ctx = ctx.child();
            delete_ctx.cancel = deletion.cancel.clone();
            match self.self_weak.get().and_then(std::sync::Weak::upgrade) {
                Some(agent) => {
                    let deletion = Arc::clone(&deletion);
                    tokio::spawn(async move {
                        let result = agent.delete_session(&delete_ctx, &sid).await;
                        agent.finish_deletion(&deletion, result);
                    });
                }
                None => {
                    let result = self.delete_session(&delete_ctx, &sid).await;
                    self.finish_deletion(&deletion, result);
                }
            }
        }
        // Go `waitForCleanup`: a cancelled waiter stops waiting, not the
        // deletion.
        tokio::select! {
            biased;
            result = deletion.wait() => result.map(|()| UnstableDeleteSessionResponse { meta: None }),
            _ = ctx.cancel.cancelled() => Err(crate::prompt::cancel_error()),
        }
    }

    fn finish_deletion(&self, deletion: &Arc<SessionDeletion>, result: Result<(), RequestError>) {
        let mut current = self.deletion.lock().unwrap();
        if current.as_ref().is_some_and(|d| Arc::ptr_eq(d, deletion)) {
            *current = None;
        }
        deletion.done.send_replace(Some(result));
    }

    /// Go `(*Agent).deleteSession` (delete.go:73-117).
    async fn delete_session(&self, ctx: &Context, sid: &str) -> Result<(), RequestError> {
        let saved = match self.session_store.get_session(sid).await {
            Ok(saved) => Some(saved),
            Err(err) if is_not_found(&err) => None,
            Err(err) => {
                return Err(internal_error(&format!(
                    "reading session before deletion: {err}"
                )))
            }
        };
        if saved.is_some_and(|s| !s.parent_id.is_empty()) {
            return Err(RequestError::invalid_params(Some(json!(
                "delete the root session, not an individual child session"
            ))));
        }
        let mut candidates: HashSet<String> =
            self.sessions.lock().unwrap().keys().cloned().collect();
        candidates.extend(self.closing.lock().unwrap().keys().cloned());
        candidates.remove(sid);
        for candidate in candidates {
            if self.is_stored_descendant(&candidate, sid).await? {
                return Err(invalid_request(
                    "a descendant session is loaded or has unresolved cleanup; close it before deleting the root",
                ));
            }
        }
        if ctx.cancel.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        // Keep admission blocked even if the caller stops waiting.
        self.close_session_inner(&ctx.without_cancel(), sid).await?;
        if ctx.cancel.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        // Go passes ctx into `DeleteSession`; the Rust store takes none, so
        // a cancellation (Stop, the owner) abandons the call instead.
        let deleted = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => return Err(crate::prompt::cancel_error()),
            deleted = self.session_store.delete_session(sid) => deleted,
        };
        match deleted {
            Ok(()) => Ok(()),
            Err(err) if is_not_found(&err) => Ok(()),
            Err(err) => Err(internal_error(&format!("deleting session: {err}"))),
        }
    }

    /// Go `(*Agent).isStoredDescendant` (delete.go:119-142).
    async fn is_stored_descendant(&self, id: &str, root: &str) -> Result<bool, RequestError> {
        let mut seen = HashSet::new();
        let mut id = id.to_string();
        while !id.is_empty() {
            if id == root {
                return Ok(true);
            }
            if !seen.insert(id.clone()) {
                return Err(internal_error("cyclic session ancestry"));
            }
            let saved = self
                .session_store
                .get_session(&id)
                .await
                .map_err(|e| internal_error(&format!("checking session ancestry: {e}")))?;
            id = saved.parent_id;
        }
        Ok(false)
    }
}
