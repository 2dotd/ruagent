//! Port of docker-agent `pkg/session/store.go` (Store, InMemorySessionStore,
//! SQLiteSessionStore) and `pkg/session/sqlitestore`.
//!
//! Deviations:
//! - The SQLite store creates the *current* Go schema (`sessions`,
//!   `session_items`, `migrations`) directly instead of replaying the 30+
//!   historical Go migrations; importing pre-existing Go databases is deferred.
//! - rusqlite is synchronous: calls run under a `Mutex<Connection>` and are
//!   short, so they are not moved to `spawn_blocking`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_core::chat::MessageRole;
use ruagent_core::{Error as CoreError, Result};
use rusqlite::{Connection, OptionalExtension, params};

use super::generated_media_manifest::{
    GeneratedFile, GeneratedMediaBlobStore, GeneratedMediaManifest,
};
use super::think_scratchpad::{ScratchpadState, ThinkScratchpadStore};
use super::title::{
    TitleChange, TitleSource, TitleState, merge_title_state, normalize_title_source,
};
use super::todo_lists::{TodoListState, TodoListStore};
use super::{
    AuxiliaryUsage, Error as SessionError, Evaluation, Item, Message, Session, Termination,
};

/// Go `Session.storeSnapshotLocked`: the session's metadata (no items)
/// with `cost` as the stored cost, so a persisted row never aliases the
/// live transcript.
pub fn store_snapshot_locked(sess: &Session, cost: f64) -> Session {
    let mut snapshot = sess.clone();
    snapshot.messages = Vec::new();
    snapshot.title_source = normalize_title_source(&sess.title, sess.title_source);
    snapshot.cost = cost;
    snapshot
}

/// Go `compactionSessionSnapshot`: the stored snapshot carrying the
/// post-compaction tokens, plus the canonical resulting cost (tree total +
/// the summary item's own cost).
pub fn compaction_session_snapshot(
    sess: &Session,
    input: i64,
    output: i64,
    item: &Item,
) -> (Session, f64) {
    let resulting = sess.total_cost() + item.cost;
    let mut snapshot = store_snapshot_locked(sess, resulting);
    snapshot.input_tokens = input;
    snapshot.output_tokens = output;
    (snapshot, resulting)
}

/// Go `InMemorySessionStore.ResumeMetadata`: the resume-relevant fields of
/// `sess` only.
pub fn resume_metadata_of(sess: &Session) -> Session {
    let policy = sess.get_safety_policy();
    let mut out = Session::new();
    out.id = sess.id.clone();
    out.working_dir = sess.working_dir.clone();
    out.safety_policy = policy;
    out.tools_approved = policy == super::SafetyPolicy::Autonomous;
    out.permissions = sess.permissions.clone();
    out
}

/// Go `session.Summary`.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub starred: bool,
    pub num_messages: usize,
    pub cost: f64,
    pub working_dir: String,
    /// Go `Summary.Attributes` (store.go:91): the session's generic
    /// metadata, copied per summary so callers may mutate it freely.
    pub attributes: BTreeMap<String, String>,
}

pub fn err_not_found(id: &str) -> CoreError {
    CoreError::Other(anyhow::anyhow!("session not found: {id}"))
}

/// Go `Session.normalizePromptIDs` (via `Message.withPromptID`): a
/// non-implicit user message without a prompt identity and without a row id
/// gets a fresh UUID, so imported transcripts keep a stable identity.
fn normalize_prompt_ids(s: &mut Session) {
    for item in &mut s.messages {
        if let Some(m) = item.message.as_mut() {
            if !m.implicit
                && m.message.role == MessageRole::User
                && m.message.message_id.is_empty()
                && m.id == 0
            {
                m.message.message_id = uuid::Uuid::new_v4().to_string();
            }
        }
    }
}

/// Go `session.ErrEmptyID`.
pub fn err_empty_id() -> CoreError {
    CoreError::Other(anyhow::anyhow!("session ID cannot be empty"))
}

/// Go `session.ErrOriginMismatch`.
pub fn err_origin_mismatch() -> CoreError {
    CoreError::Other(anyhow::anyhow!("session origin cannot be changed"))
}

/// Go `session.ErrAlreadyExists`.
pub fn err_already_exists() -> CoreError {
    CoreError::Other(anyhow::anyhow!("session already exists"))
}

/// Whether a store error is Go's `ErrNotFound` (the Rust store reports it as
/// a message-carrying `CoreError::Other`).
pub fn is_not_found(e: &CoreError) -> bool {
    e.to_string().contains("session not found")
}

/// Whether a store error is Go's `ErrAlreadyExists`.
pub fn is_already_exists(e: &CoreError) -> bool {
    e.to_string().contains("session already exists")
}

/// Whether a store error is Go's `ErrOriginMismatch`.
pub fn is_origin_mismatch(e: &CoreError) -> bool {
    e.to_string().contains("session origin cannot be changed")
}

/// Go `session.Store`.
#[async_trait]
pub trait Store: Send + Sync {
    async fn add_session(&self, s: &Session) -> Result<()>;
    async fn get_session(&self, id: &str) -> Result<Session>;
    async fn get_sessions(&self) -> Result<Vec<Session>>;
    async fn get_session_summaries(&self) -> Result<Vec<Summary>>;
    /// Deletes the session and its descendant sub-sessions (Go
    /// `Store.DeleteSession` subtree semantics).
    async fn delete_session(&self, id: &str) -> Result<()>;
    /// Metadata only; creates the session lazily if missing.
    async fn update_session(&self, s: &Session) -> Result<()>;
    async fn set_session_starred(&self, id: &str, starred: bool) -> Result<()>;
    /// Returns the message row id.
    async fn add_message(&self, session_id: &str, msg: &Message) -> Result<i64>;
    /// Go `AddRunPrompt`: records a run's prompt once across repeated runs
    /// (explicit user prompts are idempotent by prompt ID or row ID).
    async fn add_run_prompt(&self, session_id: &str, msg: &Message) -> Result<i64> {
        self.add_message(session_id, msg).await
    }
    async fn update_message(&self, session_id: &str, message_id: i64, msg: &Message) -> Result<()>;
    /// Go `Store.AddSubSession`: atomically persist the sub-session snapshot,
    /// replace its item history, and link it to the parent. The parent link
    /// is deduplicated, so a repeated completion never duplicates items.
    /// Errors: empty IDs, a missing parent, an origin mismatch, a child that
    /// belongs to another parent, or a snapshot missing stored history (a
    /// stale completion must not erase independently persisted work). Go
    /// mutates `sub.ParentID` after a successful commit; this takes
    /// `&Session` and does not — reload to observe the link.
    async fn add_sub_session(&self, parent_id: &str, sub: &Session) -> Result<()>;
    async fn add_summary(&self, session_id: &str, item: &Item) -> Result<()>;
    async fn persist_compaction(
        &self,
        s: &Session,
        input: i64,
        output: i64,
        item: &Item,
    ) -> Result<()>;
    async fn add_error(&self, session_id: &str, e: &SessionError) -> Result<()>;
    async fn add_termination(&self, session_id: &str, t: &Termination) -> Result<()>;
    /// Go `Store.AddEvaluation` (store.go:142): appends evaluator usage once
    /// per evaluation ID.
    async fn add_evaluation(&self, session_id: &str, e: &Evaluation) -> Result<()>;
    /// Go `AuxiliaryUsageStore` (auxiliary.go): stores that predate side
    /// request accounting report `false` here, like a failed Go type
    /// assertion, and keep the no-op [`Store::add_auxiliary_usage`].
    fn supports_auxiliary_usage(&self) -> bool {
        false
    }
    /// Go `AuxiliaryUsageStore.AddAuxiliaryUsage`.
    async fn add_auxiliary_usage(&self, _session_id: &str, _record: &AuxiliaryUsage) -> Result<()> {
        Ok(())
    }
    /// Go `ResumeMetadataStore.ResumeMetadata` (resume_metadata.go): only
    /// the fields needed to validate a resume. The default loads the whole
    /// session and trims it like the in-memory store.
    async fn resume_metadata(&self, id: &str) -> Result<Session> {
        let sess = self.get_session(id).await?;
        Ok(resume_metadata_of(&sess))
    }
    async fn update_session_tokens(
        &self,
        session_id: &str,
        input: i64,
        output: i64,
        cost: f64,
    ) -> Result<()>;
    async fn update_session_title(&self, session_id: &str, title: &str) -> Result<()>;
    /// Go `Store.GetSessionByOrigin`: the session, or not-found when the id
    /// is unknown *or* the origin does not match. Default: unsupported; both
    /// in-crate stores override.
    async fn get_session_by_origin(&self, id: &str, origin: &str) -> Result<Session> {
        let _ = (id, origin);
        Err(CoreError::Other(anyhow::anyhow!(
            "get_session_by_origin is not supported by this store"
        )))
    }
    /// Go `Store.UpdateTitleState`: applies `change` to the stored title
    /// state under the store's write lock; returns the committed state and
    /// whether the write happened. Errors when the session is missing or its
    /// origin differs. Default: unsupported; both in-crate stores override.
    async fn update_title_state(
        &self,
        id: &str,
        origin: &str,
        change: TitleChange,
    ) -> Result<(TitleState, bool)> {
        let _ = (id, origin, change);
        Err(CoreError::Other(anyhow::anyhow!(
            "update_title_state is not supported by this store"
        )))
    }
    async fn close(&self) -> Result<()> {
        Ok(())
    }
    /// Go `store.(session.GeneratedMediaManifest)`: the store's
    /// generated-media manifest, if it implements one.
    fn generated_media_manifest(&self) -> Option<&dyn GeneratedMediaManifest> {
        None
    }
    /// Go `store.(session.GeneratedMediaBlobStore)`.
    fn generated_media_blob_store(&self) -> Option<&dyn GeneratedMediaBlobStore> {
        None
    }
    /// Go `store.(session.ThinkScratchpadStore)`.
    fn think_scratchpad_store(&self) -> Option<&dyn ThinkScratchpadStore> {
        None
    }
    /// Go `store.(session.TodoListStore)`.
    fn todo_list_store(&self) -> Option<&dyn TodoListStore> {
        None
    }
}

fn summarize(s: &Session) -> Summary {
    Summary {
        id: s.id.clone(),
        title: s.title.clone(),
        created_at: s.created_at,
        starred: s.starred,
        num_messages: s.own_message_count(),
        cost: s.cost,
        working_dir: s.working_dir.clone(),
        attributes: s.attributes.clone(),
    }
}

/// Go `InMemorySessionStore`.
#[derive(Default)]
pub struct InMemorySessionStore {
    sessions: Mutex<HashMap<String, Session>>,
    /// Go `scratchpadMu` + `scratchpads` + `scratchpadOwners`.
    pub(super) scratchpad: Mutex<ScratchpadState>,
    /// Go `todoListMu` + `todoLists` + `todoListOwners`.
    pub(super) todo_lists: Mutex<TodoListState>,
    next_msg_id: Mutex<i64>,
    /// Keyed by `generated_file_key`.
    pub(super) generated_files: Mutex<HashMap<String, GeneratedFile>>,
    pub(super) generated_blobs: Mutex<HashMap<String, Vec<u8>>>,
}

impl InMemorySessionStore {
    /// Go `NewInMemorySessionStore`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `id` is a stored session without a parent.
    pub(super) fn is_root_session(&self, id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|s| s.parent_id.is_empty())
    }

    fn with<T>(&self, id: &str, f: impl FnOnce(&mut Session) -> T) -> Result<T> {
        let mut g = self.sessions.lock().unwrap();
        let s = g.get_mut(id).ok_or_else(|| err_not_found(id))?;
        Ok(f(s))
    }
}

#[async_trait]
impl Store for InMemorySessionStore {
    fn generated_media_manifest(&self) -> Option<&dyn GeneratedMediaManifest> {
        Some(self)
    }
    fn generated_media_blob_store(&self) -> Option<&dyn GeneratedMediaBlobStore> {
        Some(self)
    }
    fn think_scratchpad_store(&self) -> Option<&dyn ThinkScratchpadStore> {
        Some(self)
    }
    fn todo_list_store(&self) -> Option<&dyn TodoListStore> {
        Some(self)
    }
    async fn add_session(&self, s: &Session) -> Result<()> {
        if s.id.is_empty() {
            return Err(CoreError::Other(anyhow::anyhow!(
                "session ID cannot be empty"
            )));
        }
        let mut g = self.sessions.lock().unwrap();
        if let Some(existing) = g.get(&s.id) {
            if existing.origin != s.origin {
                return Err(CoreError::Other(anyhow::anyhow!(
                    "session {} already exists with origin {:?}",
                    s.id,
                    existing.origin
                )));
            }
        }
        let mut fresh = s.clone();
        // Go mutates the caller's session in normalizePromptIDs; Rust stores
        // take &Session, so the normalization lands on the stored copy.
        normalize_prompt_ids(&mut fresh);
        g.insert(s.id.clone(), fresh);
        Ok(())
    }
    async fn get_session(&self, id: &str) -> Result<Session> {
        self.sessions
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| err_not_found(id))
    }
    async fn get_sessions(&self) -> Result<Vec<Session>> {
        // Root sessions only, like the SQLite store. Go's in-memory
        // GetSessions also lists the children AddSubSession stores.
        let mut v: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.parent_id.is_empty())
            .cloned()
            .collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.created_at));
        Ok(v)
    }
    async fn get_session_summaries(&self) -> Result<Vec<Summary>> {
        // Go store.go:226-249: sessions with a ParentID set are skipped.
        Ok(self
            .get_sessions()
            .await?
            .iter()
            .filter(|s| s.parent_id.is_empty())
            .map(summarize)
            .collect())
    }
    async fn delete_session(&self, id: &str) -> Result<()> {
        if id.is_empty() {
            return Err(err_empty_id());
        }
        // Lock order matches append_thought and update_todo_list:
        // scratchpad, todo lists, then sessions.
        let mut pad = self.scratchpad.lock().unwrap();
        let mut todos = self.todo_lists.lock().unwrap();
        let mut g = self.sessions.lock().unwrap();
        if !g.contains_key(id) {
            return Err(err_not_found(id));
        }
        // Go InMemorySessionStore.DeleteSession (store.go:251-320): map
        // parent_id links and embedded sub-session links over every stored
        // session, then BFS-delete the target's subtree, pruning each deleted
        // session's generated-media records, think scratchpads and todo
        // lists.
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        let mut stack: Vec<&Session> = g.values().collect();
        let mut visited: HashSet<String> = HashSet::new();
        while let Some(sess) = stack.pop() {
            if !visited.insert(sess.id.clone()) {
                continue;
            }
            children
                .entry(sess.parent_id.clone())
                .or_default()
                .push(sess.id.clone());
            for item in &sess.messages {
                if let Some(sub) = &item.sub_session {
                    children
                        .entry(sess.id.clone())
                        .or_default()
                        .push(sub.id.clone());
                    stack.push(sub);
                }
            }
        }
        let mut pending = vec![id.to_string()];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(cur) = pending.pop() {
            if !seen.insert(cur.clone()) {
                continue;
            }
            if let Some(kids) = children.get(&cur) {
                pending.extend(kids.iter().cloned());
            }
            g.remove(&cur);
            self.delete_generated_media(&cur);
        }
        pad.prune(&seen);
        todos.delete_todo_lists_locked(&seen);
        Ok(())
    }
    async fn update_session(&self, s: &Session) -> Result<()> {
        let mut g = self.sessions.lock().unwrap();
        match g.get_mut(&s.id) {
            Some(existing) => {
                if existing.origin != s.origin {
                    return Err(CoreError::Other(anyhow::anyhow!(
                        "update session {:?}: session origin cannot be changed",
                        s.id
                    )));
                }
                // Go: a stale handle cannot revert a newer/manual title.
                let merged = merge_title_state(&existing.title_state(), &s.title_state());
                let items = std::mem::take(&mut existing.messages);
                *existing = s.clone();
                existing.messages = items;
                existing.set_title_state(merged);
            }
            None => {
                let mut fresh = s.clone();
                fresh.messages.clear();
                g.insert(s.id.clone(), fresh);
            }
        }
        Ok(())
    }
    async fn set_session_starred(&self, id: &str, starred: bool) -> Result<()> {
        self.with(id, |s| s.starred = starred)
    }
    async fn add_message(&self, session_id: &str, msg: &Message) -> Result<i64> {
        let id = {
            let mut n = self.next_msg_id.lock().unwrap();
            *n += 1;
            *n
        };
        let mut m = msg.clone();
        m.id = id;
        self.with(session_id, |s| s.messages.push(Item::message(m)))?;
        Ok(id)
    }
    async fn add_run_prompt(&self, session_id: &str, msg: &Message) -> Result<i64> {
        if session_id.is_empty() {
            return Err(err_empty_id());
        }
        let (prompt_id, row_id) = user_message_key(msg);
        if !prompt_id.is_empty() || row_id != 0 {
            let found = self.with(session_id, |s| {
                s.messages.iter().rev().find_map(|i| {
                    let m = i.message.as_ref()?;
                    let (p, r) = user_message_key(m);
                    ((!prompt_id.is_empty() && prompt_id == p) || (row_id != 0 && row_id == r))
                        .then_some(m.id)
                })
            })?;
            if let Some(id) = found {
                return Ok(id);
            }
        }
        self.add_message(session_id, msg).await
    }
    async fn update_message(&self, session_id: &str, message_id: i64, msg: &Message) -> Result<()> {
        self.with(session_id, |s| {
            let slot = s
                .messages
                .iter_mut()
                .filter_map(|i| i.message.as_mut())
                .find(|m| m.id == message_id);
            match slot {
                Some(m) => {
                    *m = Message {
                        id: message_id,
                        ..msg.clone()
                    };
                    Ok(())
                }
                None => Err(CoreError::Other(anyhow::anyhow!(
                    "message {message_id} not found"
                ))),
            }
        })?
    }
    async fn add_sub_session(&self, parent_id: &str, sub: &Session) -> Result<()> {
        // Go store.go:442-457: the child is stored under its own id (with
        // its parent link) as well as embedded in the parent.
        let mut g = self.sessions.lock().unwrap();
        let parent = g
            .get_mut(parent_id)
            .ok_or_else(|| err_not_found(parent_id))?;
        let mut child = sub.clone();
        child.parent_id = parent_id.to_string();
        parent.messages.push(Item::sub_session(child.clone()));
        g.insert(child.id.clone(), child);
        Ok(())
    }
    async fn add_summary(&self, session_id: &str, item: &Item) -> Result<()> {
        self.with(session_id, |s| s.messages.push(item.clone()))
    }
    async fn persist_compaction(
        &self,
        sess: &Session,
        input: i64,
        output: i64,
        item: &Item,
    ) -> Result<()> {
        if sess.id.is_empty() {
            return Err(err_empty_id());
        }
        // A missing row is upserted; an existing row keeps its origin and
        // takes the canonical compaction cost.
        let (_, resulting) = compaction_session_snapshot(sess, input, output, item);
        let mut g = self.sessions.lock().unwrap();
        match g.get_mut(&sess.id) {
            Some(existing) => {
                if existing.origin != sess.origin {
                    return Err(CoreError::Other(anyhow::anyhow!(
                        "persist compaction {:?}: session origin cannot be changed",
                        sess.id
                    )));
                }
                existing.messages.push(item.clone());
                existing.input_tokens = input;
                existing.output_tokens = output;
                existing.cost = resulting;
            }
            None => {
                let mut fresh = sess.clone();
                fresh.messages.push(item.clone());
                fresh.input_tokens = input;
                fresh.output_tokens = output;
                fresh.cost = resulting;
                g.insert(sess.id.clone(), fresh);
            }
        }
        Ok(())
    }
    async fn add_error(&self, session_id: &str, e: &SessionError) -> Result<()> {
        self.with(session_id, |s| s.add_error(e.clone()))
    }
    async fn add_termination(&self, session_id: &str, t: &Termination) -> Result<()> {
        self.with(session_id, |s| s.add_termination(t.clone()))
    }
    async fn add_evaluation(&self, session_id: &str, e: &Evaluation) -> Result<()> {
        if session_id.is_empty() {
            return Err(err_empty_id());
        }
        self.with(session_id, |s| s.add_evaluation(e))
    }
    fn supports_auxiliary_usage(&self) -> bool {
        true
    }
    async fn add_auxiliary_usage(&self, session_id: &str, record: &AuxiliaryUsage) -> Result<()> {
        self.with(session_id, |s| s.add_auxiliary_usage(record))
    }
    async fn update_session_tokens(
        &self,
        session_id: &str,
        input: i64,
        output: i64,
        cost: f64,
    ) -> Result<()> {
        self.with(session_id, |s| {
            s.input_tokens = input;
            s.output_tokens = output;
            s.cost = cost;
        })
    }
    async fn update_session_title(&self, session_id: &str, title: &str) -> Result<()> {
        // Go: UpdateSessionTitle marks the title manual and bumps the version.
        self.with(session_id, |s| s.set_title(title))
    }
    async fn get_session_by_origin(&self, id: &str, origin: &str) -> Result<Session> {
        if id.is_empty() {
            return Err(err_empty_id());
        }
        let g = self.sessions.lock().unwrap();
        match g.get(id) {
            Some(s) if s.origin == origin => Ok(s.clone()),
            _ => Err(err_not_found(id)),
        }
    }
    async fn update_title_state(
        &self,
        id: &str,
        origin: &str,
        change: TitleChange,
    ) -> Result<(TitleState, bool)> {
        if id.is_empty() {
            return Err(err_empty_id());
        }
        let mut g = self.sessions.lock().unwrap();
        let s = g.get_mut(id).ok_or_else(|| err_not_found(id))?;
        if s.origin != origin {
            return Err(err_origin_mismatch());
        }
        Ok(s.change_title(change))
    }
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS migrations (
    id INTEGER PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    description TEXT,
    applied_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    origin TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    title_source TEXT NOT NULL DEFAULT '',
    title_version INTEGER NOT NULL DEFAULT 0,
    title_auto_attempts INTEGER NOT NULL DEFAULT 0,
    title_refined BOOLEAN NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    tools_approved BOOLEAN NOT NULL DEFAULT 0,
    hide_tool_results BOOLEAN NOT NULL DEFAULT 0,
    working_dir TEXT NOT NULL DEFAULT '',
    max_iterations INTEGER NOT NULL DEFAULT 0,
    starred BOOLEAN NOT NULL DEFAULT 0,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cost REAL NOT NULL DEFAULT 0,
    parent_id TEXT,
    agent_model_overrides TEXT NOT NULL DEFAULT '{}',
    custom_models_used TEXT NOT NULL DEFAULT '[]',
    -- Go migration 010: session-level permission overrides as JSON; '' = none.
    permissions TEXT DEFAULT '',
    -- Go migration 026 adds the column nullable (`TEXT DEFAULT '{}'`), so
    -- legacy rows may carry NULL; readers decode NULL/blank as empty.
    attributes TEXT DEFAULT '{}',
    -- Go migration 022: the instruction-context JSON; '' = none.
    instruction_context TEXT DEFAULT ''
);
CREATE TABLE IF NOT EXISTS session_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    item_type TEXT NOT NULL,
    agent_name TEXT,
    message_json TEXT,
    implicit BOOLEAN DEFAULT 0,
    subsession_id TEXT,
    summary_text TEXT,
    FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE,
    FOREIGN KEY (subsession_id) REFERENCES sessions(id) ON DELETE SET NULL
);
CREATE INDEX IF NOT EXISTS idx_session_items_session ON session_items(session_id, position);
-- Go migrations 028-030. No FK to sessions(id): materialization may record a
-- file before the (lazily persisted) session row exists; DeleteSession
-- prunes rows explicitly instead.
CREATE TABLE IF NOT EXISTS generated_media_manifest (
    session_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    created_at TEXT NOT NULL,
    root_kind TEXT NOT NULL DEFAULT 'workspace',
    PRIMARY KEY (session_id, rel_path)
);
CREATE TABLE IF NOT EXISTS generated_media_blobs (
    session_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (session_id, rel_path)
);
-- Go migration 031.
CREATE TABLE IF NOT EXISTS think_scratchpad (
    root_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    session_id TEXT NOT NULL,
    agent_name TEXT NOT NULL,
    toolset_key TEXT NOT NULL,
    seq INTEGER NOT NULL,
    thought TEXT NOT NULL,
    PRIMARY KEY (session_id, agent_name, toolset_key, seq)
);
CREATE INDEX IF NOT EXISTS idx_think_scratchpad_root ON think_scratchpad(root_id);
-- Go migration 033.
CREATE TABLE IF NOT EXISTS todo_lists (
    root_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    session_id TEXT NOT NULL,
    agent_name TEXT NOT NULL,
    toolset_key TEXT NOT NULL,
    last_id INTEGER NOT NULL,
    todos TEXT NOT NULL,
    PRIMARY KEY (session_id, agent_name, toolset_key)
);
CREATE INDEX IF NOT EXISTS idx_todo_lists_root ON todo_lists(root_id);
-- Go migration 032: durable run records.
CREATE TABLE IF NOT EXISTS session_runs (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    checkpoint TEXT NOT NULL,
    items INTEGER NOT NULL,
    suspended BOOLEAN NOT NULL DEFAULT 0,
    crashes INTEGER NOT NULL DEFAULT 0
);
"#;

/// Go `SQLiteSessionStore`.
pub struct SqliteSessionStore {
    conn: Mutex<Option<Connection>>,
}

/// Why [`SqliteSessionStore::open_classified`] failed.
enum OpenFailure {
    /// A reset cannot help (filesystem-level or transient).
    Fatal(CoreError),
    /// Schema setup failed; a fresh database may succeed.
    Recoverable(CoreError),
}

/// Go `backupDatabase`: moves the database and its WAL/SHM files to
/// `<path>.bak`, or `<path>.bak.<unix-ts>` when an earlier backup exists so
/// the last known-good copy is never overwritten. A missing file is fine.
fn backup_database(path: &Path) -> std::io::Result<()> {
    let mut backup = format!("{}.bak", path.display());
    if Path::new(&backup).exists() {
        backup = format!("{}.bak.{}", path.display(), Utc::now().timestamp());
    }
    tracing::info!(from = %path.display(), to = %backup, "Backing up database");
    match std::fs::rename(path, &backup) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(std::io::Error::new(
                e.kind(),
                format!("failed to move database file: {e}"),
            ));
        }
    }
    for suffix in ["-wal", "-shm"] {
        let side = format!("{}{suffix}", path.display());
        if Path::new(&side).exists() {
            if let Err(e) = std::fs::rename(&side, format!("{backup}{suffix}")) {
                tracing::warn!(error = %e, file = %side, "Failed to move SQLite side file");
            }
        }
    }
    Ok(())
}

pub(super) fn sql_err(e: rusqlite::Error) -> CoreError {
    CoreError::Other(anyhow::Error::new(e))
}

impl SqliteSessionStore {
    /// Go `sqlitestore.open`: goes through `sqliteutil.OpenDB`, which creates
    /// the parent directory (a fresh `~/.cagent`) and sets the shared pragmas.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = ruagent_support::sqliteutil::open_db(path)
            .map_err(|e| CoreError::Other(anyhow::Error::new(e)))?;
        Self::from_connection(conn)
    }

    /// Go `sqlitestore.New`: [`SqliteSessionStore::open`], and when the
    /// schema setup fails for a reason a fresh database can fix, the file
    /// (with its WAL/SHM) is moved aside to `<path>.bak` and a new one is
    /// created. Filesystem-level open failures and transient errors (busy,
    /// locked, interrupted) are returned as-is: a reset cannot fix them and
    /// would discard healthy history.
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let err = match Self::open_classified(path) {
            Ok(store) => return Ok(store),
            Err(OpenFailure::Fatal(e)) => return Err(e),
            Err(OpenFailure::Recoverable(e)) => e,
        };
        tracing::warn!(error = %err, "Failed to open session store, attempting recovery");
        if let Err(backup) = backup_database(path) {
            tracing::error!(error = %backup, "Failed to backup database for recovery");
            return Err(CoreError::Other(anyhow::anyhow!(
                "migration failed: {err} (backup also failed: {backup})"
            )));
        }
        let store = Self::open(path).map_err(|e| {
            CoreError::Other(anyhow::anyhow!(
                "migration failed even after database reset: {e}"
            ))
        })?;
        tracing::info!("Successfully recovered session store with fresh database");
        Ok(store)
    }

    /// Go `sqlitestore.open` with `New`'s recovery classification.
    fn open_classified(path: &Path) -> std::result::Result<Self, OpenFailure> {
        use ruagent_support::sqliteutil::{self, Error as DbError};
        let conn = match sqliteutil::open_db(path) {
            Ok(c) => c,
            Err(e) => {
                let recoverable = match &e {
                    DbError::Sqlite(inner) => {
                        !sqliteutil::is_cant_open_error(inner)
                            && !sqliteutil::is_transient_error(&e)
                    }
                    DbError::CreateDir { .. } | DbError::Diagnosed { .. } => false,
                };
                let e = CoreError::Other(anyhow::Error::new(e));
                return Err(if recoverable {
                    OpenFailure::Recoverable(e)
                } else {
                    OpenFailure::Fatal(e)
                });
            }
        };
        Self::from_connection(conn).map_err(|e| {
            let fatal = match &e {
                CoreError::Other(any) => any.chain().any(|c| {
                    sqliteutil::is_transient_error(c)
                        || c.downcast_ref::<rusqlite::Error>()
                            .is_some_and(sqliteutil::is_cant_open_error)
                }),
                _ => false,
            };
            if fatal {
                OpenFailure::Fatal(e)
            } else {
                OpenFailure::Recoverable(e)
            }
        })
    }

    pub fn in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory().map_err(sql_err)?)
    }

    /// Go `NewSQLiteSessionStoreFromDB` + `setupAndMigrate`: the current
    /// schema plus the in-place column migrations.
    pub fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(sql_err)?;
        conn.execute_batch(SCHEMA).map_err(sql_err)?;
        conn.execute(
            "INSERT OR IGNORE INTO migrations (id, name, description, applied_at) VALUES (1, 'ruagent_baseline', 'current schema', ?1)",
            params![Utc::now().to_rfc3339()],
        )
        .map_err(sql_err)?;
        migrate_title_and_model_state(&conn)?;
        Ok(Self {
            conn: Mutex::new(Some(conn)),
        })
    }

    pub(super) fn run<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut g = self.conn.lock().unwrap();
        let conn = g
            .as_mut()
            .ok_or_else(|| CoreError::Other(anyhow::anyhow!("session store is closed")))?;
        f(conn)
    }
}

fn exists(conn: &Connection, id: &str) -> Result<bool> {
    conn.query_row("SELECT 1 FROM sessions WHERE id = ?1", params![id], |_| {
        Ok(())
    })
    .optional()
    .map(|r| r.is_some())
    .map_err(sql_err)
}

/// Adds the title-provenance and model-state columns to databases created
/// with the original baseline schema. Idempotent: fresh databases already
/// have them via `SCHEMA`, and existing ones are extended in place.
fn migrate_title_and_model_state(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut stmt = conn
            .prepare("PRAGMA table_info(sessions)")
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(sql_err)?
            .collect::<std::result::Result<_, _>>()
            .map_err(sql_err)?;
        rows
    };
    const NEW_COLUMNS: &[(&str, &str)] = &[
        ("title_source", "TEXT NOT NULL DEFAULT ''"),
        ("title_version", "INTEGER NOT NULL DEFAULT 0"),
        ("title_auto_attempts", "INTEGER NOT NULL DEFAULT 0"),
        ("title_refined", "BOOLEAN NOT NULL DEFAULT 0"),
        ("agent_model_overrides", "TEXT NOT NULL DEFAULT '{}'"),
        ("custom_models_used", "TEXT NOT NULL DEFAULT '[]'"),
        ("permissions", "TEXT DEFAULT ''"),
        ("instruction_context", "TEXT DEFAULT ''"),
    ];
    for (col, decl) in NEW_COLUMNS {
        if !columns.iter().any(|c| c == col) {
            conn.execute(&format!("ALTER TABLE sessions ADD COLUMN {col} {decl}"), [])
                .map_err(sql_err)?;
        }
    }
    // Go migration 034 freezes pre-existing titles as manual, exactly once;
    // gate on the migration record so re-opening never re-freezes titles a
    // later write left unset.
    let recorded: bool = conn
        .query_row("SELECT 1 FROM migrations WHERE id = 2", [], |_| Ok(()))
        .optional()
        .map_err(sql_err)?
        .is_some();
    if !recorded {
        conn.execute(
            "UPDATE sessions SET title_source = 'manual' WHERE TRIM(title) != ''",
            [],
        )
        .map_err(sql_err)?;
        conn.execute(
            "INSERT OR IGNORE INTO migrations (id, name, description, applied_at) VALUES (2, 'title_state_and_model_state', 'title provenance + per-agent model state', ?1)",
            params![Utc::now().to_rfc3339()],
        )
        .map_err(sql_err)?;
    }
    Ok(())
}

pub(super) fn upsert_meta(conn: &Connection, s: &Session, parent: Option<&str>) -> Result<()> {
    let attrs = serde_json::to_string(&s.attributes)?;
    let overrides = serde_json::to_string(&s.agent_model_overrides)?;
    let custom = serde_json::to_string(&s.custom_models_used)?;
    // Go `sessionPersistedFieldsOf`: nil permissions persist as ''.
    let permissions = match &s.permissions {
        Some(p) => serde_json::to_string(p)?,
        None => String::new(),
    };
    // Go `sessionPersistedFieldsOf`: a nil instruction context persists as ''.
    let instruction_context = match &s.instruction_context {
        Some(state) => serde_json::to_string(state)?,
        None => String::new(),
    };
    // Go `addSessionTx` persists Session.ParentID; add_sub_session passes the
    // parent row explicitly.
    let parent_id = parent
        .map(String::from)
        .or_else(|| (!s.parent_id.is_empty()).then(|| s.parent_id.clone()));
    // Go `updateSessionTx`: a concurrent or stale writer can never revert a
    // manual title or a newer version; ownership and counters are monotonic.
    conn.execute(
        "INSERT INTO sessions (id, origin, title, title_source, title_version, title_auto_attempts, title_refined,
                               created_at, tools_approved, hide_tool_results, working_dir,
                               max_iterations, starred, input_tokens, output_tokens, cost, parent_id,
                               agent_model_overrides, custom_models_used, attributes, permissions,
                               instruction_context)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)
         ON CONFLICT(id) DO UPDATE SET
           title = CASE
             WHEN sessions.title_source = 'manual' AND excluded.title_source != 'manual' THEN sessions.title
             WHEN excluded.title_source = 'manual' AND sessions.title_source != 'manual' THEN excluded.title
             WHEN sessions.title_version > excluded.title_version THEN sessions.title
             WHEN sessions.title_version = excluded.title_version AND sessions.title_source = 'manual'
                 AND TRIM(sessions.title) != '' AND TRIM(excluded.title) = '' THEN sessions.title
             ELSE excluded.title
           END,
           title_source = CASE
             WHEN sessions.title_source = 'manual' OR excluded.title_source = 'manual' THEN 'manual'
             WHEN sessions.title_version > excluded.title_version THEN sessions.title_source
             ELSE excluded.title_source
           END,
           title_version = MAX(sessions.title_version, excluded.title_version),
           title_auto_attempts = MAX(sessions.title_auto_attempts, excluded.title_auto_attempts),
           title_refined = MAX(sessions.title_refined, excluded.title_refined),
           tools_approved=excluded.tools_approved,
           hide_tool_results=excluded.hide_tool_results,
           working_dir=excluded.working_dir,
           max_iterations=excluded.max_iterations,
           starred=excluded.starred,
           input_tokens=excluded.input_tokens,
           output_tokens=excluded.output_tokens,
           cost=excluded.cost,
           agent_model_overrides=excluded.agent_model_overrides,
           custom_models_used=excluded.custom_models_used,
           attributes=excluded.attributes,
           permissions=excluded.permissions,
           instruction_context=excluded.instruction_context",
        params![
            s.id,
            s.origin,
            s.title,
            s.title_source.as_str(),
            s.title_version,
            s.title_auto_attempts,
            s.title_refined,
            s.created_at.to_rfc3339(),
            s.tools_approved,
            s.hide_tool_results,
            s.working_dir,
            s.max_iterations,
            s.starred,
            s.input_tokens,
            s.output_tokens,
            s.cost,
            parent_id,
            overrides,
            custom,
            attrs,
            permissions,
            instruction_context
        ],
    )
    .map_err(sql_err)?;
    Ok(())
}

fn next_position(conn: &Connection, id: &str) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(position), -1) + 1 FROM session_items WHERE session_id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(sql_err)
}

/// (item_type, agent_name, message_json, implicit, subsession_id, summary_text)
type ItemColumns<'a> = (
    &'a str,
    Option<&'a str>,
    Option<String>,
    bool,
    Option<String>,
    Option<String>,
);
/// (id, item_type, agent_name, message_json, implicit, subsession_id)
type ItemRow = (i64, String, String, Option<String>, bool, Option<String>);

/// Go `storedUserMessage`.
pub(super) const STORED_USER_MESSAGE: &str = "SELECT id FROM session_items
    WHERE session_id = ?1 AND item_type = 'message' AND NOT COALESCE(implicit, 0)
    AND json_extract(message_json, '$.role') = 'user'
    AND (id = ?2 OR NULLIF(json_extract(message_json, '$.message_id'), '') = ?3)
    ORDER BY position DESC LIMIT 1";

/// Go `Message.userMessageKey`: only explicit user messages are idempotent.
pub fn user_message_key(m: &Message) -> (String, i64) {
    if m.implicit || m.message.role != ruagent_core::chat::MessageRole::User {
        return (String::new(), 0);
    }
    if !m.message.message_id.is_empty() {
        return (m.message.message_id.clone(), 0);
    }
    (String::new(), m.id)
}

/// Go `parseRelativeSessionRef`: "-N" is the Nth most recent session.
fn parse_relative_session_ref(r: &str) -> Option<usize> {
    if !r.starts_with('-') {
        return None;
    }
    match r.parse::<i64>() {
        Ok(n) if n < 0 => usize::try_from(-n).ok(),
        _ => None,
    }
}

/// Go `IsRelativeSessionRef`.
pub fn is_relative_session_ref(r: &str) -> bool {
    parse_relative_session_ref(r).is_some()
}

/// Go `ResolveSessionID`: relative refs resolve against the newest-first
/// summaries; anything else is returned as is.
pub async fn resolve_session_id(store: &dyn Store, r: &str) -> Result<String> {
    let Some(offset) = parse_relative_session_ref(r) else {
        return Ok(r.to_string());
    };
    let summaries = store
        .get_session_summaries()
        .await
        .map_err(|e| CoreError::Other(anyhow::anyhow!("getting session summaries: {e}")))?;
    summaries
        .get(offset - 1)
        .map(|s| s.id.clone())
        .ok_or_else(|| {
            CoreError::Other(anyhow::anyhow!(
                "session offset {offset} out of range (have {} sessions)",
                summaries.len()
            ))
        })
}

fn insert_item(conn: &Connection, session_id: &str, item: &Item) -> Result<i64> {
    let pos = next_position(conn, session_id)?;
    insert_item_at(conn, session_id, pos, item)
}

/// Go `addItemTx` column mapping at an explicit position.
fn insert_item_at(conn: &Connection, session_id: &str, position: i64, item: &Item) -> Result<i64> {
    let (kind, agent, json, implicit, sub, summary): ItemColumns<'_> =
        if let Some(m) = &item.message {
            (
                "message",
                Some(&m.agent_name),
                Some(serde_json::to_string(&m.message)?),
                m.implicit,
                None,
                None,
            )
        } else if let Some(sub) = &item.sub_session {
            insert_session(conn, sub, Some(session_id))?;
            ("subsession", None, None, false, Some(sub.id.clone()), None)
        } else if let Some(e) = &item.error {
            (
                "error",
                None,
                Some(serde_json::to_string(e)?),
                false,
                None,
                None,
            )
        } else if let Some(t) = &item.termination {
            (
                "termination",
                None,
                Some(serde_json::to_string(t)?),
                false,
                None,
                None,
            )
        } else if let Some(e) = &item.evaluation {
            // Go store.go:1842 stores the bare evaluation payload in
            // message_json, not the enclosing item.
            (
                "evaluation",
                None,
                Some(serde_json::to_string(e)?),
                false,
                None,
                None,
            )
        } else if let Some(a) = &item.auxiliary_usage {
            (
                "auxiliary_usage",
                None,
                Some(serde_json::to_string(a)?),
                false,
                None,
                None,
            )
        } else {
            (
                "summary",
                None,
                Some(serde_json::to_string(item)?),
                false,
                None,
                Some(item.summary.clone()),
            )
        };
    conn.execute(
        "INSERT INTO session_items (session_id, position, item_type, agent_name, message_json, implicit, subsession_id, summary_text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![session_id, position, kind, agent, json, implicit, sub, summary],
    )
    .map_err(sql_err)?;
    Ok(conn.last_insert_rowid())
}

fn insert_session(conn: &Connection, s: &Session, parent: Option<&str>) -> Result<()> {
    upsert_meta(conn, s, parent)?;
    conn.execute(
        "DELETE FROM session_items WHERE session_id = ?1",
        params![s.id],
    )
    .map_err(sql_err)?;
    for item in &s.messages {
        insert_item(conn, &s.id, item)?;
    }
    Ok(())
}

// --- sub-session completion (Go saveSubSessionTx & friends) ----------------

/// Go `subSessionItemKey`: sub-session items are keyed by the child id (each
/// child's own history is validated when it is saved); every other item is
/// keyed by its JSON. Go zeroes `Message.ID` before marshalling, but that
/// field is `json:"-"` there and `#[serde(skip)]` here, so a row id never
/// reaches the key either way.
fn sub_session_item_key(item: &Item) -> Result<String> {
    if let Some(sub) = &item.sub_session {
        return Ok(format!("subsession:{}", sub.id));
    }
    Ok(serde_json::to_string(item)?)
}

/// Go `validateSubSessionItems`: every stored item must appear, in order, in
/// the completion snapshot's history. Refuses a stale completion snapshot
/// rather than erase independently persisted work. The forward scan mirrors
/// Go's `next` cursor: stored items only ever match snapshot items at or
/// after the previous match.
fn validate_sub_session_items(conn: &Connection, sub: &Session) -> Result<()> {
    let stored = load_items(conn, &sub.id)?;
    let mut next = 0;
    for item in &stored {
        let key = sub_session_item_key(item)?;
        let mut matched = false;
        while next < sub.messages.len() {
            let candidate = sub_session_item_key(&sub.messages[next])?;
            next += 1;
            if candidate == key {
                matched = true;
                break;
            }
        }
        if !matched {
            return Err(CoreError::Other(anyhow::anyhow!(
                "sub-session {:?} has stored history missing from completion snapshot: {}",
                sub.id,
                err_already_exists()
            )));
        }
    }
    Ok(())
}

/// Go `addItemTx` on the completion path: a nested sub-session item recurses
/// through [`save_sub_session_tx`] (the same validation flow); everything
/// else lands at the explicit position, because the item table was just
/// cleared and Go numbers items by snapshot index.
/// Go `deleteSessionTreeTx`: deletes `id` and its sub-session subtree inside
/// the caller's transaction; not-found when `id` has no row.
pub(super) fn delete_session_tree_tx(conn: &Connection, id: &str) -> Result<()> {
    for table in ["generated_media_blobs", "generated_media_manifest"] {
        conn.execute(
            &format!(
                "WITH RECURSIVE subtree(id) AS (
                     SELECT id FROM sessions WHERE id = ?1
                   UNION
                     SELECT sessions.id FROM sessions
                     JOIN subtree ON sessions.parent_id = subtree.id
                 )
                 DELETE FROM {table} WHERE session_id IN (SELECT id FROM subtree)"
            ),
            params![id],
        )
        .map_err(sql_err)?;
    }
    for table in ["think_scratchpad", "todo_lists"] {
        conn.execute(
            &format!(
                "WITH RECURSIVE subtree(id) AS (
                     SELECT id FROM sessions WHERE id = ?1
                   UNION
                     SELECT sessions.id FROM sessions
                     JOIN subtree ON sessions.parent_id = subtree.id
                 )
                 DELETE FROM {table}
                 WHERE session_id IN (SELECT id FROM subtree) OR root_id IN (SELECT id FROM subtree)"
            ),
            params![id],
        )
        .map_err(sql_err)?;
    }
    let n = conn
        .execute(
            "WITH RECURSIVE subtree(id) AS (
                 SELECT id FROM sessions WHERE id = ?1
               UNION
                 SELECT sessions.id FROM sessions
                 JOIN subtree ON sessions.parent_id = subtree.id
             )
             DELETE FROM sessions WHERE id IN (SELECT id FROM subtree)",
            params![id],
        )
        .map_err(sql_err)?;
    if n == 0 {
        return Err(err_not_found(id));
    }
    Ok(())
}

pub(super) fn add_item_tx(
    conn: &Connection,
    session_id: &str,
    position: i64,
    item: &Item,
) -> Result<()> {
    if let Some(sub) = &item.sub_session {
        save_sub_session_tx(conn, session_id, sub)?;
        conn.execute(
            "INSERT INTO session_items (session_id, position, item_type, subsession_id)
             VALUES (?1, ?2, 'subsession', ?3)",
            params![session_id, position, sub.id],
        )
        .map_err(sql_err)?;
        return Ok(());
    }
    insert_item_at(conn, session_id, position, item).map(|_| ())
}

/// Go `SQLiteSessionStore.saveSubSessionTx`: atomically store a completed
/// sub-session snapshot. A missing child row is inserted from the snapshot;
/// an existing row must keep its origin and already belong to this parent,
/// and its stored history must be covered by the snapshot; then the metadata
/// is upserted and the item table is replaced from the snapshot.
fn save_sub_session_tx(conn: &Connection, parent_id: &str, sub: &Session) -> Result<()> {
    if sub.id.is_empty() {
        return Err(err_empty_id());
    }
    if sub.id == parent_id {
        return Err(CoreError::Other(anyhow::anyhow!(
            "session {:?} cannot be its own parent",
            sub.id
        )));
    }
    let stored: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT origin, parent_id FROM sessions WHERE id = ?1",
            params![sub.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sql_err)?;
    // Go sets ParentID on the snapshot before branching; the caller's
    // session is only mutated after a successful commit.
    let mut snapshot = sub.clone();
    snapshot.parent_id = parent_id.to_string();
    match stored {
        None => {
            // Go `addSessionTx` inserts the session row; the item loop below
            // carries the history.
            upsert_meta(conn, &snapshot, None)?;
        }
        Some((origin, stored_parent)) => {
            if origin != snapshot.origin {
                return Err(CoreError::Other(anyhow::anyhow!(
                    "update sub-session {:?}: {}",
                    sub.id,
                    err_origin_mismatch()
                )));
            }
            if stored_parent.unwrap_or_default() != parent_id {
                return Err(CoreError::Other(anyhow::anyhow!(
                    "sub-session {:?} belongs to another parent: {}",
                    sub.id,
                    err_already_exists()
                )));
            }
            validate_sub_session_items(conn, &snapshot)?;
            // Go `updateSessionTx` is an origin-guarded upsert; the explicit
            // checks above already enforce origin and parent, and the
            // store's single connection serialises writers, so the plain
            // upsert suffices here.
            upsert_meta(conn, &snapshot, None)?;
            conn.execute(
                "DELETE FROM session_items WHERE session_id = ?1",
                params![snapshot.id],
            )
            .map_err(sql_err)?;
        }
    }
    for (i, item) in snapshot.messages.iter().enumerate() {
        add_item_tx(conn, &snapshot.id, i as i64, item)?;
    }
    Ok(())
}

/// Go `decodeAttributes` (store.go:889-902): a NULL or blank column decodes
/// to an empty map; JSON `null` behaves like Go's unmarshal into a nil map
/// (empty, not an error); malformed JSON is an error — callers add context.
fn decode_attributes(
    value: Option<&str>,
) -> std::result::Result<BTreeMap<String, String>, serde_json::Error> {
    match value.map(str::trim) {
        None | Some("") => Ok(BTreeMap::new()),
        Some(text) => serde_json::from_str::<Option<BTreeMap<String, String>>>(text)
            .map(|m| m.unwrap_or_default()),
    }
}

/// Go `loadSessionRow` + `scanSession`: the session row, then its items.
fn load_session(conn: &Connection, id: &str) -> Result<Session> {
    let row = conn
        .query_row(
            "SELECT origin, title, created_at, tools_approved, hide_tool_results, working_dir, max_iterations,
                    starred, input_tokens, output_tokens, cost, COALESCE(parent_id, ''), attributes,
                    title_source, title_version, title_auto_attempts, title_refined,
                    agent_model_overrides, custom_models_used, permissions, instruction_context
             FROM sessions WHERE id = ?1",
            params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i32>(6)?,
                    r.get::<_, bool>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, f64>(10)?,
                    r.get::<_, String>(11)?,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, String>(13)?,
                    r.get::<_, i64>(14)?,
                    r.get::<_, i32>(15)?,
                    r.get::<_, bool>(16)?,
                    r.get::<_, String>(17)?,
                    r.get::<_, String>(18)?,
                    r.get::<_, Option<String>>(19)?,
                    r.get::<_, Option<String>>(20)?,
                ))
            },
        )
        .optional()
        .map_err(sql_err)?
        .ok_or_else(|| err_not_found(id))?;
    let mut s = Session::new().with_id(id);
    s.origin = row.0;
    s.title = row.1;
    // Corrupt timestamps read as the zero time, like Go's tolerant scan.
    s.created_at = DateTime::parse_from_rfc3339(&row.2)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_default();
    s.tools_approved = row.3;
    s.hide_tool_results = row.4;
    s.working_dir = row.5;
    s.max_iterations = row.6;
    s.starred = row.7;
    s.input_tokens = row.8;
    s.output_tokens = row.9;
    s.cost = row.10;
    s.parent_id = row.11;
    // Go loadSession (store.go:881-884): NULL/blank columns decode to an
    // empty map; malformed JSON is an error, never a silent default.
    s.attributes = decode_attributes(row.12.as_deref())
        .map_err(|e| CoreError::Other(anyhow::anyhow!("unmarshaling session attributes: {e}")))?;
    s.title_source = TitleSource::parse(&row.13);
    s.title_version = row.14;
    s.title_auto_attempts = row.15;
    s.title_refined = row.16;
    s.agent_model_overrides = serde_json::from_str(&row.17).unwrap_or_default();
    s.custom_models_used = serde_json::from_str(&row.18).unwrap_or_default();
    // Go loadSession: a non-empty column decodes into permissions; malformed
    // JSON is an error.
    if let Some(text) = row.19.as_deref().filter(|t| !t.is_empty()) {
        s.permissions = Some(serde_json::from_str(text).map_err(|e| {
            CoreError::Other(anyhow::anyhow!("unmarshaling session permissions: {e}"))
        })?);
    }
    // Go loadSession (store.go:871-878): a non-empty column decodes into the
    // instruction context; malformed JSON is an error.
    if let Some(text) = row.20.as_deref().filter(|t| !t.is_empty()) {
        s.instruction_context = Some(serde_json::from_str(text).map_err(|e| {
            CoreError::Other(anyhow::anyhow!(
                "unmarshaling session instruction context: {e}"
            ))
        })?);
    }

    s.messages = load_items(conn, id)?;
    Ok(s)
}

/// Go `loadSessionItems`: items ordered by position. Subsession references
/// with no child row (deleted child, or a NULL reference after
/// `ON DELETE SET NULL`) are skipped, like Go skips NULL refs and orphans.
fn load_items(conn: &Connection, id: &str) -> Result<Vec<Item>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, item_type, COALESCE(agent_name, ''), message_json, implicit, subsession_id
             FROM session_items WHERE session_id = ?1 ORDER BY position",
        )
        .map_err(sql_err)?;
    let rows: Vec<ItemRow> = stmt
        .query_map(params![id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .map_err(sql_err)?
        .collect::<std::result::Result<_, _>>()
        .map_err(sql_err)?;
    let mut items = Vec::with_capacity(rows.len());
    for (row_id, kind, agent, json, implicit, sub) in rows {
        let json = json.unwrap_or_default();
        let item = match kind.as_str() {
            "message" => Item::message(Message {
                id: row_id,
                agent_name: agent,
                message: serde_json::from_str(&json)?,
                implicit,
            }),
            "subsession" => match sub {
                Some(sid) => match load_session(conn, &sid) {
                    Ok(child) => Item::sub_session(child),
                    // Orphaned reference: the child row is gone; skip like Go.
                    Err(_) => continue,
                },
                None => continue,
            },
            "error" => Item::error(serde_json::from_str(&json)?),
            "termination" => Item::termination(serde_json::from_str(&json)?),
            "evaluation" => Item::evaluation(serde_json::from_str(&json)?),
            "auxiliary_usage" => Item::auxiliary_usage(serde_json::from_str(&json)?),
            _ => serde_json::from_str(&json)?,
        };
        items.push(item);
    }
    Ok(items)
}

#[async_trait]
impl Store for SqliteSessionStore {
    fn generated_media_manifest(&self) -> Option<&dyn GeneratedMediaManifest> {
        Some(self)
    }
    fn generated_media_blob_store(&self) -> Option<&dyn GeneratedMediaBlobStore> {
        Some(self)
    }
    fn think_scratchpad_store(&self) -> Option<&dyn ThinkScratchpadStore> {
        Some(self)
    }
    fn todo_list_store(&self) -> Option<&dyn TodoListStore> {
        Some(self)
    }
    async fn add_session(&self, s: &Session) -> Result<()> {
        self.run(|c| {
            let existing: Option<String> = c
                .query_row(
                    "SELECT origin FROM sessions WHERE id = ?1",
                    params![s.id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            if let Some(o) = existing {
                if o != s.origin {
                    return Err(CoreError::Other(anyhow::anyhow!(
                        "session {} already exists with origin {o:?}",
                        s.id
                    )));
                }
            }
            let tx = c.transaction().map_err(sql_err)?;
            insert_session(&tx, s, None)?;
            tx.commit().map_err(sql_err)
        })
    }
    async fn get_session(&self, id: &str) -> Result<Session> {
        self.run(|c| load_session(c, id))
    }
    async fn get_sessions(&self) -> Result<Vec<Session>> {
        self.run(|c| {
            let ids: Vec<String> = c
                .prepare("SELECT id FROM sessions WHERE parent_id IS NULL ORDER BY created_at DESC")
                .map_err(sql_err)?
                .query_map([], |r| r.get(0))
                .map_err(sql_err)?
                .collect::<std::result::Result<_, _>>()
                .map_err(sql_err)?;
            ids.iter().map(|id| load_session(c, id)).collect()
        })
    }
    async fn get_session_summaries(&self) -> Result<Vec<Summary>> {
        // Go `GetSessionSummaries` (store.go:1122-1160): direct SQL over the
        // sessions row plus a message COUNT subquery — message_json is never
        // loaded, so listings survive corrupt item payloads.
        self.run(|c| {
            let rows = c
                .prepare(
                    "SELECT s.id, s.title, s.created_at, s.starred, s.cost, s.working_dir, s.attributes,
                            (SELECT COUNT(*) FROM session_items si
                             WHERE si.session_id = s.id AND si.item_type = 'message')
                     FROM sessions s
                     WHERE s.parent_id IS NULL OR s.parent_id = ''
                     ORDER BY s.created_at DESC",
                )
                .map_err(sql_err)?
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, f64>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, i64>(7)?,
                    ))
                })
                .map_err(sql_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(sql_err)?;
            let mut summaries = Vec::with_capacity(rows.len());
            for (id, title, created_at, starred, cost, working_dir, attributes, num) in rows {
                let attributes = decode_attributes(attributes.as_deref()).map_err(|e| {
                    CoreError::Other(anyhow::anyhow!(
                        "unmarshaling session attributes for {id}: {e}"
                    ))
                })?;
                summaries.push(Summary {
                    id,
                    title,
                    // A corrupt timestamp reads as the zero time, like Go's
                    // tolerant `parseCreatedAt` (store.go:774-781).
                    created_at: DateTime::parse_from_rfc3339(&created_at)
                        .map(|d| d.with_timezone(&Utc))
                        .unwrap_or_default(),
                    starred,
                    num_messages: num as usize,
                    cost,
                    working_dir: working_dir.unwrap_or_default(),
                    attributes,
                });
            }
            Ok(summaries)
        })
    }
    async fn delete_session(&self, id: &str) -> Result<()> {
        if id.is_empty() {
            return Err(err_empty_id());
        }
        self.run(|c| {
            // Go `deleteSessionTreeTx` (store.go:1183-1225): one transaction
            // deletes the recursive parent_id subtree. Go leans on the
            // sessions.parent_id FK (ON DELETE CASCADE) for descendant rows;
            // this schema has no such FK, so the CTE deletes them explicitly.
            // session_items rows cascade through their own FK. The
            // generated-media tables carry no FK (records may precede the
            // session row), so they are pruned explicitly first, followed by
            // the think scratchpads and todo lists keyed by or rooted at the
            // subtree (their root_id FK does not cascade when foreign keys
            // are off).
            let tx = c.transaction().map_err(sql_err)?;
            delete_session_tree_tx(&tx, id)?;
            tx.commit().map_err(sql_err)
        })
    }
    async fn update_session(&self, s: &Session) -> Result<()> {
        self.run(|c| {
            // Go `updateSessionTx`: reclassifying a persisted session is an
            // origin mismatch, never a silent overwrite.
            let stored: Option<String> = c
                .query_row(
                    "SELECT origin FROM sessions WHERE id = ?1",
                    params![s.id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            if let Some(o) = stored {
                if o != s.origin {
                    return Err(CoreError::Other(anyhow::anyhow!(
                        "update session {:?}: {}",
                        s.id,
                        err_origin_mismatch()
                    )));
                }
            }
            upsert_meta(c, s, None)
        })
    }
    async fn set_session_starred(&self, id: &str, starred: bool) -> Result<()> {
        self.run(|c| {
            let n = c
                .execute(
                    "UPDATE sessions SET starred = ?2 WHERE id = ?1",
                    params![id, starred],
                )
                .map_err(sql_err)?;
            if n == 0 {
                Err(err_not_found(id))
            } else {
                Ok(())
            }
        })
    }
    async fn add_message(&self, session_id: &str, msg: &Message) -> Result<i64> {
        self.run(|c| {
            if !exists(c, session_id)? {
                return Err(err_not_found(session_id));
            }
            insert_item(c, session_id, &Item::message(msg.clone()))
        })
    }
    async fn add_run_prompt(&self, session_id: &str, msg: &Message) -> Result<i64> {
        if session_id.is_empty() {
            return Err(err_empty_id());
        }
        let (prompt_id, row_id) = user_message_key(msg);
        if prompt_id.is_empty() && row_id == 0 {
            return self.add_message(session_id, msg).await;
        }
        // Go `addUserMessage`: look up and insert under one connection lock
        // so writers cannot append the same prompt twice.
        self.run(|c| {
            if !exists(c, session_id)? {
                return Err(err_not_found(session_id));
            }
            let stored: Option<i64> = c
                .query_row(
                    STORED_USER_MESSAGE,
                    params![session_id, row_id, prompt_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            match stored {
                Some(id) => Ok(id),
                None => insert_item(c, session_id, &Item::message(msg.clone())),
            }
        })
    }
    async fn update_message(&self, session_id: &str, message_id: i64, msg: &Message) -> Result<()> {
        self.run(|c| {
            let n = c
                .execute(
                    "UPDATE session_items SET message_json = ?3, agent_name = ?4, implicit = ?5
                     WHERE id = ?1 AND session_id = ?2 AND item_type = 'message'",
                    params![
                        message_id,
                        session_id,
                        serde_json::to_string(&msg.message)?,
                        msg.agent_name,
                        msg.implicit
                    ],
                )
                .map_err(sql_err)?;
            if n == 0 {
                return Err(CoreError::Other(anyhow::anyhow!(
                    "message {message_id} not found"
                )));
            }
            Ok(())
        })
    }
    async fn add_sub_session(&self, parent_id: &str, sub: &Session) -> Result<()> {
        // Go AddSubSession checks both IDs for emptiness. The parent
        // existence check is a Rust addition: Go's SQLite store does not
        // check, but its dangling reference would violate the foreign key
        // anyway, so a missing parent reports not-found instead.
        if parent_id.is_empty() || sub.id.is_empty() {
            return Err(err_empty_id());
        }
        self.run(|c| {
            if !exists(c, parent_id)? {
                return Err(err_not_found(parent_id));
            }
            let tx = c.transaction().map_err(sql_err)?;
            save_sub_session_tx(&tx, parent_id, sub)?;
            // Go: the parent reference is inserted only when absent, so a
            // repeated completion never duplicates the link.
            tx.execute(
                "INSERT INTO session_items (session_id, position, item_type, subsession_id)
                 SELECT ?1, (SELECT COALESCE(MAX(position), -1) + 1 FROM session_items WHERE session_id = ?1), 'subsession', ?2
                 WHERE NOT EXISTS (
                     SELECT 1 FROM session_items
                     WHERE session_id = ?1 AND item_type = 'subsession' AND subsession_id = ?2
                 )",
                params![parent_id, sub.id],
            )
            .map_err(sql_err)?;
            tx.commit().map_err(sql_err)
        })
    }
    async fn add_summary(&self, session_id: &str, item: &Item) -> Result<()> {
        self.run(|c| insert_item(c, session_id, item).map(|_| ()))
    }
    async fn persist_compaction(
        &self,
        s: &Session,
        input: i64,
        output: i64,
        item: &Item,
    ) -> Result<()> {
        if s.id.is_empty() {
            return Err(err_empty_id());
        }
        self.run(|c| {
            let tx = c.transaction().map_err(sql_err)?;
            // Go: a missing row is inserted from the snapshot; an existing row
            // only takes the new tokens and the canonical resulting cost, and
            // an origin mismatch aborts the whole transaction.
            let existing: Option<String> = tx
                .query_row(
                    "SELECT origin FROM sessions WHERE id = ?1",
                    params![s.id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            let (mut snapshot, resulting) = compaction_session_snapshot(s, input, output, item);
            match existing {
                Some(o) if o != s.origin => {
                    return Err(CoreError::Other(anyhow::anyhow!(
                        "persist compaction {:?}: {}",
                        s.id,
                        err_origin_mismatch()
                    )))
                }
                Some(_) => {}
                None => {
                    // The row is new: its items are the session's own.
                    snapshot.messages = s.messages.clone();
                    insert_session(&tx, &snapshot, None)?;
                }
            }
            tx.execute(
                "UPDATE sessions SET input_tokens = ?2, output_tokens = ?3, cost = ?4 WHERE id = ?1",
                params![s.id, input, output, resulting],
            )
            .map_err(sql_err)?;
            insert_item(&tx, &s.id, item)?;
            tx.commit().map_err(sql_err)
        })
    }
    async fn add_error(&self, session_id: &str, e: &SessionError) -> Result<()> {
        self.run(|c| {
            if !exists(c, session_id)? {
                return Err(err_not_found(session_id));
            }
            insert_item(c, session_id, &Item::error(e.clone())).map(|_| ())
        })
    }
    async fn add_termination(&self, session_id: &str, t: &Termination) -> Result<()> {
        self.run(|c| insert_item(c, session_id, &Item::termination(t.clone())).map(|_| ()))
    }
    async fn add_evaluation(&self, session_id: &str, e: &Evaluation) -> Result<()> {
        if session_id.is_empty() {
            return Err(err_empty_id());
        }
        let json = serde_json::to_string(e)
            .map_err(|e| CoreError::Other(anyhow::anyhow!("marshaling evaluation: {e}")))?;
        // Go store.go:1842: deduplicate in the same statement so concurrent
        // deliveries cannot race.
        self.run(|c| {
            c.execute(
                "INSERT INTO session_items (session_id, position, item_type, message_json)
                 SELECT ?1, (SELECT COALESCE(MAX(position), -1) + 1 FROM session_items WHERE session_id = ?1), 'evaluation', ?2
                 WHERE NOT EXISTS (SELECT 1 FROM session_items WHERE session_id = ?1 AND item_type = 'evaluation' AND json_extract(message_json, '$.id') = ?3)",
                params![session_id, json, e.id],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }
    fn supports_auxiliary_usage(&self) -> bool {
        true
    }
    /// Go `SQLiteSessionStore.AddAuxiliaryUsage`: the payload goes in
    /// message_json, deduplicated by ID like `add_evaluation`.
    async fn add_auxiliary_usage(&self, session_id: &str, record: &AuxiliaryUsage) -> Result<()> {
        if session_id.is_empty() {
            return Err(err_empty_id());
        }
        let json = serde_json::to_string(record)
            .map_err(|e| CoreError::Other(anyhow::anyhow!("marshaling auxiliary usage: {e}")))?;
        self.run(|c| {
            c.execute(
                "INSERT INTO session_items (session_id, position, item_type, message_json)
                 SELECT ?1, (SELECT COALESCE(MAX(position), -1) + 1 FROM session_items WHERE session_id = ?1), 'auxiliary_usage', ?2
                 WHERE NOT EXISTS (SELECT 1 FROM session_items WHERE session_id = ?1 AND item_type = 'auxiliary_usage' AND json_extract(message_json, '$.id') = ?3)",
                params![session_id, json, record.id],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }
    /// Go `SQLiteSessionStore.ResumeMetadata`: reads the resume fields
    /// without loading the transcript. The schema has no `safety_policy`
    /// column yet, so the policy stays legacy and follows `tools_approved`.
    async fn resume_metadata(&self, id: &str) -> Result<Session> {
        if id.is_empty() {
            return Err(err_empty_id());
        }
        let id = id.to_string();
        self.run(move |c| {
            let row = c
                .query_row(
                    "SELECT id, working_dir, tools_approved, permissions FROM sessions WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, bool>(2)?,
                            r.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(sql_err)?;
            let Some((sid, dir, approved, permissions)) = row else {
                return Err(err_not_found(&id));
            };
            let mut sess = Session::new();
            sess.id = sid;
            sess.working_dir = dir.unwrap_or_default();
            sess.tools_approved = approved;
            sess.permissions = match permissions.filter(|p| !p.is_empty()) {
                Some(p) => Some(serde_json::from_str(&p).map_err(|e| {
                    CoreError::Other(anyhow::anyhow!("invalid session permissions: {e}"))
                })?),
                None => None,
            };
            Ok(sess)
        })
    }
    async fn update_session_tokens(
        &self,
        session_id: &str,
        input: i64,
        output: i64,
        cost: f64,
    ) -> Result<()> {
        self.run(|c| {
            c.execute(
                "UPDATE sessions SET input_tokens = ?2, output_tokens = ?3, cost = ?4 WHERE id = ?1",
                params![session_id, input, output, cost],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }
    async fn update_session_title(&self, session_id: &str, title: &str) -> Result<()> {
        self.run(|c| {
            c.execute(
                "UPDATE sessions SET title = ?2, title_source = 'manual', title_version = title_version + 1
                 WHERE id = ?1",
                params![session_id, title],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }
    async fn get_session_by_origin(&self, id: &str, origin: &str) -> Result<Session> {
        if id.is_empty() {
            return Err(err_empty_id());
        }
        self.run(|c| {
            let found: bool = c
                .query_row(
                    "SELECT 1 FROM sessions WHERE id = ?1 AND origin = ?2",
                    params![id, origin],
                    |_| Ok(()),
                )
                .optional()
                .map_err(sql_err)?
                .is_some();
            if !found {
                return Err(err_not_found(id));
            }
            load_session(c, id)
        })
    }
    async fn update_title_state(
        &self,
        id: &str,
        origin: &str,
        change: TitleChange,
    ) -> Result<(TitleState, bool)> {
        if id.is_empty() {
            return Err(err_empty_id());
        }
        self.run(|c| {
            let stored = c
                .query_row(
                    "SELECT origin, title, title_source, title_version, title_auto_attempts, title_refined
                     FROM sessions WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i32>(4)?,
                            r.get::<_, bool>(5)?,
                        ))
                    },
                )
                .optional()
                .map_err(sql_err)?
                .ok_or_else(|| err_not_found(id))?;
            if stored.0 != origin {
                return Err(err_origin_mismatch());
            }
            let mut state = TitleState {
                title: stored.1,
                source: TitleSource::parse(&stored.2),
                version: stored.3,
                auto_attempts: stored.4,
                refined: stored.5,
            };
            state.source = normalize_title_source(&state.title, state.source);
            let mut next = state.clone();
            if !change(&mut next) {
                return Ok((state, false));
            }
            c.execute(
                "UPDATE sessions SET title = ?2, title_source = ?3, title_version = ?4, title_auto_attempts = ?5, title_refined = ?6
                 WHERE id = ?1",
                params![id, next.title, next.source.as_str(), next.version, next.auto_attempts, next.refined],
            )
            .map_err(sql_err)?;
            Ok((next, true))
        })
    }
    async fn close(&self) -> Result<()> {
        self.conn.lock().unwrap().take();
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn sqlite_open_creates_missing_parent_dir() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("fresh-home")
            .join(".cagent")
            .join("session.db");
        SqliteSessionStore::open(&path).expect("open must create the parent dir");
        assert!(path.exists());
    }
    use super::*;
    use crate::session::MAX_AUTO_TITLE_ATTEMPTS;
    use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage};
    use std::sync::Arc;

    fn stores() -> Vec<(&'static str, Arc<dyn Store>)> {
        vec![
            ("memory", Arc::new(InMemorySessionStore::new())),
            ("sqlite", Arc::new(SqliteSessionStore::in_memory().unwrap())),
        ]
    }

    #[tokio::test]
    async fn store_agent_name_roundtrip() {
        for (name, st) in stores() {
            let mut s = Session::new().with_title("t");
            s.add_message(Message::user("hi"));
            s.add_message(Message::agent("root", ChatMessage::assistant("hello")));
            st.add_session(&s).await.unwrap();
            let got = st.get_session(&s.id).await.unwrap();
            assert_eq!(got.messages.len(), 2, "{name}");
            assert_eq!(
                got.messages[1].message.as_ref().unwrap().agent_name,
                "root",
                "{name}"
            );
            assert_eq!(got.title, "t", "{name}");
        }
    }

    #[tokio::test]
    async fn store_multiple_agents_and_add_message() {
        for (name, st) in stores() {
            let s = Session::new();
            st.add_session(&s).await.unwrap();
            let id1 = st
                .add_message(&s.id, &Message::agent("a", ChatMessage::assistant("1")))
                .await
                .unwrap();
            let id2 = st
                .add_message(&s.id, &Message::agent("b", ChatMessage::assistant("2")))
                .await
                .unwrap();
            assert_ne!(id1, id2, "{name}");
            st.update_message(
                &s.id,
                id2,
                &Message::agent("b", ChatMessage::assistant("2!")),
            )
            .await
            .unwrap();
            let got = st.get_session(&s.id).await.unwrap();
            let agents: Vec<_> = got
                .messages
                .iter()
                .map(|i| i.message.as_ref().unwrap().agent_name.clone())
                .collect();
            assert_eq!(agents, vec!["a", "b"], "{name}");
            assert_eq!(
                got.messages[1].message.as_ref().unwrap().message.content,
                "2!",
                "{name}"
            );
            assert!(
                st.add_message("missing", &Message::user("x"))
                    .await
                    .is_err(),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn get_sessions_and_summaries() {
        for (name, st) in stores() {
            for t in ["a", "b"] {
                let mut s = Session::new().with_title(t).with_working_dir("/w");
                s.add_message(Message::user("q"));
                s.cost = 0.5;
                st.add_session(&s).await.unwrap();
            }
            let sums = st.get_session_summaries().await.unwrap();
            assert_eq!(sums.len(), 2, "{name}");
            assert!(
                sums.iter()
                    .all(|s| s.num_messages == 1 && s.working_dir == "/w" && s.cost == 0.5),
                "{name}"
            );
        }
    }

    // Extra pin for Go `InMemorySessionStore.GetSessionSummaries`
    // (store.go:226-249): sessions with a parent_id set are skipped. Go has
    // no direct store-level test for the filter — its coverage is acp
    // `TestListSessionsStoreSummariesExcludeChildren`, ported 1:1 in
    // crates/acp/src/list_tests.rs.
    #[tokio::test]
    async fn get_session_summaries_exclude_children() {
        for (name, st) in stores() {
            let root = Session::new().with_id("root");
            st.add_session(&root).await.unwrap();
            let child = Session::new().with_id("child").with_parent_id("root");
            st.add_session(&child).await.unwrap();
            let summaries = st.get_session_summaries().await.unwrap();
            assert_eq!(summaries.len(), 1, "{name}");
            assert_eq!(summaries[0].id, "root", "{name}");
        }
    }

    #[tokio::test]
    async fn update_session_lazy_creation_keeps_items() {
        for (name, st) in stores() {
            let mut s = Session::new().with_title("one");
            st.update_session(&s).await.unwrap();
            st.add_message(&s.id, &Message::user("kept")).await.unwrap();
            s.title = "two".into();
            st.update_session(&s).await.unwrap();
            let got = st.get_session(&s.id).await.unwrap();
            assert_eq!(
                (got.title.as_str(), got.messages.len()),
                ("two", 1),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn add_error_roundtrip_and_not_found() {
        for (name, st) in stores() {
            let s = Session::new();
            st.add_session(&s).await.unwrap();
            let e = SessionError {
                message: "boom".into(),
                code: "model_error".into(),
                agent_name: "root".into(),
                created_at: "x".into(),
            };
            st.add_error(&s.id, &e).await.unwrap();
            assert_eq!(
                st.get_session(&s.id).await.unwrap().get_all_errors(),
                vec![e.clone()],
                "{name}"
            );
            assert!(st.add_error("nope", &e).await.is_err(), "{name}");
        }
    }

    #[tokio::test]
    async fn sub_session_is_embedded_and_reloaded() {
        for (name, st) in stores() {
            let parent = Session::new();
            st.add_session(&parent).await.unwrap();
            let mut child = Session::new().with_parent_id(parent.id.clone());
            child.add_message(Message::agent("child", ChatMessage::assistant("done")));
            st.add_sub_session(&parent.id, &child).await.unwrap();
            let got = st.get_session(&parent.id).await.unwrap();
            let sub = got.messages[0].sub_session.as_ref().expect("embedded");
            assert_eq!(sub.get_last_assistant_message_content(), "done", "{name}");
            assert_eq!(
                st.get_sessions().await.unwrap().len(),
                1,
                "{name}: sub-sessions are not standalone"
            );
        }
    }

    #[tokio::test]
    async fn compaction_summary_and_tokens_persist() {
        for (name, st) in stores() {
            let mut s = Session::new();
            s.add_message(Message::user("q"));
            st.add_session(&s).await.unwrap();
            st.persist_compaction(&s, 10, 2, &Item::summary("sum", 0))
                .await
                .unwrap();
            st.update_session_tokens(&s.id, 10, 2, 1.25).await.unwrap();
            let got = st.get_session(&s.id).await.unwrap();
            assert_eq!(got.last_summary(), "sum", "{name}");
            assert_eq!(
                (got.input_tokens, got.output_tokens, got.cost),
                (10, 2, 1.25),
                "{name}: costs survive reload"
            );
        }
    }

    #[tokio::test]
    async fn termination_roundtrip_and_starred() {
        for (name, st) in stores() {
            let mut s = Session::new();
            s.starred = true;
            st.add_session(&s).await.unwrap();
            assert!(
                st.get_session(&s.id).await.unwrap().starred,
                "{name}: add preserves starred"
            );
            st.set_session_starred(&s.id, false).await.unwrap();
            let t = Termination {
                reason: "budget_exceeded".into(),
                budget: "run".into(),
                ..Default::default()
            };
            st.add_termination(&s.id, &t).await.unwrap();
            let got = st.get_session(&s.id).await.unwrap();
            assert!(!got.starred, "{name}");
            assert_eq!(got.termination(), Some(&t), "{name}");
        }
    }

    #[tokio::test]
    async fn origin_cannot_change_and_delete() {
        for (name, st) in stores() {
            let s = Session::new().with_origin("api");
            st.add_session(&s).await.unwrap();
            let clash = s.clone().with_origin("tui");
            assert!(st.add_session(&clash).await.is_err(), "{name}");
            st.delete_session(&s.id).await.unwrap();
            assert!(st.get_session(&s.id).await.is_err(), "{name}");
            assert!(st.delete_session(&s.id).await.is_err(), "{name}");
        }
    }

    // Ports of `pkg/session/delete_subtree_test.go`. Subtree pruning of the
    // think scratchpads and todo lists is covered by their own deletion
    // tests (think_scratchpad_test.rs, todo_lists_test.rs). Go's
    // `TestDeleteSessionCanceledBeforeMutation` is N/A too — the Rust `Store`
    // trait has no context parameter, so there is no cancellation point.

    // Go `TestDeleteSessionRemovesSubtreeAndStoredMedia`
    // (delete_subtree_test.go:13). Go enables `PRAGMA foreign_keys = ON` for
    // the SQLite store; the Rust store sets it at open (`from_connection`).
    // Media assertions dropped (N/A).
    #[tokio::test]
    async fn delete_session_removes_subtree() {
        for (name, st) in stores() {
            for (id, parent) in [
                ("root", ""),
                ("child", "root"),
                ("grandchild", "child"),
                ("kept", ""),
            ] {
                let mut s = Session::new().with_id(id).with_parent_id(parent);
                s.add_message(Message::user("history"));
                st.add_session(&s).await.unwrap();
            }
            st.delete_session("root").await.unwrap();
            for id in ["root", "child", "grandchild"] {
                let err = st.get_session(id).await.unwrap_err();
                assert!(is_not_found(&err), "{name}/{id}: {err}");
            }
            assert!(st.get_session("kept").await.is_ok(), "{name}");
            let err = st.delete_session("root").await.unwrap_err();
            assert!(is_not_found(&err), "{name}: re-delete: {err}");
        }
    }

    // Go `TestSQLiteDeleteSubtreeRollback` (delete_subtree_test.go:62): a
    // trigger aborting DELETE on sessions leaves the whole tree (and its
    // media, N/A) untouched. SQLite-only, like Go.
    #[tokio::test]
    async fn sqlite_delete_subtree_rollback() {
        let st = SqliteSessionStore::in_memory().unwrap();
        st.add_session(&Session::new().with_id("root"))
            .await
            .unwrap();
        st.add_session(&Session::new().with_id("child").with_parent_id("root"))
            .await
            .unwrap();
        st.run(|c| {
            c.execute_batch(
                "CREATE TRIGGER block_delete BEFORE DELETE ON sessions
                 BEGIN SELECT RAISE(ABORT, 'delete blocked'); END",
            )
            .map_err(sql_err)
        })
        .unwrap();
        let err = st.delete_session("root").await.unwrap_err();
        assert!(err.to_string().contains("delete blocked"), "{err}");
        assert!(st.get_session("root").await.is_ok());
        assert!(st.get_session("child").await.is_ok());
    }

    // Go `TestDeleteSessionPrunesEmbeddedGrandchildMedia`
    // (delete_subtree_test.go:84): the grandchild is reachable only through
    // the embedded sub-session link. Media pruning is N/A; the session-side
    // assertions pin that deleting the root removes the embedded subtree.
    // Deviation: Go's stores register sub-sessions as standalone entries
    // (in-memory `AddSubSession` stores the child in the map), while the Rust
    // in-memory store embeds only (documented gap — the child is not
    // retrievable by id there), so the child/grandchild lookups are asserted
    // for the SQLite store only.
    #[tokio::test]
    async fn delete_session_prunes_embedded_subtree() {
        for (name, st) in stores() {
            let root = Session::new().with_id("root");
            st.add_session(&root).await.unwrap();
            let mut child = Session::new().with_id("child").with_parent_id("root");
            let grandchild = Session::new().with_id("grandchild").with_parent_id("child");
            child.add_sub_session(grandchild);
            st.add_sub_session("root", &child).await.unwrap();
            st.delete_session("root").await.unwrap();
            let err = st.get_session("root").await.unwrap_err();
            assert!(is_not_found(&err), "{name}: {err}");
            if name == "sqlite" {
                for id in ["child", "grandchild"] {
                    let err = st.get_session(id).await.unwrap_err();
                    assert!(is_not_found(&err), "{name}/{id}: {err}");
                }
            }
        }
    }

    // Go `TestDeleteSessionConcurrentUnrelatedChildRegistration`
    // (delete_subtree_test.go:105): deleting unrelated sessions while
    // children are being registered under another root must not touch the
    // root or its children. In-memory only, like Go. Deviations: Go's
    // in-memory store registers sub-sessions as standalone entries, so its
    // final check is `GetSession(child)`; the Rust in-memory store embeds
    // only, so the port checks the root survives with all 100 children
    // embedded. Go's `AddLiveSubSession` prelude has no store-API
    // counterpart (the Rust store snapshots at `add_session`), so the race
    // starts from a bare root. `multi_thread` flavor: Go runs the two loops
    // in parallel goroutines; a current-thread runtime would serialize the
    // tasks and defeat the point.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_session_concurrent_unrelated_child_registration() {
        let store = Arc::new(InMemorySessionStore::new());
        store
            .add_session(&Session::new().with_id("unrelated"))
            .await
            .unwrap();
        let delete_ids: Vec<String> = (0..100).map(|i| format!("delete-{i}")).collect();
        for id in &delete_ids {
            store
                .add_session(&Session::new().with_id(id.as_str()))
                .await
                .unwrap();
        }

        let registrar = {
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                for i in 0..100 {
                    let child = Session::new().with_id(format!("child-{i}"));
                    store.add_sub_session("unrelated", &child).await.unwrap();
                }
            })
        };
        let deleter = {
            let store = Arc::clone(&store);
            let delete_ids = delete_ids.clone();
            tokio::spawn(async move {
                for id in &delete_ids {
                    store.delete_session(id).await.unwrap();
                }
            })
        };
        registrar.await.unwrap();
        deleter.await.unwrap();

        for id in &delete_ids {
            let err = store.get_session(id).await.unwrap_err();
            assert!(is_not_found(&err), "{id}");
        }
        let root = store.get_session("unrelated").await.unwrap();
        let embedded = root
            .messages
            .iter()
            .filter(|m| m.sub_session.is_some())
            .count();
        assert_eq!(embedded, 100, "root survives with all children embedded");
    }

    #[tokio::test]
    async fn sqlite_file_survives_reopen_and_close_rejects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let mut s = Session::new().with_title("persisted");
        s.add_message(Message {
            message: ChatMessage::new(MessageRole::User, "ünïcødé ✓"),
            ..Default::default()
        });
        {
            let st = SqliteSessionStore::open(&path).unwrap();
            st.add_session(&s).await.unwrap();
            st.close().await.unwrap();
            assert!(
                st.get_session(&s.id).await.is_err(),
                "closed store rejects calls"
            );
        }
        let st = SqliteSessionStore::open(&path).unwrap();
        let got = st.get_session(&s.id).await.unwrap();
        assert_eq!(
            got.messages[0].message.as_ref().unwrap().message.content,
            "ünïcødé ✓"
        );
    }

    #[tokio::test]
    async fn concurrent_add_message_ids_unique() {
        for (name, st) in stores() {
            let s = Session::new();
            st.add_session(&s).await.unwrap();
            let mut set = tokio::task::JoinSet::new();
            for i in 0..20 {
                let st = st.clone();
                let id = s.id.clone();
                set.spawn(async move {
                    st.add_message(&id, &Message::user(format!("m{i}")))
                        .await
                        .unwrap()
                });
            }
            let mut ids = Vec::new();
            while let Some(r) = set.join_next().await {
                ids.push(r.unwrap());
            }
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), 20, "{name}");
            assert_eq!(
                st.get_session(&s.id).await.unwrap().messages.len(),
                20,
                "{name}"
            );
        }
    }

    // Go TestStores_TitleOwnershipRefinementAndMigration: one suite over both
    // stores; SQLite additionally re-reads the persisted state after the
    // conditional regeneration.
    async fn title_ownership_suite(st: &dyn Store, reload: bool) {
        // Two callers that loaded the same state can spend only one attempt.
        let mut sess = Session::new();
        st.add_session(&sess).await.unwrap();

        let mut sibling = sess.clone();
        let start = sess.title_state();
        let (claim, applied) = sess.claim_auto_title(Some(st), start).await.unwrap();
        assert!(applied);
        let sib_start = sibling.title_state();
        let (current, ok) = sibling.claim_auto_title(Some(st), sib_start).await.unwrap();
        assert!(!ok);
        assert_eq!(claim, current);
        let initial = claim.clone();

        let (st1, applied) = sess
            .save_auto_title(Some(st), claim.clone(), "Auto Title")
            .await
            .unwrap();
        assert!(applied);
        assert_eq!(
            st1,
            TitleState {
                title: "Auto Title".into(),
                source: TitleSource::Auto,
                version: 1,
                auto_attempts: 1,
                ..Default::default()
            }
        );

        // KEEP refinement sets refined without bumping the version.
        let claim_start = st1.clone();
        let (claim2, applied) = sess.claim_auto_title(Some(st), claim_start).await.unwrap();
        assert!(applied);
        let (st2, applied) = sess
            .save_auto_title(Some(st), claim2.clone(), "")
            .await
            .unwrap();
        assert!(applied);
        assert_eq!(
            st2,
            TitleState {
                title: "Auto Title".into(),
                source: TitleSource::Auto,
                version: 1,
                auto_attempts: 2,
                refined: true,
            }
        );

        for late in [initial, claim2.clone(), st2.clone()] {
            let (current, ok) = sibling
                .save_auto_title(Some(st), late, "Too late")
                .await
                .unwrap();
            assert!(!ok);
            assert_eq!(st2, current);
        }

        // Concurrent manual edit beats the late auto title, and a stale
        // UpdateSession cannot revert it.
        let mut stale_handle = sess.clone();
        let (stm, applied) = sess
            .save_manual_title(Some(st), "Manual Title", -1)
            .await
            .unwrap();
        assert!(applied);
        assert_eq!(stm.source, TitleSource::Manual);
        assert_eq!(stm.version, 2);

        // Delayed auto title must be rejected without changing the claim count.
        let (late_state, applied) = stale_handle
            .save_auto_title(Some(st), claim2, "Late Auto")
            .await
            .unwrap();
        assert!(!applied);
        assert_eq!(late_state.title, "Manual Title");
        assert_eq!(late_state.source, TitleSource::Manual);
        assert_eq!(late_state.auto_attempts, 2);

        // Stale UpdateSession must preserve manual title and version.
        stale_handle.title = "Stale Auto".into();
        stale_handle.title_source = TitleSource::Auto;
        stale_handle.title_version = 1;
        st.update_session(&stale_handle).await.unwrap();

        let got = st.get_session(&sess.id).await.unwrap();
        assert_eq!(got.title_snapshot(), "Manual Title");
        assert_eq!(got.title_state().source, TitleSource::Manual);
        assert_eq!(got.title_state().auto_attempts, 2);

        // Conditional manual /title regeneration rejects if the version moved
        // concurrently.
        let (rej, applied) = sess
            .save_manual_title(Some(st), "Regenerated", 1)
            .await
            .unwrap();
        assert!(!applied);
        assert_eq!(rej.title, "Manual Title");

        let (ren, applied) = sess
            .save_manual_title(Some(st), "Regenerated", 2)
            .await
            .unwrap();
        assert!(applied);
        assert_eq!(ren.title, "Regenerated");
        assert_eq!(ren.version, 3);

        if reload {
            let got = st.get_session(&sess.id).await.unwrap();
            assert_eq!(
                got.title_state(),
                TitleState {
                    title: "Regenerated".into(),
                    source: TitleSource::Manual,
                    version: 3,
                    auto_attempts: 2,
                    refined: true,
                }
            );
        }

        st.delete_session(&sess.id).await.unwrap();
        let err = sess
            .save_auto_title(Some(st), claim, "Deleted")
            .await
            .unwrap_err();
        assert!(is_not_found(&err));
        let err = sess
            .save_manual_title(Some(st), "Deleted", ren.version)
            .await
            .unwrap_err();
        assert!(is_not_found(&err));
        assert!(st.get_session(&sess.id).await.is_err());

        // Attempts are spent even when nothing is saved.
        let exhausted = Session::new();
        st.add_session(&exhausted).await.unwrap();
        for i in 0..=MAX_AUTO_TITLE_ATTEMPTS {
            let mut handle = st.get_session(&exhausted.id).await.unwrap();
            let start = handle.title_state();
            let (state, claimed) = handle.claim_auto_title(Some(st), start).await.unwrap();
            assert_eq!(claimed, i < MAX_AUTO_TITLE_ATTEMPTS);
            assert_eq!(state.auto_attempts, (i + 1).min(MAX_AUTO_TITLE_ATTEMPTS));
        }
    }

    #[tokio::test]
    async fn stores_title_ownership_refinement_and_migration() {
        for (name, st) in stores() {
            title_ownership_suite(&*st, name == "sqlite").await;
        }
    }

    // Go TestSQLiteMigration034_FreezesLegacyTitlesAsManual: a baseline-schema
    // database gains the title columns, and pre-existing titles freeze as
    // manual exactly once (empty titles stay unset).
    #[tokio::test]
    async fn sqlite_migration_034_freezes_legacy_titles_as_manual() {
        const LEGACY_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS migrations (
    id INTEGER PRIMARY KEY,
    name TEXT UNIQUE NOT NULL,
    description TEXT,
    applied_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    origin TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    tools_approved BOOLEAN NOT NULL DEFAULT 0,
    hide_tool_results BOOLEAN NOT NULL DEFAULT 0,
    working_dir TEXT NOT NULL DEFAULT '',
    max_iterations INTEGER NOT NULL DEFAULT 0,
    starred BOOLEAN NOT NULL DEFAULT 0,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cost REAL NOT NULL DEFAULT 0,
    parent_id TEXT,
    attributes TEXT NOT NULL DEFAULT '{}'
);
"#;
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(LEGACY_SCHEMA).unwrap();
        for (id, title) in [
            ("legacy-named", "Existing Legacy Title"),
            ("legacy-empty", "   "),
        ] {
            conn.execute(
                "INSERT INTO sessions (id, origin, title, created_at, tools_approved, hide_tool_results,
                                          working_dir, max_iterations, starred, input_tokens, output_tokens,
                                          cost, parent_id, attributes)
                 VALUES (?1, '', ?2, '2026-01-01T00:00:00Z', 0, 0, '', 0, 0, 0, 0, 0, NULL, '{}')",
                params![id, title],
            )
            .unwrap();
        }
        let store = SqliteSessionStore::from_connection(conn).unwrap();

        let named = store.get_session("legacy-named").await.unwrap();
        assert_eq!(named.title_state().source, TitleSource::Manual);
        assert_eq!(named.title_state().auto_title_turn(true), 0);

        let empty = store.get_session("legacy-empty").await.unwrap();
        assert_eq!(empty.title_state().source, TitleSource::Unset);
        assert!(empty.title_snapshot().trim().is_empty());
        assert_eq!(empty.title_state().auto_title_turn(true), 1);

        // The freeze happens exactly once: the migration record gates it, so
        // a later write that leaves the source unset is not re-frozen on
        // reopen (read-time normalization still reports Manual).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(LEGACY_SCHEMA).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, origin, title, created_at, tools_approved, hide_tool_results,
                                          working_dir, max_iterations, starred, input_tokens, output_tokens,
                                          cost, parent_id, attributes)
                 VALUES ('legacy-named', '', 'Existing Legacy Title', '2026-01-01T00:00:00Z', 0, 0, '', 0, 0, 0, 0, 0, NULL, '{}')",
                [],
            )
            .unwrap();
        }
        let store = SqliteSessionStore::open(&path).unwrap();
        assert_eq!(raw_title_source(&path, "legacy-named"), "manual");
        store.close().await.unwrap();
        {
            // A later write deliberately leaves the source unset.
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "UPDATE sessions SET title_source = '' WHERE id = 'legacy-named'",
                [],
            )
            .unwrap();
        }
        let store = SqliteSessionStore::open(&path).unwrap();
        assert_eq!(raw_title_source(&path, "legacy-named"), "");
        let named = store.get_session("legacy-named").await.unwrap();
        assert_eq!(named.title_state().source, TitleSource::Manual);
        store.close().await.unwrap();
    }

    fn raw_title_source(path: &Path, id: &str) -> String {
        let conn = Connection::open(path).unwrap();
        conn.query_row(
            "SELECT title_source FROM sessions WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap()
    }

    // Go TestSessionOriginRoundTripAndLookup.
    #[tokio::test]
    async fn session_origin_round_trip_and_lookup() {
        for (name, st) in stores() {
            let run_session = Session::new().with_id("run-session");
            let a2a_session = Session::new()
                .with_id("a2a-session")
                .with_origin("a2a")
                .with_user_message("hello");
            st.add_session(&run_session).await.unwrap();
            st.add_session(&a2a_session).await.unwrap();

            let got = st
                .get_session_by_origin(&a2a_session.id, "a2a")
                .await
                .unwrap();
            assert_eq!(got.origin, "a2a", "{name}");
            // Go compares chat.Message values; the wrapper row id differs by
            // design after a SQLite roundtrip.
            let inner = |s: &Session| {
                s.get_all_messages()
                    .into_iter()
                    .map(|m| m.message)
                    .collect::<Vec<_>>()
            };
            assert_eq!(inner(&got), inner(&a2a_session), "{name}");

            // Known id, wrong origin: not found (Go collapses both cases).
            assert!(
                st.get_session_by_origin(&run_session.id, "a2a")
                    .await
                    .is_err()
            );
            let err = st.get_session_by_origin("", "a2a").await.unwrap_err();
            assert!(err.to_string().contains("empty"), "{name}: {err}");

            let mut updated = a2a_session.clone();
            updated.set_title("updated");
            st.update_session(&updated).await.unwrap();
            let got = st.get_session(&a2a_session.id).await.unwrap();
            assert_eq!(got.origin, "a2a", "{name}");
            assert_eq!(got.title_snapshot(), "updated", "{name}");
        }
    }

    // Go TestStorePermissions.
    #[tokio::test]
    async fn store_permissions() {
        for (name, st) in stores() {
            let mut session = Session::new().with_id("permissions-session");
            session.permissions = Some(crate::session::PermissionsConfig {
                allow: vec!["read_*".into(), "think".into()],
                deny: vec!["shell:cmd=rm*".into(), "dangerous_tool".into()],
                ..Default::default()
            });
            st.add_session(&session).await.unwrap();

            let retrieved = st.get_session("permissions-session").await.unwrap();
            let perms = retrieved.permissions.expect("permissions");
            assert_eq!(perms.allow, ["read_*", "think"], "{name}");
            assert_eq!(perms.deny, ["shell:cmd=rm*", "dangerous_tool"], "{name}");
        }
    }

    // Go TestStorePermissions_NilPermissions.
    #[tokio::test]
    async fn store_permissions_nil_permissions() {
        for (name, st) in stores() {
            let session = Session::new().with_id("no-permissions-session");
            st.add_session(&session).await.unwrap();
            let retrieved = st.get_session("no-permissions-session").await.unwrap();
            assert!(retrieved.permissions.is_none(), "{name}");
        }
    }

    // Go TestUpdateSession_Permissions.
    #[tokio::test]
    async fn update_session_permissions() {
        for (name, st) in stores() {
            let mut session = Session::new().with_id("update-permissions-session");
            st.add_session(&session).await.unwrap();

            session.permissions = Some(crate::session::PermissionsConfig {
                allow: vec!["safe_*".into()],
                deny: vec!["dangerous_*".into()],
                ..Default::default()
            });
            st.update_session(&session).await.unwrap();

            let retrieved = st.get_session("update-permissions-session").await.unwrap();
            let perms = retrieved.permissions.expect("permissions");
            assert_eq!(perms.allow, ["safe_*"], "{name}");
            assert_eq!(perms.deny, ["dangerous_*"], "{name}");
        }
    }

    // Go TestAgentModelOverrides_SQLite.
    #[tokio::test]
    async fn agent_model_overrides_roundtrip() {
        for (name, st) in stores() {
            let mut session = Session::new()
                .with_id("model-override-session")
                .with_title("Test Session");
            session.set_agent_model_override("root", "openai/gpt-4o");
            session.set_agent_model_override("researcher", "anthropic/claude-sonnet-4-0");
            st.add_session(&session).await.unwrap();

            let retrieved = st.get_session("model-override-session").await.unwrap();
            assert_eq!(retrieved.agent_model_overrides.len(), 2, "{name}");
            assert_eq!(
                retrieved.agent_model_overrides["root"], "openai/gpt-4o",
                "{name}"
            );
            assert_eq!(
                retrieved.agent_model_overrides["researcher"], "anthropic/claude-sonnet-4-0",
                "{name}"
            );
            // Custom-model history persists alongside the overrides.
            assert_eq!(
                retrieved.custom_models_used, session.custom_models_used,
                "{name}"
            );
        }
    }

    // Go TestAgentModelOverrides_Update.
    #[tokio::test]
    async fn agent_model_overrides_update() {
        for (name, st) in stores() {
            let mut session = Session::new()
                .with_id("update-model-override-session")
                .with_title("Test Session");
            st.add_session(&session).await.unwrap();

            session.set_agent_model_override("root", "google/gemini-2.5-flash");
            st.update_session(&session).await.unwrap();

            let retrieved = st
                .get_session("update-model-override-session")
                .await
                .unwrap();
            assert_eq!(retrieved.agent_model_overrides.len(), 1, "{name}");
            assert_eq!(
                retrieved.agent_model_overrides["root"], "google/gemini-2.5-flash",
                "{name}"
            );
        }
    }

    // Go TestAgentModelOverrides_EmptyMap.
    #[tokio::test]
    async fn agent_model_overrides_empty() {
        for (name, st) in stores() {
            let session = Session::new()
                .with_id("no-override-session")
                .with_title("Test Session");
            st.add_session(&session).await.unwrap();

            let retrieved = st.get_session("no-override-session").await.unwrap();
            assert!(retrieved.agent_model_overrides.is_empty(), "{name}");
            assert!(retrieved.custom_models_used.is_empty(), "{name}");
        }
    }

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn agent_chat(content: &str, cost: f64) -> ChatMessage {
        let mut m = ChatMessage::assistant(content);
        m.cost = cost;
        m
    }

    // Go TestSessionOriginCannotChange (store_memory_test.go): both stores
    // reject an upsert that attempts to reclassify a persisted session.
    #[tokio::test]
    async fn session_origin_cannot_change() {
        for (name, st) in stores() {
            let existing = Session::new()
                .with_id("origin-immutable")
                .with_origin("run")
                .with_title("original");
            st.add_session(&existing).await.unwrap();

            let replacement = Session::new()
                .with_id("origin-immutable")
                .with_origin("a2a")
                .with_title("replacement");
            let err = st.update_session(&replacement).await.unwrap_err();
            assert!(err.to_string().contains("origin"), "{name}: {err}");

            let got = st.get_session("origin-immutable").await.unwrap();
            assert_eq!(got.origin, "run", "{name}");
            assert_eq!(got.title_snapshot(), "original", "{name}");
        }
    }

    // Go TestAddSessionRejectsConflictingOrigin (store_memory_test.go):
    // adding a duplicate ID cannot reclassify an existing session.
    #[tokio::test]
    async fn add_session_rejects_conflicting_origin() {
        for (name, st) in stores() {
            let existing = Session::new()
                .with_id("origin-add-conflict")
                .with_origin("run")
                .with_title("original");
            st.add_session(&existing).await.unwrap();

            let clash = Session::new()
                .with_id("origin-add-conflict")
                .with_origin("a2a")
                .with_title("replacement");
            assert!(st.add_session(&clash).await.is_err(), "{name}");

            let got = st.get_session("origin-add-conflict").await.unwrap();
            assert_eq!(got.origin, "run", "{name}");
            assert_eq!(got.title_snapshot(), "original", "{name}");
        }
    }

    // Go TestStoresUpdateMessageIsScopedToSession
    // (store_update_message_test.go).
    #[tokio::test]
    async fn stores_update_message_is_scoped_to_session() {
        for (name, st) in stores() {
            let owner = Session::new();
            let other = Session::new();
            st.add_session(&owner).await.unwrap();
            st.add_session(&other).await.unwrap();
            let message_id = st
                .add_message(&owner.id, &Message::user("original"))
                .await
                .unwrap();

            let err = st
                .update_message(&other.id, message_id, &Message::user("wrong session"))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("not found"), "{name}: {err}");
            let stored = st.get_session(&owner.id).await.unwrap();
            let msgs = stored.get_all_messages();
            assert_eq!(msgs.len(), 1, "{name}");
            assert_eq!(msgs[0].message.content, "original", "{name}");

            st.update_message(&owner.id, message_id, &Message::user("updated"))
                .await
                .unwrap();
            let stored = st.get_session(&owner.id).await.unwrap();
            let msgs = stored.get_all_messages();
            assert_eq!(msgs.len(), 1, "{name}");
            assert_eq!(msgs[0].message.content, "updated", "{name}");
        }
    }

    // Go TestNewSQLiteSessionStoreFromDB_RunsMigrations
    // (store_memory_test.go), adapted: rusqlite has no injectable *sql.DB, so
    // from_connection on a fresh connection exercises the same
    // migrate-then-use path.
    #[tokio::test]
    async fn sqlite_from_connection_runs_migrations() {
        let store =
            SqliteSessionStore::from_connection(Connection::open_in_memory().unwrap()).unwrap();
        let s = Session::new().with_id("from-db-1").with_title("hello");
        store.add_session(&s).await.unwrap();
        let got = store.get_session("from-db-1").await.unwrap();
        assert_eq!(got.title, "hello");
    }

    // Go TestNewSQLiteSessionStoreFromDB_RoundTripWithMessages
    // (store_memory_test.go).
    #[tokio::test]
    async fn sqlite_from_connection_round_trip_with_messages() {
        let store =
            SqliteSessionStore::from_connection(Connection::open_in_memory().unwrap()).unwrap();
        let s = Session::new().with_id("rt-1").with_title("round trip");
        store.add_session(&s).await.unwrap();
        store
            .add_message(&s.id, &Message::user("hello"))
            .await
            .unwrap();
        store
            .add_message(&s.id, &Message::user("world"))
            .await
            .unwrap();
        let got = store.get_session(&s.id).await.unwrap();
        assert_eq!(got.messages.len(), 2);
        assert_eq!(
            got.messages[0].message.as_ref().unwrap().message.content,
            "hello"
        );
        assert_eq!(
            got.messages[1].message.as_ref().unwrap().message.content,
            "world"
        );
    }

    // Go TestPersistCompactionStoresResultingCost
    // (store_compaction_test.go): the canonical cost comes from items, not
    // the stale scalar. Go's TokensAndCost() maps to Rust total_cost().
    #[tokio::test]
    async fn persist_compaction_stores_resulting_cost() {
        for (name, st) in stores() {
            let mut s = Session::new().with_id("cost");
            s.add_message(Message {
                message: agent_chat("prior", 1.25),
                ..Default::default()
            });
            // Deliberately stale legacy scalar: canonical cost comes from items.
            s.input_tokens = 100;
            s.output_tokens = 20;
            s.cost = 99.0;
            st.add_session(&s).await.unwrap();

            let mut summary = Item::summary("summary", 0);
            summary.cost = 0.75;
            st.persist_compaction(&s, 7, 0, &summary).await.unwrap();
            let reloaded = st.get_session(&s.id).await.unwrap();
            assert_eq!(reloaded.input_tokens, 7, "{name}");
            assert_eq!(reloaded.output_tokens, 0, "{name}");
            assert!(
                approx(reloaded.total_cost(), 2.0),
                "{name}: {}",
                reloaded.total_cost()
            );
            assert_eq!(reloaded.messages.len(), 2, "{name}");
            assert!(approx(reloaded.messages[1].cost, 0.75), "{name}");
        }
    }

    // Go TestPersistCompactionMissingRowUpsertsAcrossStores
    // (store_compaction_test.go): compaction persists even when the session
    // row was never added.
    #[tokio::test]
    async fn persist_compaction_missing_row_upserts_across_stores() {
        for (name, st) in stores() {
            let mut s = Session::new().with_id("missing");
            s.input_tokens = 50;
            s.output_tokens = 10;
            s.cost = 0.5;
            let mut summary = Item::summary("summary", 0);
            summary.cost = 0.25;
            st.persist_compaction(&s, 5, 0, &summary).await.unwrap();

            let reloaded = st.get_session(&s.id).await.unwrap();
            assert_eq!(reloaded.input_tokens, 5, "{name}");
            assert_eq!(reloaded.output_tokens, 0, "{name}");
            assert!(
                approx(reloaded.total_cost(), 0.25),
                "{name}: {}",
                reloaded.total_cost()
            );
            assert_eq!(reloaded.messages.len(), 1, "{name}");
            assert_eq!(reloaded.messages[0].summary, "summary", "{name}");
        }
    }

    // Go TestInMemoryAddSessionNormalizesImportedPromptIdentity
    // (store_memory_test.go), adapted: Rust stores take &Session, so the
    // normalized prompt identity is asserted on the stored copy (Go mutates
    // the caller in place).
    #[tokio::test]
    async fn in_memory_add_session_normalizes_imported_prompt_identity() {
        let st = InMemorySessionStore::new();
        let sess = Session {
            messages: vec![Item::message(Message {
                message: ChatMessage::new(MessageRole::User, "hello"),
                ..Default::default()
            })],
            ..Session::new()
        };
        assert!(
            sess.messages[0]
                .message
                .as_ref()
                .unwrap()
                .message
                .message_id
                .is_empty()
        );
        st.add_session(&sess).await.unwrap();
        let got = st.get_session(&sess.id).await.unwrap();
        let message_id = &got.messages[0].message.as_ref().unwrap().message.message_id;
        assert!(!message_id.is_empty());
        assert!(uuid::Uuid::parse_str(message_id).is_ok(), "{message_id}");
    }

    // Go TestSQLitePersistCompactionRollsBackMetadataWhenSummaryInsertFails
    // (store_compaction_test.go): a trigger aborts the summary insert and the
    // token metadata update must roll back with it.
    #[tokio::test]
    async fn sqlite_persist_compaction_rolls_back_metadata_when_summary_insert_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let mut s = Session::new().with_id("rollback");
        s.input_tokens = 100;
        s.output_tokens = 20;
        s.cost = 1.25;
        {
            let st = SqliteSessionStore::open(&path).unwrap();
            st.add_session(&s).await.unwrap();
            st.close().await.unwrap();
        }
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_compaction_summary
                 BEFORE INSERT ON session_items
                 WHEN NEW.item_type = 'summary'
                 BEGIN
                     SELECT RAISE(ABORT, 'injected summary failure');
                 END",
            )
            .unwrap();
        }
        let st = SqliteSessionStore::open(&path).unwrap();
        let mut summary = Item::summary("must roll back", 0);
        summary.cost = 0.75;
        let err = st.persist_compaction(&s, 7, 0, &summary).await.unwrap_err();
        assert!(
            err.to_string().contains("injected summary failure"),
            "{err}"
        );

        let reloaded = st.get_session(&s.id).await.unwrap();
        assert_eq!(reloaded.input_tokens, 100);
        assert_eq!(reloaded.output_tokens, 20);
        assert!(approx(reloaded.cost, 1.25));
        assert!(reloaded.messages.is_empty());
        assert!(
            s.messages.is_empty(),
            "live state must not mutate before commit"
        );
    }

    // Go TestSQLitePersistCompactionSnapshotsConcurrentMetadata
    // (store_compaction_test.go), adapted: Rust stores take &Session, so the
    // metadata churn runs on a clone while the store persists the original —
    // the pinned invariant is that churn cannot break compaction writes.
    #[tokio::test]
    async fn sqlite_persist_compaction_snapshots_concurrent_metadata() {
        let st = SqliteSessionStore::in_memory().unwrap();
        let s = Session::new().with_id("race");
        st.add_session(&s).await.unwrap();

        let mut churning = s.clone();
        let churn = tokio::spawn(async move {
            for i in 0..200 {
                churning.set_title("title");
                churning.tools_approved = i % 2 == 0;
                churning
                    .attributes
                    .insert("iteration".into(), "value".into());
            }
        });
        let summary = Item::summary("summary", 0);
        for _ in 0..50 {
            st.persist_compaction(&s, 7, 0, &summary).await.unwrap();
        }
        churn.await.unwrap();
        let got = st.get_session(&s.id).await.unwrap();
        assert_eq!(got.input_tokens, 7);
        assert_eq!(got.messages.len(), 50);
    }

    // Go TestSQLiteAddSubSessionRollback (store_subsession_test.go): a trigger
    // aborting either the child's item rewrite or the parent's subsession
    // reference must roll the whole completion back.
    #[tokio::test]
    async fn sqlite_add_sub_session_rollback() {
        for stage in ["child items", "parent reference"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("sessions.db");
            let (parent_id, before, before_grandchild) = {
                let st = SqliteSessionStore::open(&path).unwrap();
                let parent = Session::new().with_id("parent").with_user_message("start");
                st.add_session(&parent).await.unwrap();
                let child = Session::new()
                    .with_id("child")
                    .with_parent_id(parent.id.clone())
                    .with_title("original")
                    .with_user_message("task");
                st.add_session(&child).await.unwrap();
                let before = st.get_session("child").await.unwrap();
                let grandchild = Session::new()
                    .with_id("grandchild")
                    .with_parent_id("child")
                    .with_user_message("nested task");
                st.update_session(&grandchild).await.unwrap();
                let before_grandchild = st.get_session("grandchild").await.unwrap();
                st.close().await.unwrap();
                (parent.id, before, before_grandchild)
            };
            {
                let conn = Connection::open(&path).unwrap();
                let condition = if stage == "child items" {
                    "NEW.session_id = 'child' AND NEW.position = 1"
                } else {
                    "NEW.session_id = 'parent' AND NEW.item_type = 'subsession'"
                };
                conn.execute_batch(&format!(
                    "CREATE TRIGGER block_subsession BEFORE INSERT ON session_items
                     WHEN {condition}
                     BEGIN SELECT RAISE(ABORT, 'persist blocked'); END"
                ))
                .unwrap();
            }
            let st = SqliteSessionStore::open(&path).unwrap();

            // Rebuild the in-flight completion snapshot the way the runtime
            // would: child retitled, extra assistant message, nested child.
            let mut child = st.get_session("child").await.unwrap();
            let mut grandchild = st.get_session("grandchild").await.unwrap();
            grandchild.add_message(Message {
                message: agent_chat("nested result", 0.10),
                ..Default::default()
            });
            grandchild.input_tokens = 50;
            grandchild.output_tokens = 10;
            grandchild.cost = 0.10;
            child.set_title("completed");
            child.add_message(Message {
                message: agent_chat("finished", 0.25),
                ..Default::default()
            });
            child.input_tokens = 100;
            child.output_tokens = 20;
            child.cost = 0.25;
            child.add_sub_session(grandchild);

            let err = st.add_sub_session(&parent_id, &child).await.unwrap_err();
            assert!(
                err.to_string().contains("persist blocked"),
                "{stage}: {err}"
            );
            let after = st.get_session("child").await.unwrap();
            assert_eq!(
                after, before,
                "{stage}: metadata and the original transcript must both roll back"
            );
            let after_grandchild = st.get_session("grandchild").await.unwrap();
            assert_eq!(
                after_grandchild, before_grandchild,
                "{stage}: nested updates must roll back too"
            );
            let loaded = st.get_session(&parent_id).await.unwrap();
            assert_eq!(loaded.messages.len(), 1, "{stage}");
            assert_eq!(
                loaded.messages[0].message.as_ref().unwrap().message.content,
                "start",
                "{stage}"
            );
        }
    }

    // Go TestSQLiteAddSubSessionNewRowRollback (store_subsession_test.go):
    // when the subsession link aborts, the freshly inserted child row must
    // roll back and the caller's session must not be mutated.
    #[tokio::test]
    async fn sqlite_add_sub_session_new_row_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let st = SqliteSessionStore::open(&path).unwrap();
            let parent = Session::new().with_id("parent");
            st.add_session(&parent).await.unwrap();
            st.close().await.unwrap();
        }
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER block_link BEFORE INSERT ON session_items
                 WHEN NEW.item_type = 'subsession'
                 BEGIN SELECT RAISE(ABORT, 'link blocked'); END",
            )
            .unwrap();
        }
        let st = SqliteSessionStore::open(&path).unwrap();
        let child = Session::new().with_id("child").with_user_message("task");
        let err = st.add_sub_session("parent", &child).await.unwrap_err();
        assert!(err.to_string().contains("link blocked"), "{err}");
        let err = st.get_session("child").await.unwrap_err();
        assert!(is_not_found(&err), "{err}");
        assert!(
            child.parent_id.is_empty(),
            "a failed transaction must not mutate the caller's session"
        );
    }

    // Go TestSQLiteAddSubSessionAfterCompaction (store_subsession_test.go),
    // adapted: Go's PersistCompaction appends the summary to the live session
    // while the Rust store persists it only, so the summary item is pushed
    // onto the snapshot explicitly before the completion.
    #[tokio::test]
    async fn sqlite_add_sub_session_after_compaction() {
        let st = SqliteSessionStore::in_memory().unwrap();
        let parent = Session::new().with_id("parent");
        st.add_session(&parent).await.unwrap();
        let mut child = Session::new()
            .with_id("child")
            .with_parent_id(parent.id.clone())
            .with_user_message("task");
        child.add_message(Message {
            message: agent_chat("before compaction", 0.25),
            ..Default::default()
        });
        st.add_session(&child).await.unwrap();

        let mut summary = Item::summary("summary", 1);
        summary.cost = 0.05;
        summary.model = "test/model".into();
        summary.usage = Some(Usage {
            input_tokens: 100,
            output_tokens: 20,
            ..Default::default()
        });
        st.persist_compaction(&child, 40, 0, &summary)
            .await
            .unwrap();
        child.messages.push(summary.clone());

        child.add_message(Message {
            message: agent_chat("finished", 0.10),
            ..Default::default()
        });
        child.input_tokens = 70;
        child.output_tokens = 5;
        child.cost = child.total_cost();

        st.add_sub_session(&parent.id, &child).await.unwrap();
        let loaded = st.get_session(&child.id).await.unwrap();
        assert_eq!(loaded.messages.len(), 4);
        assert_eq!(loaded.messages[2], summary);
        assert_eq!(loaded.get_last_assistant_message_content(), "finished");
        assert!(approx(loaded.total_cost(), 0.40), "{}", loaded.total_cost());
        assert!(approx(loaded.cost, 0.40), "{}", loaded.cost);
        assert_eq!(loaded.input_tokens, 70);
        assert_eq!(loaded.output_tokens, 5);

        let summaries = st.get_session_summaries().await.unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, parent.id);
    }

    // Go TestSQLiteAddSubSessionExistingRow (store_subsession_test.go): a
    // completion snapshot upserts metadata over an existing child row and
    // the parent link is deduplicated, so a repeated completion never
    // duplicates items. Covers the "metadata only" and "partial transcript"
    // subtests.
    #[tokio::test]
    async fn sqlite_add_sub_session_existing_row() {
        for with_items in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("sessions.db");
            let parent = Session::new().with_id("parent").with_user_message("start");
            let mut child = Session::new()
                .with_id("child")
                .with_parent_id(parent.id.clone())
                .with_user_message("task");
            {
                let st = SqliteSessionStore::open(&path).unwrap();
                st.add_session(&parent).await.unwrap();
                if with_items {
                    st.add_session(&child).await.unwrap();
                    child.messages[0].message.as_mut().unwrap().id = 123;
                } else {
                    st.update_session(&child).await.unwrap();
                }
                let mut finished = ChatMessage::assistant("finished");
                finished.model = "test/model".into();
                finished.usage = Some(Usage {
                    input_tokens: 100,
                    output_tokens: 20,
                    ..Default::default()
                });
                finished.cost = 0.25;
                child.add_message(Message {
                    agent_name: "worker".into(),
                    message: finished,
                    ..Default::default()
                });
                child.input_tokens = 100;
                child.output_tokens = 20;
                child.cost = 0.25;
                child.attributes.insert("completed".into(), "true".into());
                st.add_sub_session(&parent.id, &child).await.unwrap();
                st.add_message(&parent.id, &Message::user("after completion"))
                    .await
                    .unwrap();
                st.add_sub_session(&parent.id, &child).await.unwrap(); // repeated completion must not duplicate items
                st.close().await.unwrap();
            }

            let st = SqliteSessionStore::open(&path).unwrap();
            let loaded = st.get_session(&parent.id).await.unwrap();
            assert_eq!(loaded.messages.len(), 3);
            {
                let conn = Connection::open(&path).unwrap();
                let count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM session_items WHERE session_id = 'parent'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    count, 3,
                    "repeated completion must not leave orphaned parent references"
                );
            }
            assert_eq!(
                loaded.messages[0].message.as_ref().unwrap().message.content,
                "start"
            );
            assert_eq!(
                loaded.messages[2].message.as_ref().unwrap().message.content,
                "after completion"
            );
            let got = loaded.messages[1].sub_session.as_ref().expect("embedded");
            assert_eq!(got.parent_id, parent.id);
            assert_eq!(got.messages.len(), 2);
            assert_eq!(
                got.messages[0].message.as_ref().unwrap().message.content,
                "task"
            );
            assert_eq!(
                got.messages[1].message.as_ref().unwrap().message,
                child.messages[1].message.as_ref().unwrap().message
            );
            assert_eq!(got.attributes, child.attributes);
            assert_eq!(got.input_tokens, 100);
            assert_eq!(got.output_tokens, 20);
            assert!(approx(got.cost, 0.25), "{}", got.cost);
            assert!(approx(loaded.total_cost(), 0.25), "{}", loaded.total_cost());

            let summaries = st.get_session_summaries().await.unwrap();
            assert_eq!(summaries.len(), 1);
            assert_eq!(summaries[0].id, parent.id);
        }
    }

    // Go TestSQLiteAddSubSessionNestedExistingRows
    // (store_subsession_test.go): repeated completions of a child that
    // embeds a grandchild re-validate and re-save the nested child through
    // the same flow, and the embedded cost rolls up to the parent.
    #[tokio::test]
    async fn sqlite_add_sub_session_nested_existing_rows() {
        let st = SqliteSessionStore::in_memory().unwrap();
        let parent = Session::new().with_id("parent");
        st.add_session(&parent).await.unwrap();
        let mut child = Session::new()
            .with_id("child")
            .with_parent_id(parent.id.clone())
            .with_user_message("child task");
        st.update_session(&child).await.unwrap();
        let mut grandchild = Session::new()
            .with_id("grandchild")
            .with_parent_id(child.id.clone())
            .with_user_message("nested task");
        st.update_session(&grandchild).await.unwrap();
        let mut nested = ChatMessage::assistant("nested result");
        nested.cost = 0.25;
        grandchild.add_message(Message {
            agent_name: "worker".into(),
            message: nested,
            ..Default::default()
        });
        grandchild.input_tokens = 100;
        grandchild.output_tokens = 20;
        grandchild.cost = 0.25;
        child.add_sub_session(grandchild);

        st.add_sub_session(&parent.id, &child).await.unwrap();
        st.add_sub_session(&parent.id, &child).await.unwrap();
        let loaded = st.get_session(&parent.id).await.unwrap();
        assert_eq!(loaded.messages.len(), 1);
        let got_child = loaded.messages[0]
            .sub_session
            .as_ref()
            .expect("embedded child");
        assert_eq!(got_child.messages.len(), 2);
        let got = got_child.messages[1]
            .sub_session
            .as_ref()
            .expect("embedded grandchild");
        assert_eq!(got.parent_id, child.id);
        assert_eq!(got.get_last_assistant_message_content(), "nested result");
        assert!(approx(loaded.total_cost(), 0.25), "{}", loaded.total_cost());
        assert_eq!(got.input_tokens, 100);
        assert_eq!(got.output_tokens, 20);
    }

    // Go TestSQLiteAddSubSessionRejectsConflictingRow
    // (store_subsession_test.go): origin, parent, and root conflicts all
    // reject the completion and leave the stored child and the parent
    // untouched.
    #[tokio::test]
    async fn sqlite_add_sub_session_rejects_conflicting_row() {
        for conflict in ["origin", "parent", "root"] {
            let st = SqliteSessionStore::in_memory().unwrap();
            let parent = Session::new().with_id("parent");
            st.add_session(&parent).await.unwrap();
            let mut stored = Session::new()
                .with_id("child")
                .with_parent_id(parent.id.clone())
                .with_title("original")
                .with_user_message("kept");
            if conflict == "origin" {
                stored.origin = "a2a".into();
            } else if conflict == "parent" {
                st.add_session(&Session::new().with_id("other-parent"))
                    .await
                    .unwrap();
                stored.parent_id = "other-parent".into();
            } else {
                stored.parent_id = String::new();
            }
            st.add_session(&stored).await.unwrap();
            let before = st.get_session(&stored.id).await.unwrap();
            let child = Session::new()
                .with_id(stored.id.clone())
                .with_parent_id(parent.id.clone())
                .with_user_message("replacement");
            let err = st.add_sub_session(&parent.id, &child).await.unwrap_err();
            if conflict == "origin" {
                assert!(is_origin_mismatch(&err), "{conflict}: {err}");
            } else {
                assert!(is_already_exists(&err), "{conflict}: {err}");
            }
            let after = st.get_session(&stored.id).await.unwrap();
            assert_eq!(before, after, "{conflict}");
            let loaded = st.get_session(&parent.id).await.unwrap();
            assert!(loaded.messages.is_empty(), "{conflict}");
        }
    }

    // Go TestSQLiteAddSubSessionConcurrentCompletion
    // (store_subsession_test.go): ten concurrent completions of the same
    // child all succeed and the parent link dedupes to a single reference.
    #[tokio::test]
    async fn sqlite_add_sub_session_concurrent_completion() {
        let st = Arc::new(SqliteSessionStore::in_memory().unwrap());
        let parent = Session::new().with_id("parent");
        st.add_session(&parent).await.unwrap();
        let child = Session::new()
            .with_id("child")
            .with_parent_id(parent.id.clone())
            .with_user_message("task");
        let mut tasks = Vec::new();
        for _ in 0..10 {
            let st = Arc::clone(&st);
            let child = child.clone();
            let pid = parent.id.clone();
            tasks.push(tokio::spawn(async move {
                st.add_sub_session(&pid, &child).await.unwrap();
            }));
        }
        for task in tasks {
            task.await.expect("concurrent completion failed");
        }
        let loaded = st.get_session(&parent.id).await.unwrap();
        assert_eq!(loaded.messages.len(), 1);
        let got = loaded.messages[0].sub_session.as_ref().expect("embedded");
        assert_eq!(got.messages.len(), 1);
    }

    // Go TestSQLiteAddSubSessionRejectsIncompleteSnapshot
    // (store_subsession_test.go): a stale completion snapshot is refused
    // rather than erasing newer stored history. Covers the "message" and
    // "background child" subtests.
    #[tokio::test]
    async fn sqlite_add_sub_session_rejects_incomplete_snapshot() {
        for nested in [false, true] {
            let st = SqliteSessionStore::in_memory().unwrap();
            let parent = Session::new().with_id("parent");
            st.add_session(&parent).await.unwrap();
            let child = Session::new()
                .with_id("child")
                .with_parent_id(parent.id.clone())
                .with_user_message("task");
            st.add_session(&child).await.unwrap();
            let stale = child.clone();
            if nested {
                let grandchild = Session::new()
                    .with_id("grandchild")
                    .with_parent_id(child.id.clone())
                    .with_user_message("nested task");
                st.add_sub_session(&child.id, &grandchild).await.unwrap();
            } else {
                st.add_message(&child.id, &Message::user("newer history"))
                    .await
                    .unwrap();
            }
            let before = st.get_session(&child.id).await.unwrap();
            let err = st.add_sub_session(&parent.id, &stale).await.unwrap_err();
            assert!(
                is_already_exists(&err),
                "an older snapshot must not erase newer stored history: {err}"
            );
            let after = st.get_session(&child.id).await.unwrap();
            assert_eq!(before, after);
        }
    }

    fn raw_persisted_fields(path: &Path, id: &str) -> (String, String, String, Option<String>) {
        let conn = Connection::open(path).unwrap();
        conn.query_row(
            "SELECT attributes, agent_model_overrides, custom_models_used, parent_id
             FROM sessions WHERE id = ?1",
            params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .unwrap()
    }

    // Go TestSessionPersistedFieldsOf_Defaults
    // (store_persisted_fields_test.go), adapted: Rust inlines the field
    // encoding into upsert_meta, so the defaults are pinned through the
    // stored columns. Go's PermissionsJSON has no Rust counterpart (the
    // sessions table carries no permissions column).
    #[tokio::test]
    async fn session_persisted_fields_of_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let st = SqliteSessionStore::open(&path).unwrap();
        let s = Session::new().with_id("x");
        st.add_session(&s).await.unwrap();
        let (attrs, overrides, custom, parent) = raw_persisted_fields(&path, "x");
        assert_eq!(attrs, "{}", "nil attributes should default to {{}}");
        assert_eq!(overrides, "{}", "nil overrides should default to {{}}");
        assert_eq!(custom, "[]", "nil models should default to []");
        assert_eq!(parent, None, "empty parent_id must encode as SQL NULL");
    }

    // Go TestSessionPersistedFieldsOf_PopulatedValues (adapted): the field
    // encoding is inlined into upsert_meta, so it is pinned through the
    // stored columns. Go's PermissionsJSON has no Rust counterpart.
    #[tokio::test]
    async fn session_persisted_fields_of_populated_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let st = SqliteSessionStore::open(&path).unwrap();
        let mut s = Session::new().with_id("x");
        s.parent_id = "parent-1".into();
        s.attributes
            .insert("daw.workspace_path".into(), "/workspace".into());
        s.agent_model_overrides
            .insert("root".into(), "openai/gpt-5".into());
        s.custom_models_used.push("openai/gpt-5".into());
        st.add_session(&s).await.unwrap();
        let (attrs, overrides, custom, parent) = raw_persisted_fields(&path, "x");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&attrs).unwrap(),
            serde_json::json!({"daw.workspace_path": "/workspace"})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&overrides).unwrap(),
            serde_json::json!({"root": "openai/gpt-5"})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&custom).unwrap(),
            serde_json::json!(["openai/gpt-5"])
        );
        assert_eq!(parent.as_deref(), Some("parent-1"));
    }

    // Go TestSessionPersistedFieldsOf_EmptyMapsAndSlicesUseDefaults (adapted):
    // empty non-nil collections must encode as the schema defaults.
    #[tokio::test]
    async fn session_persisted_fields_of_empty_maps_and_slices_use_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let st = SqliteSessionStore::open(&path).unwrap();
        let s = Session {
            attributes: std::collections::BTreeMap::new(),
            agent_model_overrides: std::collections::BTreeMap::new(),
            custom_models_used: Vec::new(),
            ..Session::new().with_id("x")
        };
        st.add_session(&s).await.unwrap();
        let (attrs, overrides, custom, _) = raw_persisted_fields(&path, "x");
        assert_eq!(attrs, "{}");
        assert_eq!(overrides, "{}");
        assert_eq!(custom, "[]");
    }

    // Ports of `pkg/session/store_attributes_test.go` (7 funcs).

    // Go `TestSQLiteSessionAttributesAddRoundTrip`
    // (store_attributes_test.go:10).
    #[tokio::test]
    async fn sqlite_session_attributes_add_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let st = SqliteSessionStore::open(dir.path().join("sessions.db")).unwrap();
        let mut attrs = BTreeMap::new();
        attrs.insert("daw.workspace_path".into(), "/workspace".into());
        attrs.insert("daw.worktree_id".into(), "wt-1".into());
        let sess = Session::new()
            .with_id("attributes-add")
            .with_attributes(attrs);

        st.add_session(&sess).await.unwrap();
        let loaded = st.get_session(&sess.id).await.unwrap();
        assert_eq!(sess.attributes_snapshot(), loaded.attributes_snapshot());
    }

    // Go `TestSQLiteSessionAttributesUpdateRoundTrip`
    // (store_attributes_test.go:27).
    #[tokio::test]
    async fn sqlite_session_attributes_update_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let st = SqliteSessionStore::open(dir.path().join("sessions.db")).unwrap();
        let mut attrs = BTreeMap::new();
        attrs.insert("daw.worktree_id".into(), "wt-1".into());
        let mut sess = Session::new()
            .with_id("attributes-update")
            .with_attributes(attrs);
        st.add_session(&sess).await.unwrap();

        sess.set_attribute("daw.worktree_id", "wt-2");
        sess.set_attribute("daw.worktree_branch", "feature");
        st.update_session(&sess).await.unwrap();

        let loaded = st.get_session(&sess.id).await.unwrap();
        let mut expected = BTreeMap::new();
        expected.insert("daw.worktree_id".into(), "wt-2".into());
        expected.insert("daw.worktree_branch".into(), "feature".into());
        assert_eq!(loaded.attributes_snapshot(), expected);
    }

    // Go `TestSQLiteUnrelatedMetadataUpdatePreservesAttributes`
    // (store_attributes_test.go:45). Adaptation: Go's `SetTitle` has no Rust
    // method (titles flow through the title-state machine); the field
    // assignment plays the same role — the test's point is that unrelated
    // metadata updates do not touch attributes.
    #[tokio::test]
    async fn sqlite_unrelated_metadata_update_preserves_attributes() {
        let dir = tempfile::tempdir().unwrap();
        let st = SqliteSessionStore::open(dir.path().join("sessions.db")).unwrap();
        let mut attrs = BTreeMap::new();
        attrs.insert("daw.execution_type".into(), "worktree".into());
        let sess = Session::new()
            .with_id("attributes-preserved")
            .with_attributes(attrs);
        st.add_session(&sess).await.unwrap();

        let mut loaded = st.get_session(&sess.id).await.unwrap();
        loaded.title = "renamed".into();
        st.update_session(&loaded).await.unwrap();
        st.update_session_title(&sess.id, "renamed again")
            .await
            .unwrap();

        let reloaded = st.get_session(&sess.id).await.unwrap();
        let mut expected = BTreeMap::new();
        expected.insert("daw.execution_type".into(), "worktree".into());
        assert_eq!(reloaded.attributes_snapshot(), expected);
    }

    // Go `TestSQLiteSessionSummariesIncludeAttributesWithoutLoadingMessages`
    // (store_attributes_test.go:62): a full load would fail on this malformed
    // payload; summaries take attributes straight from the sessions row
    // without loading item history (Go's direct-SQL GetSessionSummaries).
    #[tokio::test]
    async fn sqlite_session_summaries_include_attributes_without_loading_messages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let st = SqliteSessionStore::open(&path).unwrap();
        let mut attrs = BTreeMap::new();
        attrs.insert("daw.workspace_path".into(), "/workspace".into());
        let mut sess = Session::new()
            .with_id("attributes-summary")
            .with_attributes(attrs);
        sess.add_message(Message::user("hello"));
        st.add_session(&sess).await.unwrap();

        {
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "UPDATE session_items SET message_json = 'not-json' WHERE session_id = ?1",
                params![sess.id],
            )
            .unwrap();
        }

        let mut summaries = st.get_session_summaries().await.unwrap();
        assert_eq!(summaries.len(), 1);
        let mut expected = BTreeMap::new();
        expected.insert("daw.workspace_path".into(), "/workspace".into());
        assert_eq!(summaries[0].attributes, expected);

        summaries[0]
            .attributes
            .insert("daw.workspace_path".into(), "/mutated".into());
        assert_eq!(
            sess.attributes_snapshot()["daw.workspace_path"],
            "/workspace",
            "summary attributes must be copies, not aliases of the session"
        );
    }

    // Go `TestInMemorySessionSummaryAttributesAreIndependent`
    // (store_attributes_test.go:87).
    #[tokio::test]
    async fn in_memory_session_summary_attributes_are_independent() {
        let st = InMemorySessionStore::new();
        let mut attrs = BTreeMap::new();
        attrs.insert("daw.worktree_id".into(), "wt-1".into());
        let sess = Session::new()
            .with_id("memory-attributes")
            .with_attributes(attrs);
        st.add_session(&sess).await.unwrap();

        let mut summaries = st.get_session_summaries().await.unwrap();
        assert_eq!(summaries.len(), 1);
        summaries[0]
            .attributes
            .insert("daw.worktree_id".into(), "mutated".into());
        summaries[0]
            .attributes
            .insert("daw.worktree_path".into(), "/other".into());

        let mut expected = BTreeMap::new();
        expected.insert("daw.worktree_id".into(), "wt-1".into());
        assert_eq!(sess.attributes_snapshot(), expected);
    }

    // Go `TestInMemorySessionAttributesUpdateRoundTrip`
    // (store_attributes_test.go:102): `UpdateSession` on a missing id
    // upserts (Go stores a snapshot; the Rust None arm inserts a
    // messages-cleared clone). The stored snapshot must not alias the
    // caller's later mutations.
    #[tokio::test]
    async fn in_memory_session_attributes_update_round_trip() {
        let st = InMemorySessionStore::new();
        let mut attrs = BTreeMap::new();
        attrs.insert("daw.worktree_id".into(), "wt-1".into());
        let mut sess = Session::new()
            .with_id("memory-update")
            .with_attributes(attrs);
        st.update_session(&sess).await.unwrap();

        sess.set_attribute("daw.worktree_id", "mutated-after-update");
        let loaded = st.get_session(&sess.id).await.unwrap();
        let mut expected = BTreeMap::new();
        expected.insert("daw.worktree_id".into(), "wt-1".into());
        assert_eq!(loaded.attributes_snapshot(), expected);
    }

    // Go `TestSQLiteSessionAttributesLegacyNullAndEmptyValues`
    // (store_attributes_test.go:114): pre-migration rows carry NULL or '' —
    // both the full load and the summary listing read them as empty, never
    // error. The sessions.attributes column is nullable, matching Go
    // migration 026 (`TEXT DEFAULT '{}'`, store/migrations.go:435).
    #[tokio::test]
    async fn sqlite_session_attributes_legacy_null_and_empty_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let st = SqliteSessionStore::open(&path).unwrap();
        for id in ["attributes-null", "attributes-empty"] {
            st.add_session(&Session::new().with_id(id)).await.unwrap();
        }
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "UPDATE sessions SET attributes = NULL WHERE id = 'attributes-null'",
                params![],
            )
            .unwrap();
            conn.execute(
                "UPDATE sessions SET attributes = '' WHERE id = 'attributes-empty'",
                params![],
            )
            .unwrap();
        }

        for id in ["attributes-null", "attributes-empty"] {
            let loaded = st.get_session(id).await.unwrap();
            assert!(loaded.attributes_snapshot().is_empty(), "{id}");
        }

        let summaries = st.get_session_summaries().await.unwrap();
        assert_eq!(summaries.len(), 2);
        for summary in summaries {
            assert!(summary.attributes.is_empty());
        }
    }
}
