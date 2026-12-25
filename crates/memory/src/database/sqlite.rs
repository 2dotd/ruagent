//! Port of `pkg/memory/database/sqlite`: the on-disk [`Database`].
//!
//! The schema and SQL are byte-identical to Go so existing `memory.db` files
//! open unchanged. The database is opened lazily on first use, and writes take
//! the companion [`FileLock`] so several docker-agent processes can share one
//! file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_support::sqliteutil::{self, rusqlite};
use rusqlite::Connection;
use tracing::Instrument;

use super::{check_ctx, lock_path_for_database, Error, FileLock, Result, UserMemory};

/// Go `memoryDataSourceID`: `gen_ai.data_source.id` on retrieval spans.
const MEMORY_DATA_SOURCE_ID: &str = "memory";

const SELECT_MEMORIES: &str =
    "SELECT id, created_at, memory, COALESCE(category, '') FROM memories";

type Conn = Arc<Mutex<Connection>>;

/// Go `startMemorySpan`. Conversation-id baggage is not attached yet (the
/// genai telemetry helpers are not ported).
fn memory_span(op: &'static str) -> tracing::Span {
    tracing::debug_span!("memory", otel.name = %format!("memory.{op}"), cagent.memory.op = op)
}

pub struct MemoryDatabase {
    path: PathBuf,
    lock_path: PathBuf,
    db: tokio::sync::Mutex<Option<Conn>>,
}

impl MemoryDatabase {
    /// Go `NewMemoryDatabase`: never touches the filesystem.
    pub fn new(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        Self {
            lock_path: lock_path_for_database(&path),
            path,
            db: tokio::sync::Mutex::new(None),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    async fn ensure_db(&self, ctx: &Context) -> Result<Conn> {
        let mut slot = self.db.lock().await;
        if let Some(db) = slot.as_ref() {
            return Ok(db.clone());
        }

        // Open under the file lock: the first open of a fresh database
        // converts it to WAL, which needs an exclusive lock and fails with
        // SQLITE_BUSY (not covered by busy_timeout) if opens race.
        let lock = FileLock::new(&self.lock_path);
        lock.lock(ctx).await?;
        let path = self.path.clone();
        let opened = blocking(move || open_and_migrate(&path)).await;
        lock.unlock().await?;

        let db = Arc::new(Mutex::new(opened?));
        *slot = Some(db.clone());
        Ok(db)
    }

    /// Go `Close`: checkpoints the WAL and closes. Safe to call twice.
    pub async fn close(&self) -> Result<()> {
        let Some(db) = self.db.lock().await.take() else {
            return Ok(());
        };
        blocking(move || match Arc::try_unwrap(db) {
            Ok(m) => {
                let conn = m.into_inner().unwrap_or_else(|e| e.into_inner());
                sqliteutil::checkpoint_and_close(conn).map_err(Error::from)
            }
            // An in-flight call still holds the connection; it closes when
            // that call finishes.
            Err(shared) => {
                let conn = lock_conn(&shared);
                if let Err(err) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                {
                    tracing::warn!(error = %err, "Failed to checkpoint WAL before close");
                }
                Ok(())
            }
        })
        .await
    }

    async fn with_write_lock<T, F>(&self, ctx: &Context, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let db = self.ensure_db(ctx).await?;
        let lock = FileLock::new(&self.lock_path);
        lock.lock(ctx).await?;
        let res = run(ctx, db, f).await;
        lock.unlock().await?;
        res
    }

    async fn query(&self, ctx: &Context, stmt: String, args: Vec<String>) -> Result<Vec<UserMemory>> {
        let db = self.ensure_db(ctx).await?;
        run(ctx, db, move |conn| {
            let mut st = conn.prepare(&stmt)?;
            let rows = st.query_map(rusqlite::params_from_iter(args.iter()), |r| {
                Ok(UserMemory {
                    id: r.get(0)?,
                    created_at: r.get(1)?,
                    memory: r.get(2)?,
                    category: r.get(3)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }
}

fn open_and_migrate(path: &Path) -> Result<Connection> {
    let conn = sqliteutil::open_db(path)?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS memories (id TEXT PRIMARY KEY, created_at TEXT, memory TEXT)",
        [],
    )?;
    // Transparent migration; sqlite reports an existing column only as text.
    if let Err(err) = conn.execute("ALTER TABLE memories ADD COLUMN category TEXT DEFAULT ''", []) {
        if !err.to_string().contains("duplicate column name") {
            return Err(Error::Migration(err));
        }
    }
    Ok(conn)
}

fn lock_conn(db: &Mutex<Connection>) -> std::sync::MutexGuard<'_, Connection> {
    db.lock().unwrap_or_else(|e| e.into_inner())
}

async fn blocking<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Task(e.to_string()))?
}

/// Runs `f` on the blocking pool. Cancelling `ctx` interrupts the running
/// statement, the analogue of Go's `ExecContext`/`QueryContext`.
async fn run<T, F>(ctx: &Context, db: Conn, f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Connection) -> Result<T> + Send + 'static,
{
    check_ctx(ctx)?;
    let interrupt = lock_conn(&db).get_interrupt_handle();
    let mut task = tokio::task::spawn_blocking(move || f(&lock_conn(&db)));
    tokio::select! {
        biased;
        res = &mut task => res.map_err(|e| Error::Task(e.to_string()))?,
        _ = ctx.cancelled() => {
            interrupt.interrupt();
            let _ = task.await;
            Err(Error::Cancelled)
        }
    }
}

/// Go escapes `\`, `%` and `_` so query words match literally under
/// `LIKE … ESCAPE '\'`.
fn like_pattern(word: &str) -> String {
    let escaped = word
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn search_statement(query: &str, category: &str) -> (String, Vec<String>) {
    let mut conditions = Vec::new();
    let mut args = Vec::new();
    for word in query.split_whitespace() {
        conditions.push("LOWER(memory) LIKE LOWER(?) ESCAPE '\\'");
        args.push(like_pattern(word));
    }
    if !category.is_empty() {
        conditions.push("LOWER(category) = LOWER(?)");
        args.push(category.to_owned());
    }
    let mut stmt = SELECT_MEMORIES.to_owned();
    if !conditions.is_empty() {
        stmt.push_str(" WHERE ");
        stmt.push_str(&conditions.join(" AND "));
    }
    (stmt, args)
}

fn record_err<T>(span: &tracing::Span, res: &Result<T>) {
    if let Err(err) = res {
        span.in_scope(|| tracing::debug!(error = %err, "memory operation failed"));
    }
}

#[async_trait]
impl super::Database for MemoryDatabase {
    async fn add_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()> {
        let span = memory_span("add");
        if memory.id.is_empty() {
            return Err(Error::EmptyId);
        }
        let res = self
            .with_write_lock(ctx, move |db| {
                db.execute(
                    "INSERT INTO memories (id, created_at, memory, category) VALUES (?, ?, ?, ?)",
                    (&memory.id, &memory.created_at, &memory.memory, &memory.category),
                )?;
                Ok(())
            })
            .instrument(span.clone())
            .await;
        record_err(&span, &res);
        res
    }

    async fn get_memories(&self, ctx: &Context) -> Result<Vec<UserMemory>> {
        let span = memory_span("list");
        self.query(ctx, SELECT_MEMORIES.to_owned(), Vec::new())
            .instrument(span)
            .await
    }

    async fn delete_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()> {
        let span = memory_span("delete");
        let res = self
            .with_write_lock(ctx, move |db| {
                db.execute("DELETE FROM memories WHERE id = ?", [&memory.id])?;
                Ok(())
            })
            .instrument(span.clone())
            .await;
        record_err(&span, &res);
        res
    }

    async fn search_memories(
        &self,
        ctx: &Context,
        query: &str,
        category: &str,
    ) -> Result<Vec<UserMemory>> {
        // Retrieval-shaped span (OTel GenAI `retrieval {data_source.id}`), so
        // it groups with RAG retrievals.
        let span = tracing::debug_span!(
            "retrieval",
            otel.name = %format!("retrieval {MEMORY_DATA_SOURCE_ID}"),
            gen_ai.data_source.id = MEMORY_DATA_SOURCE_ID,
            gen_ai.provider.name = "sqlite",
            cagent.memory.category = tracing::field::Empty,
            gen_ai.retrieval.result_count = tracing::field::Empty,
        );
        if !category.is_empty() {
            span.record("cagent.memory.category", category);
        }
        let (stmt, args) = search_statement(query, category);
        let res = self.query(ctx, stmt, args).instrument(span.clone()).await;
        record_err(&span, &res);
        span.record(
            "gen_ai.retrieval.result_count",
            res.as_ref().map_or(0, Vec::len),
        );
        res
    }

    async fn update_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()> {
        let span = memory_span("update");
        if memory.id.is_empty() {
            return Err(Error::EmptyId);
        }
        self.with_write_lock(ctx, move |db| {
            let n = db.execute(
                "UPDATE memories SET memory = ?, category = ? WHERE id = ?",
                (&memory.memory, &memory.category, &memory.id),
            )?;
            if n == 0 {
                return Err(Error::MemoryNotFound(memory.id));
            }
            Ok(())
        })
        .instrument(span)
        .await
    }
}

#[cfg(test)]
mod tests;
