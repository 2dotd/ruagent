//! Port of the streamed-answer half of docker-agent
//! `pkg/runtime/persistence.go`: `answerDraft` checkpoints a streaming
//! assistant answer into the session store so a crash mid-answer keeps what
//! was streamed, plus `persistMetadata`, `storeSubSession` and `storeAnswer`.
//!
//! Deviation: Go drives checkpoints from a `time.Timer` channel in the stream
//! select loop; here the caller polls [`AnswerDraft::checkpoint_due`] (a
//! deadline), since the Rust stream loop has no timer arm yet.

use std::time::Duration;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use tokio::time::Instant;

use super::durable::RunRecord;
use super::local::LocalRuntime;
use crate::session::{self, Session, SharedSession};

/// Go `answerCheckpointInterval`.
pub const ANSWER_CHECKPOINT_INTERVAL: Duration = Duration::from_millis(250);
/// Go `answerCheckpointBytes`.
pub const ANSWER_CHECKPOINT_BYTES: usize = 16 * 1024;

/// Go `answerDraft`: the streamed answer and the store row it lives in.
pub struct AnswerDraft {
    rt: LocalRuntime,
    sess: SharedSession,
    agent_name: String,
    message_id: String,
    row: i64,
    content: String,
    reasoning: String,
    checkpointing: bool,
    deadline: Option<Instant>,
    pending_bytes: usize,
    checkpoint_failed: bool,
}

impl LocalRuntime {
    /// Go `newAnswerDraft`: none for sub-sessions.
    pub fn new_answer_draft(&self, sess: &SharedSession, agent_name: &str) -> Option<AnswerDraft> {
        if sess.read().unwrap().is_sub_session() {
            return None;
        }
        Some(AnswerDraft {
            rt: self.clone(),
            sess: sess.clone(),
            agent_name: agent_name.into(),
            message_id: String::new(),
            row: 0,
            content: String::new(),
            reasoning: String::new(),
            checkpointing: false,
            deadline: None,
            pending_bytes: 0,
            checkpoint_failed: false,
        })
    }

    /// Go `persistMetadata`: root sessions only.
    pub(crate) async fn persist_metadata(&self, sess: &SharedSession) {
        if sess.read().unwrap().is_sub_session() {
            return;
        }
        self.store_session_metadata(sess).await;
    }

    /// Go `storeSubSession`: a failed write marks the run record's
    /// transcript lost.
    pub async fn store_sub_session(&self, rec: Option<&RunRecord>, parent_id: &str, sub: &Session) {
        if let Err(e) = self
            .inner
            .session_store
            .add_sub_session(parent_id, sub)
            .await
        {
            tracing::warn!(session_id = parent_id, error = %e, "Failed to persist sub-session");
            if let Some(rec) = rec {
                rec.lose(&e.to_string());
            }
        }
    }

    /// Go `storeAnswer`: the final answer replaces its streamed draft row,
    /// else it is stored as a new message.
    pub async fn store_answer(
        &self,
        sess: &SharedSession,
        draft: Option<&mut AnswerDraft>,
        msg: &session::Message,
    ) {
        let Some(draft) = draft.filter(|d| d.row != 0 && d.message_id == msg.message.message_id)
        else {
            self.store_message(sess, msg).await;
            return;
        };
        let row = draft.row;
        draft.message_id.clear();
        draft.row = 0;
        if !Self::is_persisted(sess) {
            return;
        }
        let sid = sess.read().unwrap().id.clone();
        if let Err(e) = self
            .inner
            .session_store
            .update_message(&sid, row, msg)
            .await
        {
            tracing::warn!(session_id = %sid, error = %e, "Failed to persist message");
        }
    }
}

impl AnswerDraft {
    /// Go `startCheckpointing`: batch saves instead of one per delta.
    pub fn start_checkpointing(&mut self) {
        self.checkpointing = true;
        self.deadline = None;
    }

    /// Go `checkpointC`: whether a batched checkpoint is due.
    pub fn checkpoint_due(&self) -> bool {
        self.pending_bytes != 0 && self.deadline.is_some_and(|d| Instant::now() >= d)
    }

    /// Go `stopCheckpointing`: flushes what is pending.
    pub async fn stop_checkpointing(&mut self) {
        if self.pending_bytes != 0 {
            let _ = self.save().await;
        }
        self.checkpointing = false;
        self.deadline = None;
        self.pending_bytes = 0;
        self.checkpoint_failed = false;
    }

    /// Go `flushCheckpoint`: a failed save retries after the interval.
    pub async fn flush_checkpoint(&mut self) {
        if self.save().await.is_err() {
            self.checkpoint_failed = true;
            self.deadline = Some(Instant::now() + ANSWER_CHECKPOINT_INTERVAL);
            return;
        }
        self.deadline = None;
        self.pending_bytes = 0;
        self.checkpoint_failed = false;
    }

    /// Go `changed`: the first delta and every 16 KiB are saved at once;
    /// smaller deltas wait for the interval.
    async fn changed(&mut self, added: usize) {
        if !self.checkpointing {
            let _ = self.save().await;
            return;
        }
        let first_pending = self.pending_bytes == 0;
        self.pending_bytes += added;
        if !self.checkpoint_failed
            && (self.row == 0 || self.pending_bytes >= ANSWER_CHECKPOINT_BYTES)
        {
            self.flush_checkpoint().await;
        } else if first_pending {
            self.deadline = Some(Instant::now() + ANSWER_CHECKPOINT_INTERVAL);
        }
    }

    /// Go `begin`: a new message ID starts a new draft.
    pub fn begin(&mut self, message_id: &str) {
        if self.message_id == message_id {
            return;
        }
        self.message_id = message_id.into();
        self.row = 0;
        self.content.clear();
        self.reasoning.clear();
    }

    /// Go `addContent`.
    pub async fn add_content(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.content.push_str(text);
        self.changed(text.len()).await;
    }

    /// Go `addReasoning`.
    pub async fn add_reasoning(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.reasoning.push_str(text);
        self.changed(text.len()).await;
    }

    /// Go `dropReasoning`: retracted reasoning leaves the stored draft too.
    pub async fn drop_reasoning(&mut self) {
        if self.reasoning.is_empty() {
            return;
        }
        self.reasoning.clear();
        if !self.checkpointing {
            let _ = self.save().await;
            return;
        }
        self.pending_bytes = self.pending_bytes.max(1);
        self.flush_checkpoint().await;
    }

    /// Go `save`: adds the draft row once, then updates it in place. An
    /// empty first draft is not stored.
    async fn save(&mut self) -> ruagent_core::Result<()> {
        let msg = session::Message::agent(
            &self.agent_name,
            ChatMessage {
                role: MessageRole::Assistant,
                message_id: self.message_id.clone(),
                content: self.content.clone(),
                reasoning_content: self.reasoning.clone(),
                ..Default::default()
            },
        );
        if self.row == 0 && self.content.is_empty() && self.reasoning.is_empty() {
            return Ok(());
        }
        let sid = self.sess.read().unwrap().id.clone();
        let store = self.rt.inner.session_store.clone();
        let res = if self.row != 0 {
            store.update_message(&sid, self.row, &msg).await
        } else {
            store.add_message(&sid, &msg).await.map(|row| {
                self.row = row;
            })
        };
        if let Err(e) = &res {
            tracing::warn!(session_id = %sid, error = %e, "Failed to persist streamed answer");
        }
        res
    }
}
