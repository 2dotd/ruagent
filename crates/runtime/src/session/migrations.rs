//! Port of docker-agent `pkg/session/migrations.go`: the versioned migration
//! manager over the session database's `migrations` table, plus the legacy
//! `messages` JSON column → `session_items` conversion.
//!
//! Deviation: the Rust store creates its current schema directly (see
//! `store::SCHEMA`) instead of replaying Go's 35 SQL migrations, so
//! `getAllMigrations` is not ported; embedders pass their own list to
//! [`MigrationManager::with_migrations`].

use chrono::{DateTime, Utc};
use ruagent_core::{Error as CoreError, Result};
use rusqlite::{Connection, OptionalExtension, params};

use super::Item;
use super::store::sql_err;

/// Go `ErrNewerDatabase`.
pub const ERR_NEWER_DATABASE: &str =
    "session database was created by a newer version of docker-agent";

/// Go `UpFunc`: runs after the SQL half is committed.
pub type UpFunc = fn(&Connection) -> Result<()>;

/// Go `Migration`.
#[derive(Debug, Clone, Default)]
pub struct Migration {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub up_sql: String,
    pub down_sql: String,
    pub applied_at: Option<DateTime<Utc>>,
    pub up_func: Option<UpFunc>,
}

/// Go `MigrationManager`.
pub struct MigrationManager<'a> {
    db: &'a Connection,
    migrations: Vec<Migration>,
}

fn wrap(context: &str, e: impl std::fmt::Display) -> CoreError {
    CoreError::Other(anyhow::anyhow!("{context}: {e}"))
}

impl<'a> MigrationManager<'a> {
    /// Go `NewMigrationManagerWithMigrations`.
    pub fn with_migrations(db: &'a Connection, migrations: Vec<Migration>) -> Self {
        Self { db, migrations }
    }

    /// Go `InitializeMigrations`.
    pub fn initialize_migrations(&self) -> Result<()> {
        self.create_migrations_table()
            .map_err(|e| wrap("failed to create migrations table", e))?;
        self.check_for_unknown_migrations()?;
        self.run_pending_migrations()
            .map_err(|e| wrap("failed to run pending migrations", e))
    }

    /// Go `createMigrationsTable`.
    fn create_migrations_table(&self) -> Result<()> {
        self.db
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS migrations (
                    id INTEGER PRIMARY KEY,
                    name TEXT UNIQUE NOT NULL,
                    description TEXT,
                    applied_at TEXT NOT NULL
                )",
            )
            .map_err(sql_err)
    }

    /// Go `checkForUnknownMigrations`: refuses a database migrated by a
    /// newer build.
    pub fn check_for_unknown_migrations(&self) -> Result<()> {
        let Some(max_known) = self.migrations.last().map(|m| m.id) else {
            return Ok(());
        };
        let max_applied: i64 = self
            .db
            .query_row("SELECT COALESCE(MAX(id), 0) FROM migrations", [], |r| {
                r.get(0)
            })
            .map_err(|e| wrap("failed to check applied migrations", e))?;
        if max_applied > max_known {
            return Err(CoreError::Other(anyhow::anyhow!(
                "{ERR_NEWER_DATABASE}: you are running docker-agent {} which supports migrations up to {max_known}, \
but the session database has migration {max_applied} from a newer version; \
please upgrade docker-agent to the latest version",
                ruagent_support::version::VERSION
            )));
        }
        Ok(())
    }

    /// Go `RunPendingMigrations`.
    pub fn run_pending_migrations(&self) -> Result<()> {
        for m in &self.migrations {
            let applied = self.is_migration_applied(&m.name).map_err(|e| {
                wrap(
                    &format!("failed to check if migration {} is applied", m.name),
                    e,
                )
            })?;
            if !applied {
                self.apply_migration(m)
                    .map_err(|e| wrap(&format!("failed to apply migration {}", m.name), e))?;
            }
        }
        Ok(())
    }

    /// Go `isMigrationApplied`.
    fn is_migration_applied(&self, name: &str) -> Result<bool> {
        let n: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM migrations WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .map_err(sql_err)?;
        Ok(n > 0)
    }

    /// Go `applyMigration`: SQL and the record commit together; the
    /// function half runs afterwards.
    fn apply_migration(&self, m: &Migration) -> Result<()> {
        self.db.execute_batch("BEGIN").map_err(sql_err)?;
        let res = (|| {
            if !m.up_sql.is_empty() {
                self.db
                    .execute_batch(&m.up_sql)
                    .map_err(|e| wrap("failed to execute migration SQL", e))?;
            }
            self.db
                .execute(
                    "INSERT INTO migrations (id, name, description, applied_at) VALUES (?1, ?2, ?3, ?4)",
                    params![m.id, m.name, m.description, Utc::now().to_rfc3339()],
                )
                .map_err(|e| wrap("failed to record migration", e))?;
            Ok(())
        })();
        if let Err(e) = res {
            if let Err(rb) = self.db.execute_batch("ROLLBACK") {
                tracing::error!(error = %rb, "failed to rollback migration transaction");
            }
            return Err(e);
        }
        self.db
            .execute_batch("COMMIT")
            .map_err(|e| wrap("failed to commit migration transaction", e))?;
        if let Some(f) = m.up_func {
            f(self.db).map_err(|e| wrap("failed to execute migration function", e))?;
        }
        Ok(())
    }

    /// Go `GetAppliedMigrations`.
    pub fn get_applied_migrations(&self) -> Result<Vec<Migration>> {
        let mut stmt = self
            .db
            .prepare("SELECT id, name, COALESCE(description, ''), applied_at FROM migrations ORDER BY id")
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, description, applied) = row.map_err(sql_err)?;
            let applied_at = DateTime::parse_from_rfc3339(&applied)
                .map_err(|e| CoreError::Other(anyhow::anyhow!(e)))?
                .with_timezone(&Utc);
            out.push(Migration {
                id,
                name,
                description,
                applied_at: Some(applied_at),
                ..Default::default()
            });
        }
        Ok(out)
    }
}

/// Go `migrateMessagesToSessionItems`: converts sessions that still keep
/// their history in the legacy `messages` JSON column.
pub fn migrate_messages_to_session_items(db: &Connection) -> Result<()> {
    tracing::info!("Starting migration of messages to session_items");
    let sessions: Vec<(String, String)> = {
        let mut stmt = db
            .prepare(
                "SELECT s.id, s.messages FROM sessions s
                 WHERE s.messages IS NOT NULL AND s.messages != '' AND s.messages != '[]'
                   AND NOT EXISTS (SELECT 1 FROM session_items si WHERE si.session_id = s.id)",
            )
            .map_err(|e| wrap("querying sessions", e))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| wrap("querying sessions", e))?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(|e| wrap("scanning session", e))?
    };
    tracing::info!(count = sessions.len(), "Found sessions to migrate");
    for (id, messages) in sessions {
        if let Err(e) = migrate_session_messages(db, &id, &messages, "") {
            tracing::warn!(session_id = %id, error = %e, "Failed to migrate session, skipping");
        }
    }
    tracing::info!("Completed migration of messages to session_items");
    Ok(())
}

/// Go `migrateSessionMessages`.
fn migrate_session_messages(
    db: &Connection,
    session_id: &str,
    messages_json: &str,
    parent_id: &str,
) -> Result<()> {
    let items: Vec<Item> =
        serde_json::from_str(messages_json).map_err(|e| wrap("unmarshaling messages", e))?;
    if !parent_id.is_empty() {
        db.execute(
            "UPDATE sessions SET parent_id = ?1 WHERE id = ?2",
            params![parent_id, session_id],
        )
        .map_err(|e| wrap("updating parent_id", e))?;
    }
    for (position, item) in items.iter().enumerate() {
        migrate_item(db, session_id, position as i64, item)
            .map_err(|e| wrap(&format!("migrating item at position {position}"), e))?;
    }
    Ok(())
}

/// Go `migrateItem`.
fn migrate_item(db: &Connection, session_id: &str, position: i64, item: &Item) -> Result<()> {
    if let Some(m) = &item.message {
        let json = serde_json::to_string(&m.message).map_err(|e| wrap("marshaling message", e))?;
        db.execute(
            "INSERT INTO session_items (session_id, position, item_type, agent_name, message_json, implicit)
             VALUES (?1, ?2, 'message', ?3, ?4, ?5)",
            params![session_id, position, m.agent_name, json, m.implicit],
        )
        .map_err(|e| wrap("inserting message item", e))?;
    } else if let Some(sub) = &item.sub_session {
        let sub_id = if sub.id.is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            sub.id.clone()
        };
        let exists = db
            .query_row(
                "SELECT 1 FROM sessions WHERE id = ?1",
                params![sub_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| wrap("checking sub-session existence", e))?
            .is_some();
        if exists {
            db.execute(
                "UPDATE sessions SET parent_id = ?1 WHERE id = ?2",
                params![session_id, sub_id],
            )
            .map_err(|e| wrap("updating sub-session parent_id", e))?;
        } else {
            let sub_json = serde_json::to_string(&sub.messages)
                .map_err(|e| wrap("marshaling sub-session messages", e))?;
            db.execute(
                "INSERT INTO sessions (id, messages, tools_approved, input_tokens, output_tokens, title, cost,
                 send_user_message, max_iterations, working_dir, created_at, starred, permissions,
                 agent_model_overrides, custom_models_used, parent_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, '', '{}', '[]', ?13)",
                params![
                    sub_id,
                    sub_json,
                    sub.tools_approved,
                    sub.input_tokens,
                    sub.output_tokens,
                    sub.title,
                    sub.cost,
                    sub.send_user_message,
                    sub.max_iterations,
                    sub.working_dir,
                    sub.created_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    sub.starred,
                    session_id
                ],
            )
            .map_err(|e| wrap("inserting sub-session", e))?;
            migrate_session_messages(db, &sub_id, &sub_json, session_id)
                .map_err(|e| wrap("migrating sub-session messages", e))?;
        }
        db.execute(
            "INSERT INTO session_items (session_id, position, item_type, subsession_id)
             VALUES (?1, ?2, 'subsession', ?3)",
            params![session_id, position, sub_id],
        )
        .map_err(|e| wrap("inserting subsession item", e))?;
    } else if !item.summary.is_empty() {
        db.execute(
            "INSERT INTO session_items (session_id, position, item_type, summary_text)
             VALUES (?1, ?2, 'summary', ?3)",
            params![session_id, position, item.summary],
        )
        .map_err(|e| wrap("inserting summary item", e))?;
    }
    Ok(())
}
