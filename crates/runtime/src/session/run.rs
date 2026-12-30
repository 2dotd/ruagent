//! Port of docker-agent `pkg/session/run.go`: durable run records kept beside
//! the transcript, so a crashed or suspended run resumes from its last
//! checkpoint with the transcript cut back to what that checkpoint saw.

use async_trait::async_trait;
use ruagent_core::Result;
use rusqlite::{Connection, OptionalExtension, params};

use super::store::{
    STORED_USER_MESSAGE, SqliteSessionStore, add_item_tx, delete_session_tree_tx, err_empty_id,
    err_not_found, is_not_found, sql_err, upsert_meta, user_message_key,
};
use super::{Item, Message, Session};

/// Go `Run`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Run {
    pub session_id: String,
    pub checkpoint: Vec<u8>,
    pub suspended: bool,
    pub crashes: i64,
}

/// Go `RunStore`.
#[async_trait]
pub trait RunStore: Send + Sync {
    async fn begin_run(
        &self,
        sess: &Session,
        input: Option<&Message>,
        checkpoint: &[u8],
    ) -> Result<()>;
    async fn save_run(&self, session_id: &str, checkpoint: &[u8]) -> Result<()>;
    async fn resume_run(&self, session_id: &str) -> Result<Run>;
    async fn suspend_run(&self, session_id: &str) -> Result<()>;
    async fn end_run(&self, session_id: &str) -> Result<()>;
    async fn list_runs(&self) -> Result<Vec<Run>>;
}

/// Go `transcriptLength`.
const TRANSCRIPT_LENGTH: &str =
    "(SELECT COALESCE(MAX(position), -1) + 1 FROM session_items WHERE session_id = ?1)";

fn wrap(context: &str, e: impl std::fmt::Display) -> ruagent_core::Error {
    ruagent_core::Error::Other(anyhow::anyhow!("{context}: {e}"))
}

/// Go `requireRow`.
fn require_row(affected: usize, session_id: &str) -> Result<()> {
    if affected == 0 {
        return Err(err_not_found(session_id));
    }
    Ok(())
}

/// Go `closeRanks`: renumbers the items from `position` contiguously.
fn close_ranks(conn: &Connection, session_id: &str, position: i64) -> Result<()> {
    let ids: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT id FROM session_items WHERE session_id = ?1 AND position >= ?2 ORDER BY position, id")
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![session_id, position], |r| r.get(0))
            .map_err(sql_err)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(sql_err)?
    };
    for (i, id) in ids.into_iter().enumerate() {
        conn.execute(
            "UPDATE session_items SET position = ?1 WHERE id = ?2",
            params![position + i as i64, id],
        )
        .map_err(sql_err)?;
    }
    Ok(())
}

/// Go `subSessionsFrom`: sub-sessions referenced at or after `position`.
fn sub_sessions_from(conn: &Connection, session_id: &str, position: i64) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare(
            "SELECT subsession_id FROM session_items
             WHERE session_id = ?1 AND position >= ?2 AND item_type = 'subsession' AND subsession_id IS NOT NULL",
        )
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![session_id, position], |r| r.get(0))
        .map_err(sql_err)?;
    rows.collect::<std::result::Result<_, _>>().map_err(sql_err)
}

#[async_trait]
impl RunStore for SqliteSessionStore {
    /// Go `BeginRun`: stores the session and what the run starts from (the
    /// whole snapshot for an empty transcript, else the prompt once), then
    /// records the run at the transcript's length.
    async fn begin_run(
        &self,
        sess: &Session,
        input: Option<&Message>,
        checkpoint: &[u8],
    ) -> Result<()> {
        if sess.id.is_empty() {
            return Err(err_empty_id());
        }
        let checkpoint = String::from_utf8_lossy(checkpoint).into_owned();
        self.run(|c| {
            let tx = c.transaction().map_err(|e| wrap("begin run", e))?;
            let parent = (!sess.parent_id.is_empty()).then_some(sess.parent_id.as_str());
            upsert_meta(&tx, sess, parent).map_err(|e| wrap("storing session", e))?;
            let (mut stored, conversation): (i64, i64) = tx
                .query_row(
                    &format!(
                        "SELECT {TRANSCRIPT_LENGTH}, (SELECT COUNT(*) FROM session_items WHERE session_id = ?1 AND item_type != 'auxiliary_usage')"
                    ),
                    params![sess.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| wrap("begin run", e))?;
            let mut items: Vec<Item> = Vec::new();
            if conversation == 0 {
                tx.execute("DELETE FROM session_items WHERE session_id = ?1", params![sess.id])
                    .map_err(|e| wrap("begin run", e))?;
                items = sess.messages_snapshot();
                stored = 0;
            } else if let Some(input) = input {
                let (prompt_id, row_id) = user_message_key(input);
                let mut existing = None;
                if !prompt_id.is_empty() || row_id != 0 {
                    existing = tx
                        .query_row(STORED_USER_MESSAGE, params![sess.id, row_id, prompt_id], |r| {
                            r.get::<_, i64>(0)
                        })
                        .optional()
                        .map_err(|e| wrap("finding the run's prompt", e))?;
                }
                if existing.is_none() {
                    items = vec![Item::message(input.clone())];
                }
            }
            for (i, item) in items.iter().enumerate() {
                add_item_tx(&tx, &sess.id, stored + i as i64, item)
                    .map_err(|e| wrap("storing what the run starts from", e))?;
            }
            tx.execute(
                &format!(
                    "INSERT INTO session_runs (session_id, checkpoint, items) VALUES (?1, ?2, {TRANSCRIPT_LENGTH})
                     ON CONFLICT(session_id) DO UPDATE SET
                        checkpoint = excluded.checkpoint, items = excluded.items, suspended = 0, crashes = 0"
                ),
                params![sess.id, checkpoint],
            )
            .map_err(|e| wrap("recording run", e))?;
            tx.commit().map_err(sql_err)
        })
    }

    /// Go `SaveRun`: a new checkpoint at the current transcript length.
    async fn save_run(&self, session_id: &str, checkpoint: &[u8]) -> Result<()> {
        let checkpoint = String::from_utf8_lossy(checkpoint).into_owned();
        self.run(|c| {
            let n = c
                .execute(
                    &format!(
                        "UPDATE session_runs SET checkpoint = ?2, items = {TRANSCRIPT_LENGTH}, crashes = 0 WHERE session_id = ?1"
                    ),
                    params![session_id, checkpoint],
                )
                .map_err(|e| wrap("saving run", e))?;
            require_row(n, session_id)
        })
    }

    /// Go `ResumeRun`: counts a crash unless the run was suspended, then
    /// cuts the transcript (and the sub-sessions it referenced) back to the
    /// checkpoint.
    async fn resume_run(&self, session_id: &str) -> Result<Run> {
        self.run(|c| {
            let tx = c.transaction().map_err(|e| wrap("resume run", e))?;
            let row: Option<(String, i64, i64)> = tx
                .query_row(
                    "UPDATE session_runs SET crashes = crashes + (suspended = 0), suspended = 0 WHERE session_id = ?1
                     RETURNING checkpoint, items, crashes",
                    params![session_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| wrap("resuming run", e))?;
            let Some((checkpoint, items, crashes)) = row else {
                return Err(err_not_found(session_id));
            };
            for sub in sub_sessions_from(&tx, session_id, items).map_err(|e| wrap("resuming run", e))? {
                if let Err(e) = delete_session_tree_tx(&tx, &sub) {
                    if !is_not_found(&e) {
                        return Err(wrap("resuming run", e));
                    }
                }
            }
            tx.execute(
                "DELETE FROM session_items WHERE session_id = ?1 AND position >= ?2 AND item_type != 'auxiliary_usage'",
                params![session_id, items],
            )
            .map_err(|e| wrap("resuming run", e))?;
            close_ranks(&tx, session_id, items).map_err(|e| wrap("resuming run", e))?;
            tx.commit().map_err(sql_err)?;
            Ok(Run {
                session_id: session_id.into(),
                checkpoint: checkpoint.into_bytes(),
                suspended: false,
                crashes,
            })
        })
    }

    /// Go `SuspendRun`: the next resume is not counted as a crash.
    async fn suspend_run(&self, session_id: &str) -> Result<()> {
        self.run(|c| {
            c.execute(
                "UPDATE session_runs SET suspended = 1 WHERE session_id = ?1",
                params![session_id],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }

    /// Go `EndRun`.
    async fn end_run(&self, session_id: &str) -> Result<()> {
        self.run(|c| {
            c.execute(
                "DELETE FROM session_runs WHERE session_id = ?1",
                params![session_id],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }

    /// Go `ListRuns`.
    async fn list_runs(&self) -> Result<Vec<Run>> {
        self.run(|c| {
            let mut stmt = c
                .prepare("SELECT session_id, checkpoint, suspended, crashes FROM session_runs ORDER BY session_id")
                .map_err(sql_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(Run {
                        session_id: r.get(0)?,
                        checkpoint: r.get::<_, String>(1)?.into_bytes(),
                        suspended: r.get(2)?,
                        crashes: r.get(3)?,
                    })
                })
                .map_err(sql_err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql_err)
        })
    }
}
