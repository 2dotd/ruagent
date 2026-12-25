//! Port of docker-agent `pkg/session/store.go` (Store, InMemorySessionStore,
//! SQLiteSessionStore) and `pkg/session/sqlitestore`.
//!
//! Deviations:
//! - The SQLite store creates the *current* Go schema (`sessions`,
//!   `session_items`, `migrations`) directly instead of replaying the 30+
//!   historical Go migrations; importing pre-existing Go databases is deferred.
//! - rusqlite is synchronous: calls run under a `Mutex<Connection>` and are
//!   short, so they are not moved to `spawn_blocking`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_core::{Error as CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension};

use super::title::{merge_title_state, normalize_title_source, TitleChange, TitleSource, TitleState};
use super::{Error as SessionError, Item, Message, Session, Termination};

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
}

pub fn err_not_found(id: &str) -> CoreError {
    CoreError::Other(anyhow::anyhow!("session not found: {id}"))
}

/// Go `session.ErrEmptyID`.
pub fn err_empty_id() -> CoreError {
    CoreError::Other(anyhow::anyhow!("session ID cannot be empty"))
}

/// Go `session.ErrOriginMismatch`.
pub fn err_origin_mismatch() -> CoreError {
    CoreError::Other(anyhow::anyhow!("session origin cannot be changed"))
}

/// Whether a store error is Go's `ErrNotFound` (the Rust store reports it as
/// a message-carrying `CoreError::Other`).
pub fn is_not_found(e: &CoreError) -> bool {
    e.to_string().contains("session not found")
}

/// Go `session.Store`.
#[async_trait]
pub trait Store: Send + Sync {
    async fn add_session(&self, s: &Session) -> Result<()>;
    async fn get_session(&self, id: &str) -> Result<Session>;
    async fn get_sessions(&self) -> Result<Vec<Session>>;
    async fn get_session_summaries(&self) -> Result<Vec<Summary>>;
    async fn delete_session(&self, id: &str) -> Result<()>;
    /// Metadata only; creates the session lazily if missing.
    async fn update_session(&self, s: &Session) -> Result<()>;
    async fn set_session_starred(&self, id: &str, starred: bool) -> Result<()>;
    /// Returns the message row id.
    async fn add_message(&self, session_id: &str, msg: &Message) -> Result<i64>;
    async fn update_message(&self, session_id: &str, message_id: i64, msg: &Message) -> Result<()>;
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
    }
}

/// Go `InMemorySessionStore`. Sub-sessions are embedded in the parent only.
#[derive(Default)]
pub struct InMemorySessionStore {
    sessions: Mutex<HashMap<String, Session>>,
    next_msg_id: Mutex<i64>,
}

impl InMemorySessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn with<T>(&self, id: &str, f: impl FnOnce(&mut Session) -> T) -> Result<T> {
        let mut g = self.sessions.lock().unwrap();
        let s = g.get_mut(id).ok_or_else(|| err_not_found(id))?;
        Ok(f(s))
    }
}

#[async_trait]
impl Store for InMemorySessionStore {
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
        g.insert(s.id.clone(), s.clone());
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
        let mut v: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.created_at));
        Ok(v)
    }
    async fn get_session_summaries(&self) -> Result<Vec<Summary>> {
        Ok(self.get_sessions().await?.iter().map(summarize).collect())
    }
    async fn delete_session(&self, id: &str) -> Result<()> {
        self.sessions
            .lock()
            .unwrap()
            .remove(id)
            .map(|_| ())
            .ok_or_else(|| err_not_found(id))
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
        self.with(parent_id, |s| {
            s.messages.push(Item::sub_session(sub.clone()))
        })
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
        self.with(&sess.id, |s| {
            s.messages.push(item.clone());
            s.input_tokens = input;
            s.output_tokens = output;
        })
    }
    async fn add_error(&self, session_id: &str, e: &SessionError) -> Result<()> {
        self.with(session_id, |s| s.add_error(e.clone()))
    }
    async fn add_termination(&self, session_id: &str, t: &Termination) -> Result<()> {
        self.with(session_id, |s| s.add_termination(t.clone()))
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
    attributes TEXT NOT NULL DEFAULT '{}'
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
"#;

/// Go `SQLiteSessionStore`.
pub struct SqliteSessionStore {
    conn: Mutex<Option<Connection>>,
}

fn sql_err(e: rusqlite::Error) -> CoreError {
    CoreError::Other(anyhow::Error::new(e))
}

impl SqliteSessionStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_connection(Connection::open(path).map_err(sql_err)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory().map_err(sql_err)?)
    }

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

    fn run<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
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
        let mut stmt = conn.prepare("PRAGMA table_info(sessions)").map_err(sql_err)?;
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
        conn.execute("UPDATE sessions SET title_source = 'manual' WHERE TRIM(title) != ''", [])
            .map_err(sql_err)?;
        conn.execute(
            "INSERT OR IGNORE INTO migrations (id, name, description, applied_at) VALUES (2, 'title_state_and_model_state', 'title provenance + per-agent model state', ?1)",
            params![Utc::now().to_rfc3339()],
        )
        .map_err(sql_err)?;
    }
    Ok(())
}

fn upsert_meta(conn: &Connection, s: &Session, parent: Option<&str>) -> Result<()> {
    let attrs = serde_json::to_string(&s.attributes)?;
    let overrides = serde_json::to_string(&s.agent_model_overrides)?;
    let custom = serde_json::to_string(&s.custom_models_used)?;
    // Go updateSessionTx: a concurrent or stale writer can never revert a
    // manual title or a newer version; ownership and counters are monotonic.
    conn.execute(
        "INSERT INTO sessions (id, origin, title, title_source, title_version, title_auto_attempts, title_refined,
                               created_at, tools_approved, hide_tool_results, working_dir,
                               max_iterations, starred, input_tokens, output_tokens, cost, parent_id,
                               agent_model_overrides, custom_models_used, attributes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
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
           attributes=excluded.attributes",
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
            parent,
            overrides,
            custom,
            attrs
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

fn insert_item(conn: &Connection, session_id: &str, item: &Item) -> Result<i64> {
    let pos = next_position(conn, session_id)?;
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
        params![session_id, pos, kind, agent, json, implicit, sub, summary],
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

fn load_session(conn: &Connection, id: &str) -> Result<Session> {
    let row = conn
        .query_row(
            "SELECT origin, title, created_at, tools_approved, hide_tool_results, working_dir, max_iterations,
                    starred, input_tokens, output_tokens, cost, COALESCE(parent_id, ''), attributes,
                    title_source, title_version, title_auto_attempts, title_refined,
                    agent_model_overrides, custom_models_used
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
                    r.get::<_, String>(12)?,
                    r.get::<_, String>(13)?,
                    r.get::<_, i64>(14)?,
                    r.get::<_, i32>(15)?,
                    r.get::<_, bool>(16)?,
                    r.get::<_, String>(17)?,
                    r.get::<_, String>(18)?,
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
    s.attributes = serde_json::from_str(&row.12).unwrap_or_default();
    s.title_source = TitleSource::parse(&row.13);
    s.title_version = row.14;
    s.title_auto_attempts = row.15;
    s.title_refined = row.16;
    s.agent_model_overrides = serde_json::from_str(&row.17).unwrap_or_default();
    s.custom_models_used = serde_json::from_str(&row.18).unwrap_or_default();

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
            _ => serde_json::from_str(&json)?,
        };
        s.messages.push(item);
    }
    Ok(s)
}

#[async_trait]
impl Store for SqliteSessionStore {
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
        Ok(self.get_sessions().await?.iter().map(summarize).collect())
    }
    async fn delete_session(&self, id: &str) -> Result<()> {
        self.run(|c| {
            let n = c
                .execute("DELETE FROM sessions WHERE id = ?1", params![id])
                .map_err(sql_err)?;
            if n == 0 {
                return Err(err_not_found(id));
            }
            c.execute("DELETE FROM sessions WHERE parent_id = ?1", params![id])
                .map_err(sql_err)?;
            Ok(())
        })
    }
    async fn update_session(&self, s: &Session) -> Result<()> {
        self.run(|c| upsert_meta(c, s, None))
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
        self.run(|c| {
            if !exists(c, parent_id)? {
                return Err(err_not_found(parent_id));
            }
            let tx = c.transaction().map_err(sql_err)?;
            insert_item(&tx, parent_id, &Item::sub_session(sub.clone()))?;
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
        self.run(|c| {
            let tx = c.transaction().map_err(sql_err)?;
            insert_item(&tx, &s.id, item)?;
            tx.execute(
                "UPDATE sessions SET input_tokens = ?2, output_tokens = ?3 WHERE id = ?1",
                params![s.id, input, output],
            )
            .map_err(sql_err)?;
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
    use super::*;
    use crate::session::MAX_AUTO_TITLE_ATTEMPTS;
    use ruagent_core::chat::{Message as ChatMessage, MessageRole};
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
            let (current, ok) = sibling.save_auto_title(Some(st), late, "Too late").await.unwrap();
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
        let (rej, applied) = sess.save_manual_title(Some(st), "Regenerated", 1).await.unwrap();
        assert!(!applied);
        assert_eq!(rej.title, "Manual Title");

        let (ren, applied) = sess.save_manual_title(Some(st), "Regenerated", 2).await.unwrap();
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
        for (id, title) in [("legacy-named", "Existing Legacy Title"), ("legacy-empty", "   ")] {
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
            conn.execute("UPDATE sessions SET title_source = '' WHERE id = 'legacy-named'", [])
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

            let got = st.get_session_by_origin(&a2a_session.id, "a2a").await.unwrap();
            assert_eq!(got.origin, "a2a", "{name}");
            // Go compares chat.Message values; the wrapper row id differs by
            // design after a SQLite roundtrip.
            let inner = |s: &Session| s.get_all_messages().into_iter().map(|m| m.message).collect::<Vec<_>>();
            assert_eq!(inner(&got), inner(&a2a_session), "{name}");

            // Known id, wrong origin: not found (Go collapses both cases).
            assert!(st
                .get_session_by_origin(&run_session.id, "a2a")
                .await
                .is_err());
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
            assert_eq!(retrieved.agent_model_overrides["root"], "openai/gpt-4o", "{name}");
            assert_eq!(
                retrieved.agent_model_overrides["researcher"],
                "anthropic/claude-sonnet-4-0",
                "{name}"
            );
            // Custom-model history persists alongside the overrides.
            assert_eq!(retrieved.custom_models_used, session.custom_models_used, "{name}");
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

            let retrieved = st.get_session("update-model-override-session").await.unwrap();
            assert_eq!(retrieved.agent_model_overrides.len(), 1, "{name}");
            assert_eq!(retrieved.agent_model_overrides["root"], "google/gemini-2.5-flash", "{name}");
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
}
