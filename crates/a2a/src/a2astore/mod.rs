//! Port of `pkg/a2a/a2astore`: SQLite-backed implementations of the A2A SDK's
//! `push.ConfigStore` and `taskstore.Store`, so tasks and the webhooks
//! registered for them survive an agent restart (the SDK defaults are
//! in-memory).
//!
//! Push-config authorization (cross-tenant / cross-task isolation) is enforced
//! at the a2asrv handler level via the task store; the push-config store is a
//! plain persistent CRUD store keyed by (taskID, configID).
//!
//! Deviations (docs/port/a2a.md):
//! - rusqlite is synchronous: methods are plain fns (Go methods take a
//!   context for cancellation; rusqlite calls are short and serialised behind
//!   a `Mutex<Connection>`, matching the runtime SQLiteSessionStore pattern).
//! - `Store::new` takes no context for the same reason; the busy timeout is
//!   set by `sqliteutil::open_db`.
//! - Windows lock/private variants are not ported (unix-only workspace).

pub mod lock;
mod private;
pub mod push;
pub mod tasks;

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;

pub use lock::LOCK_FILE;
pub use private::sqlite_files;
pub use push::PushConfigNotFound;
pub use tasks::{TaskAlreadyExists, ConcurrentModification};

/// `dbFile` — the database `New` opens inside its directory.
pub const DB_FILE: &str = "a2a.db";
const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS a2a_push_configs (
	task_id          TEXT NOT NULL,
	config_id        TEXT NOT NULL,
	url              TEXT NOT NULL,
	token            TEXT NOT NULL DEFAULT '',
	tenant           TEXT NOT NULL DEFAULT '',
	auth_scheme      TEXT NOT NULL DEFAULT '',
	auth_credentials TEXT NOT NULL DEFAULT '',
	PRIMARY KEY (task_id, config_id)
);

CREATE TABLE IF NOT EXISTS a2a_tasks (
	task_id    TEXT PRIMARY KEY,
	context_id TEXT NOT NULL,
	owner      TEXT NOT NULL,
	state      TEXT NOT NULL,
	status_ts  INTEGER,
	version    INTEGER NOT NULL,
	updated_at INTEGER NOT NULL,
	data       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS a2a_tasks_owner_updated ON a2a_tasks (owner, updated_at, task_id);"#;

/// Go `a2astore.ErrInUse`: another process holds the store.
#[derive(Debug, thiserror::Error)]
#[error("a2a store is in use by another server: {dir}")]
pub struct InUseError {
    pub dir: String,
}

/// Go `DirFor(sessionDB)`: servers using different session databases in the
/// same directory never share tasks.
pub fn dir_for(session_db: &str) -> String {
    format!("{session_db}-a2a")
}

/// Go `a2astore.Store`: a SQLite-backed `push.ConfigStore` that also owns the
/// database handle shared with the [`tasks::TaskStore`] returned by [`Store::tasks`].
/// The zero value is not usable; construct it with [`Store::new`].
#[derive(Debug)]
pub struct Store {
    db: Arc<Mutex<Connection>>,
    /// Held for the store's lifetime; released when the Store is dropped or
    /// [`Store::close`] runs. Never read: its only job is to keep the flock
    /// (and thus the open-file description) alive.
    #[allow(dead_code)]
    lock: std::fs::File,
}

impl Store {
    /// Go `New(ctx, dir)`: opens (creating if necessary) the store in `dir`
    /// and ensures the push-config and task tables exist. Only one Store may
    /// be open per dir: [`New` fails with [`InUseError`] while another holds
    /// it. The caller owns the returned Store and must call [`Store::close`].
    pub fn new(dir: &Path) -> Result<Self, anyhow::Error> {
        let db_path = dir.join(DB_FILE);
        private::prepare_private(dir, &db_path)
            .map_err(|e| anyhow::anyhow!("failed to secure a2a store directory: {e}"))?;
        let lock = lock::acquire_lock(dir)?;
        let conn = match ruagent_support::sqliteutil::open_db(&db_path) {
            Ok(c) => c,
            Err(e) => {
                drop(lock);
                return Err(anyhow::Error::new(e));
            }
        };
        let db = Arc::new(Mutex::new(conn));
        if let Err(e) = db.lock().expect("a2a store mutex").execute_batch(SCHEMA_SQL) {
            drop(lock);
            return Err(anyhow::anyhow!("failed to create a2a tables: {e}"));
        }
        Ok(Self { db, lock })
    }

    /// Go `Tasks(auth)`: a task store backed by the same database. `auth`
    /// resolves the caller identity recorded as task owner; `None` means a
    /// single anonymous owner.
    pub fn tasks(&self, auth: Option<tasks::Authenticator>) -> tasks::TaskStore {
        tasks::TaskStore::new(Arc::clone(&self.db), auth)
    }

    /// Go `Close`: releases the database handle, then the store lock.
    /// Deviation: when a [`tasks::TaskStore`] still holds the shared handle,
    /// the database is closed by its `Drop` instead (rusqlite's
    /// `sqlite3_close_v2`); the lock is always released here.
    pub fn close(self) -> Result<(), anyhow::Error> {
        if let Ok(m) = Arc::try_unwrap(self.db) {
            let conn = m.into_inner().map_err(|_| anyhow::anyhow!("a2a store mutex poisoned"))?;
            ruagent_support::sqliteutil::close_db(conn)?;
        }
        // self.lock drops here: the flock is released.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn dir_for_appends_suffix() {
        assert_eq!(dir_for("/tmp/sessions.db"), "/tmp/sessions.db-a2a");
        assert_eq!(dir_for("a.db"), "a.db-a2a");
    }

    /// Go `TestNewRejectsStoreInUse` (lock_test.go).
    #[test]
    fn new_rejects_store_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let s1 = Store::new(dir.path()).unwrap();

        let err = Store::new(dir.path()).unwrap_err();
        assert!(err.downcast_ref::<InUseError>().is_some(), "{err:?}");

        s1.close().unwrap();
        let s2 = Store::new(dir.path()).expect("the lock must be released on Close");
        s2.close().unwrap();
    }

    /// Go `TestStoreFilesAreOwnerOnly` (private_unix_test.go): a pre-existing
    /// permissive directory and database are tightened, and sidecars are
    /// private while SQLite is open.
    #[test]
    fn store_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("a2a");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let db = dir.join(DB_FILE);
        std::fs::write(&db, []).unwrap();
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644)).unwrap();

        let s = Store::new(&dir).unwrap();
        s.save(
            "task-1",
            Some(&crate::types::PushConfig {
                url: "https://hook.example/cb".into(),
                token: "sekret".into(),
                ..Default::default()
            }),
        )
        .unwrap();

        let info = std::fs::symlink_metadata(&dir).unwrap();
        assert_eq!(info.permissions().mode() & 0o777, 0o700);

        let mut seen = 0;
        for p in sqlite_files(&db) {
            let info = match std::fs::symlink_metadata(&p) {
                Ok(i) => i,
                Err(_) => continue,
            };
            seen += 1;
            assert_eq!(
                info.permissions().mode() & 0o777,
                0o600,
                "{} must be owner-only",
                p.display()
            );
        }
        // WAL journaling keeps db, -wal and -shm alive while the store is
        // open (Go guards this on the sandbox VM check; tests run outside it).
        if ruagent_support::sqliteutil::journal_mode() == "WAL" {
            assert_eq!(seen, 3, "db, -wal and -shm must exist while the store is open");
        }
        s.close().unwrap();
    }

    /// Go `TestNewRejectsSymlinkedDir` (private_unix_test.go).
    #[test]
    fn new_rejects_symlinked_dir() {
        let base = tempfile::tempdir().unwrap();
        let target = base.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(Store::new(&link).is_err());
    }
}
