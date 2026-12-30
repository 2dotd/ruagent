//! Port of docker-agent `pkg/runtime/live_sessions.go`: the registry of
//! running sessions behind the /context team view, and explicit compaction
//! of a live session at its next turn boundary.
//!
//! Deviation: the `Runtime::live_sessions` trait method is synchronous while
//! context limits resolve asynchronously, so the lister is the inherent
//! async [`LocalRuntime::live_sessions_rows`]. Background child runtimes
//! (Go `r.parent`) are not ported.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ruagent_core::{Context, Error, Result};
use serde::{Deserialize, Serialize};

use super::event::{Event, EventSink};
use super::fallback::{IdleStreamRetryAllowance, IdleStreamRetryPolicy};
use super::local::LocalRuntime;
use super::session_compaction::{
    COMPACTION_OUTCOME_SKIPPED, COMPACTION_REASON_MANUAL, ERR_COMPACTION_IN_PROGRESS,
    compaction_caps,
};
use crate::session::SharedSession;

/// Go `liveCompactionRequest`.
pub(crate) struct LiveCompactionRequest {
    additional_prompt: String,
    events: EventSink,
}

/// Go `liveSessionEntry`.
pub(crate) struct LiveSessionEntry {
    sess: SharedSession,
    session_id: String,
    agent_name: String,
    tree_root_id: String,
    /// Go `idleRetry`: read by background agents' streams once they land.
    #[allow(dead_code)]
    pub idle_retry: Mutex<IdleStreamRetryAllowance>,
    /// Go `compactCh` (capacity 1).
    compact: Mutex<Option<LiveCompactionRequest>>,
}

/// Go `liveSessions` under `liveSessionsMu`.
pub(crate) type LiveSessions = Mutex<HashMap<String, Arc<LiveSessionEntry>>>;

impl LocalRuntime {
    /// Go `registerLiveSession`.
    pub(crate) fn register_live_session(&self, sess: &SharedSession) -> Arc<LiveSessionEntry> {
        self.register_live_session_with_idle_retry(sess, &IdleStreamRetryPolicy::default())
    }

    /// Go `registerLiveSessionWithIdleRetry`.
    pub(crate) fn register_live_session_with_idle_retry(
        &self,
        sess: &SharedSession,
        policy: &IdleStreamRetryPolicy,
    ) -> Arc<LiveSessionEntry> {
        let (id, parent_id) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.parent_id.clone())
        };
        let mut live = self.inner.live_sessions.lock().unwrap();
        let entry = Arc::new(LiveSessionEntry {
            sess: sess.clone(),
            session_id: id.clone(),
            agent_name: self.session_agent_name(sess),
            tree_root_id: tree_root_id_locked(&live, &id, &parent_id),
            idle_retry: Mutex::new(policy.allowance()),
            compact: Mutex::new(None),
        });
        live.insert(id, entry.clone());
        entry
    }

    /// Go `finishLiveSession`: unregisters, then runs a request that raced
    /// the end of the stream.
    pub(crate) async fn finish_live_session(&self, ctx: &Context, entry: &Arc<LiveSessionEntry>) {
        {
            let mut live = self.inner.live_sessions.lock().unwrap();
            if live
                .get(&entry.session_id)
                .is_some_and(|e| Arc::ptr_eq(e, entry))
            {
                live.remove(&entry.session_id);
            }
        }
        self.run_queued_compaction(ctx, entry).await;
    }

    /// Go `LiveSessions`: the current session first, then its live
    /// descendants sorted by agent and ID.
    pub async fn live_sessions_rows(
        &self,
        ctx: &Context,
        current: Option<&SharedSession>,
    ) -> Vec<LiveSession> {
        let current_id = current.map(|c| c.read().unwrap().id.clone());
        let entries: Vec<Arc<LiveSessionEntry>> = self
            .inner
            .live_sessions
            .lock()
            .unwrap()
            .values()
            .filter(|e| match &current_id {
                Some(id) => e.session_id != *id && e.tree_root_id == *id,
                None => true,
            })
            .cloned()
            .collect();
        let mut rows = Vec::new();
        if let Some(c) = current {
            let name = self.session_agent_name(c);
            rows.push(self.live_session_row(ctx, c, &name, true).await);
        }
        let mut children = Vec::with_capacity(entries.len());
        for e in entries {
            children.push(
                self.live_session_row(ctx, &e.sess, &e.agent_name, false)
                    .await,
            );
        }
        children.sort_by(|a, b| {
            a.agent_name
                .cmp(&b.agent_name)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        rows.extend(children);
        rows
    }

    /// Go `liveSessionRow`.
    async fn live_session_row(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        agent_name: &str,
        current: bool,
    ) -> LiveSession {
        let (session_id, (input, output)) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.usage())
        };
        let mut row = LiveSession {
            session_id,
            agent_name: agent_name.into(),
            input_tokens: input,
            output_tokens: output,
            current,
            ..Default::default()
        };
        if let Ok(a) = self.team().agent(agent_name) {
            if !a.has_harness() {
                if let Some(model_id) = self.effective_model_id(&a) {
                    let primary = self.context_limit(ctx, &model_id).await;
                    row.context_limit = self.effective_context_limit(ctx, &a, primary).await;
                    if a.compaction_model().is_some() {
                        let (cm, primary_limit, compaction_limit) =
                            self.compaction_cap_attribution(ctx, &a, &model_id).await;
                        if compaction_caps(primary_limit, compaction_limit) {
                            row.compaction_model = cm;
                            row.primary_context_limit = primary_limit;
                        }
                    }
                }
            }
        }
        row
    }

    /// Go `CompactLiveSession`: queues one explicit compaction for the
    /// session's next turn boundary.
    pub fn compact_live_session_request(
        &self,
        session_id: &str,
        additional_prompt: &str,
        events: EventSink,
    ) -> Result<()> {
        let live = self.inner.live_sessions.lock().unwrap();
        let Some(entry) = live.get(session_id) else {
            return Err(Error::Other(anyhow::anyhow!(
                "session {session_id} is not live (unknown or already finished)"
            )));
        };
        if self
            .inner
            .active_compactions
            .lock()
            .unwrap()
            .contains(session_id)
        {
            return Err(Error::Other(anyhow::anyhow!(ERR_COMPACTION_IN_PROGRESS)));
        }
        let mut slot = entry.compact.lock().unwrap();
        if slot.is_some() {
            return Err(Error::Other(anyhow::anyhow!(
                "a compaction request is already pending for session {session_id}"
            )));
        }
        *slot = Some(LiveCompactionRequest {
            additional_prompt: additional_prompt.into(),
            events,
        });
        Ok(())
    }

    /// Go `runQueuedCompaction`.
    pub(crate) async fn run_queued_compaction(&self, ctx: &Context, entry: &LiveSessionEntry) {
        let req = entry.compact.lock().unwrap().take();
        if let Some(req) = req {
            self.run_live_compaction_request(ctx, &entry.sess, req)
                .await;
        }
    }

    /// Go `runLiveCompactionRequest`: always ends with a completed event.
    async fn run_live_compaction_request(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        req: LiveCompactionRequest,
    ) {
        let sid = sess.read().unwrap().id.clone();
        let agent = self.session_agent_name(sess);
        if ctx.is_cancelled() {
            tracing::info!(session_id = %sid, agent = %agent, "Skipping explicit compaction for live session: context already cancelled");
            req.events.emit(Event::session_compaction_completed(
                &sid,
                COMPACTION_OUTCOME_SKIPPED,
                &agent,
            ));
            return;
        }
        tracing::info!(session_id = %sid, agent = %agent, "Running explicit compaction for live session");
        let (sink, mut rx) = EventSink::channel();
        if let Err(e) = self
            .compact_with_reason(
                ctx,
                sess,
                &req.additional_prompt,
                COMPACTION_REASON_MANUAL,
                &sink,
            )
            .await
        {
            self.emit_error(sess, "", &e.to_string(), &sink).await;
        }
        drop(sink);
        let mut completed = false;
        while let Ok(e) = rx.try_recv() {
            if matches!(&e, Event::SessionCompaction { status, .. } if status == "completed") {
                completed = true;
            }
            req.events.emit(e);
        }
        if !completed {
            req.events.emit(Event::session_compaction_completed(
                &sid,
                COMPACTION_OUTCOME_SKIPPED,
                &agent,
            ));
        }
    }

    /// Go `sessionAgentName`.
    pub(crate) fn session_agent_name(&self, sess: &SharedSession) -> String {
        self.resolve_session_agent(sess).name().to_string()
    }

    /// Go `HasActiveWork`: any live session (background agents are not
    /// ported).
    pub fn has_active_work(&self) -> bool {
        !self.inner.live_sessions.lock().unwrap().is_empty()
    }

    /// The live entry for a session, when its stream is running.
    pub(crate) fn live_session_entry(&self, session_id: &str) -> Option<Arc<LiveSessionEntry>> {
        self.inner
            .live_sessions
            .lock()
            .unwrap()
            .get(session_id)
            .cloned()
    }
}

/// Go `treeRootIDLocked`: a sub-session belongs to its live parent's tree.
fn tree_root_id_locked(
    live: &HashMap<String, Arc<LiveSessionEntry>>,
    id: &str,
    parent_id: &str,
) -> String {
    if parent_id.is_empty() {
        return id.to_string();
    }
    match live.get(parent_id) {
        Some(p) => p.tree_root_id.clone(),
        None => parent_id.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LiveSession {
    pub session_id: String,
    pub agent_name: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub context_limit: i64,
    /// Marks the caller's current root session (listed even while idle).
    pub current: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compaction_model: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub primary_context_limit: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl LiveSession {
    /// Go `UsedTokens`: the session's current context occupancy estimate.
    pub fn used_tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }

    /// Go `ShortID`: the first 8 bytes of the session ID.
    pub fn short_id(&self) -> &str {
        self.session_id.get(..8).unwrap_or(&self.session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_tokens_and_short_id() {
        let s = LiveSession {
            session_id: "0123456789".into(),
            input_tokens: 3,
            output_tokens: 4,
            ..Default::default()
        };
        assert_eq!(s.used_tokens(), 7);
        assert_eq!(s.short_id(), "01234567");
        let short = LiveSession {
            session_id: "abc".into(),
            ..Default::default()
        };
        assert_eq!(short.short_id(), "abc");
    }

    #[test]
    fn json_tags_match_go() {
        let v = serde_json::to_value(LiveSession {
            session_id: "s".into(),
            current: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(v["session_id"], "s");
        assert_eq!(v["current"], true);
        assert!(v.get("compaction_model").is_none());
        assert!(v.get("primary_context_limit").is_none());
    }
}
