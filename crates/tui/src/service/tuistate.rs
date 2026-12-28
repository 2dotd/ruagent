//! Port of `docker-agent/pkg/tui/service/tuistate/store.go`:
//! persistent SQLite TUI state storage (tabs, recent/favorite directories).

use std::path::Path;
use std::sync::Mutex;

use ruagent_support::paths::get_data_dir;
use ruagent_support::sqliteutil::open_db;
use ruagent_support::sqliteutil::rusqlite::{params, Connection, OptionalExtension};

/// A persisted tab entry (`tuistate.TabEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TabEntry {
    pub session_id: String,
    pub working_dir: String,
    pub sidebar_collapsed: bool,
}

/// Manages persistent TUI state in a SQLite database (`tuistate.Store`).
pub struct Store {
    db: Mutex<Connection>,
}

impl Store {
    /// Opens (and migrates) `tui_state.db` in `paths::get_data_dir()`.
    pub fn new() -> Result<Self, String> {
        let db_path = get_data_dir().join("tui_state.db");
        Self::open_at(&db_path)
    }

    /// Opens (and migrates) a store at `db_path`.
    pub fn open_at(db_path: &Path) -> Result<Self, String> {
        let conn = open_db(db_path).map_err(|e| format!("opening TUI state store: {e}"))?;
        let store = Self {
            db: Mutex::new(conn),
        };
        store
            .migrate()
            .map_err(|e| format!("migrating TUI state store: {e}"))?;
        Ok(store)
    }

    fn migrate(&self) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS tabs (
                session_id TEXT PRIMARY KEY,
                working_dir TEXT NOT NULL,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                last_active_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );

            CREATE TABLE IF NOT EXISTS active_tab (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                session_id TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS recent_dirs (
                path TEXT PRIMARY KEY,
                used_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );

            CREATE TABLE IF NOT EXISTS favorite_dirs (
                path TEXT PRIMARY KEY,
                added_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            "#,
        )
        .map_err(|e| e.to_string())?;

        let _ = db.execute(
            "ALTER TABLE tabs ADD COLUMN sidebar_collapsed BOOLEAN NOT NULL DEFAULT 0",
            [],
        );
        let _ = db.execute(
            "ALTER TABLE tabs ADD COLUMN position INTEGER NOT NULL DEFAULT 0",
            [],
        );

        let max_pos: i64 = db
            .query_row("SELECT COALESCE(MAX(position), 0) FROM tabs", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);
        if max_pos == 0 {
            let _ = db.execute(
                "UPDATE tabs SET position = (SELECT COUNT(*) FROM tabs t2 WHERE t2.created_at < tabs.created_at)",
                [],
            );
        }
        Ok(())
    }

    pub fn add_tab(&self, session_id: &str, working_dir: &str) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO tabs (session_id, working_dir, created_at, last_active_at, position)
             VALUES (?1, ?2, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, (SELECT COALESCE(MAX(position), -1) + 1 FROM tabs))",
            params![session_id, working_dir],
        )
        .map_err(|e| format!("adding tab: {e}"))?;

        if !working_dir.is_empty() {
            db.execute(
                "INSERT OR REPLACE INTO recent_dirs (path, used_at) VALUES (?1, CURRENT_TIMESTAMP)",
                params![working_dir],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn remove_tab(&self, session_id: &str) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM tabs WHERE session_id = ?1", params![session_id])
            .map_err(|e| e.to_string())?;
        let _ = db.execute(
            "UPDATE tabs SET position = (SELECT COUNT(*) FROM tabs t2 WHERE t2.position < tabs.position)",
            [],
        );
        Ok(())
    }

    pub fn update_tab_session_id(&self, old_id: &str, new_id: &str) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute(
            "UPDATE tabs SET session_id = ?1 WHERE session_id = ?2",
            params![new_id, old_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn reorder_tab(&self, session_ids: &[String]) -> Result<(), String> {
        let mut db = self.db.lock().unwrap();
        let tx = db
            .transaction()
            .map_err(|e| format!("starting reorder transaction: {e}"))?;
        {
            let mut stmt = tx
                .prepare("UPDATE tabs SET position = ?1 WHERE session_id = ?2")
                .map_err(|e| format!("preparing reorder statement: {e}"))?;
            for (i, id) in session_ids.iter().enumerate() {
                stmt.execute(params![i as i64, id])
                    .map_err(|e| format!("updating position for {id}: {e}"))?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn update_tab_working_dir(&self, session_id: &str, working_dir: &str) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute(
            "UPDATE tabs SET working_dir = ?1 WHERE session_id = ?2",
            params![working_dir, session_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn set_active_tab(&self, session_id: &str) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT OR REPLACE INTO active_tab (id, session_id) VALUES (1, ?1)",
            params![session_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn get_recent_dirs(&self, limit: usize) -> Result<Vec<String>, String> {
        let db = self.db.lock().unwrap();
        let mut stmt = db
            .prepare("SELECT path FROM recent_dirs ORDER BY used_at DESC LIMIT ?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![limit as i64], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut dirs = Vec::new();
        for row in rows {
            dirs.push(row.map_err(|e| e.to_string())?);
        }
        Ok(dirs)
    }

    pub fn get_tabs(&self) -> Result<(Vec<TabEntry>, String), String> {
        let db = self.db.lock().unwrap();
        let mut stmt = db
            .prepare("SELECT session_id, working_dir, sidebar_collapsed FROM tabs ORDER BY position ASC")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok(TabEntry {
                    session_id: row.get(0)?,
                    working_dir: row.get(1)?,
                    sidebar_collapsed: row.get(2)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut tabs = Vec::new();
        for row in rows {
            tabs.push(row.map_err(|e| e.to_string())?);
        }
        let active_id: String = db
            .query_row("SELECT session_id FROM active_tab WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        Ok((tabs, active_id))
    }

    pub fn toggle_sidebar_collapsed(&self, session_id: &str) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        let n = db
            .execute(
                "UPDATE tabs SET sidebar_collapsed = NOT sidebar_collapsed WHERE session_id = ?1",
                params![session_id],
            )
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err(format!("no tab found with session_id {session_id:?}"));
        }
        Ok(())
    }

    pub fn clear_tabs(&self) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM tabs", [])
            .map_err(|e| e.to_string())?;
        db.execute("DELETE FROM active_tab", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn add_favorite_dir(&self, path: &str) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT OR REPLACE INTO favorite_dirs (path, added_at) VALUES (?1, CURRENT_TIMESTAMP)",
            params![path],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn remove_favorite_dir(&self, path: &str) -> Result<(), String> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM favorite_dirs WHERE path = ?1", params![path])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn get_favorite_dirs(&self) -> Result<Vec<String>, String> {
        let db = self.db.lock().unwrap();
        let mut stmt = db
            .prepare("SELECT path FROM favorite_dirs ORDER BY added_at DESC")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut dirs = Vec::new();
        for row in rows {
            dirs.push(row.map_err(|e| e.to_string())?);
        }
        Ok(dirs)
    }

    pub fn is_favorite_dir(&self, path: &str) -> Result<bool, String> {
        let db = self.db.lock().unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM favorite_dirs WHERE path = ?1",
                params![path],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(count > 0)
    }

    pub fn toggle_favorite_dir(&self, path: &str) -> Result<bool, String> {
        if self.is_favorite_dir(path)? {
            self.remove_favorite_dir(path)?;
            Ok(false)
        } else {
            self.add_favorite_dir(path)?;
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_test_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("tui_state.db")).unwrap();
        (dir, store)
    }

    #[test]
    fn add_and_get_tabs() {
        let (_dir, store) = new_test_store();
        store.add_tab("sess-1", "/home/user/project1").unwrap();
        store.add_tab("sess-2", "/home/user/project2").unwrap();
        store.set_active_tab("sess-2").unwrap();

        let (tabs, active_id) = store.get_tabs().unwrap();
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0].session_id, "sess-1");
        assert_eq!(tabs[1].session_id, "sess-2");
        assert_eq!(active_id, "sess-2");
    }

    #[test]
    fn remove_tab() {
        let (_dir, store) = new_test_store();
        store.add_tab("sess-1", "/dir1").unwrap();
        store.add_tab("sess-2", "/dir2").unwrap();
        store.remove_tab("sess-1").unwrap();

        let (tabs, _) = store.get_tabs().unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].session_id, "sess-2");
    }

    #[test]
    fn update_tab_session_id() {
        let (_dir, store) = new_test_store();
        store.add_tab("old-id", "/dir").unwrap();
        store.update_tab_session_id("old-id", "new-id").unwrap();

        let (tabs, _) = store.get_tabs().unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].session_id, "new-id");
    }

    #[test]
    fn clear_tabs() {
        let (_dir, store) = new_test_store();
        store.add_tab("sess-1", "/dir1").unwrap();
        store.add_tab("sess-2", "/dir2").unwrap();
        store.set_active_tab("sess-1").unwrap();
        store.clear_tabs().unwrap();

        let (tabs, active_id) = store.get_tabs().unwrap();
        assert!(tabs.is_empty());
        assert!(active_id.is_empty());
    }

    #[test]
    fn persisted_ids_survive_restart() {
        let (_dir, store) = new_test_store();
        store.add_tab("persisted-sess-A", "/projectA").unwrap();
        store.add_tab("persisted-sess-B", "/projectB").unwrap();
        store.add_tab("persisted-sess-C", "/projectC").unwrap();
        store.set_active_tab("persisted-sess-B").unwrap();

        let (saved_tabs, saved_active_id) = store.get_tabs().unwrap();
        assert_eq!(saved_tabs.len(), 3);
        assert_eq!(saved_active_id, "persisted-sess-B");

        let (tabs_after, active_after) = store.get_tabs().unwrap();
        assert_eq!(tabs_after.len(), 3);
        assert_eq!(tabs_after[0].session_id, "persisted-sess-A");
        assert_eq!(tabs_after[1].session_id, "persisted-sess-B");
        assert_eq!(tabs_after[2].session_id, "persisted-sess-C");
        assert_eq!(active_after, "persisted-sess-B");
    }

    #[test]
    fn old_startup_flow_destroys_ids() {
        let (_dir, store) = new_test_store();
        store.add_tab("persisted-sess-A", "/projectA").unwrap();
        store.add_tab("persisted-sess-B", "/projectB").unwrap();
        store.add_tab("persisted-sess-C", "/projectC").unwrap();
        store.set_active_tab("persisted-sess-B").unwrap();

        store.clear_tabs().unwrap();
        store.add_tab("ephemeral-1", "/projectA").unwrap();
        store.add_tab("ephemeral-2", "/projectB").unwrap();
        store.add_tab("ephemeral-3", "/projectC").unwrap();
        store
            .update_tab_session_id("ephemeral-1", "persisted-sess-A")
            .unwrap();

        let (tabs, _) = store.get_tabs().unwrap();
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[0].session_id, "persisted-sess-A");
        assert_eq!(tabs[1].session_id, "ephemeral-2");
        assert_eq!(tabs[2].session_id, "ephemeral-3");
    }

    #[test]
    fn favorite_dirs() {
        let (_dir, store) = new_test_store();
        store.add_favorite_dir("/home/user/project").unwrap();
        assert!(store.is_favorite_dir("/home/user/project").unwrap());
        assert_eq!(
            store.get_favorite_dirs().unwrap(),
            vec!["/home/user/project"]
        );
        assert!(!store.toggle_favorite_dir("/home/user/project").unwrap());
        assert!(!store.is_favorite_dir("/home/user/project").unwrap());
    }

    #[test]
    fn recent_dirs() {
        let (_dir, store) = new_test_store();
        store.add_tab("s1", "/dir1").unwrap();
        store.add_tab("s2", "/dir2").unwrap();
        assert_eq!(store.get_recent_dirs(10).unwrap().len(), 2);
    }

    #[test]
    fn get_tabs_empty_db() {
        let (_dir, store) = new_test_store();
        let (tabs, active_id) = store.get_tabs().unwrap();
        assert!(tabs.is_empty());
        assert!(active_id.is_empty());
    }

    #[test]
    fn remove_nonexistent_tab() {
        let (_dir, store) = new_test_store();
        store.remove_tab("does-not-exist").unwrap();
    }
}
