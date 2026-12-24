//! Port of `pkg/memory/database/sqlite/sqlite_test.go`.

use super::*;
use crate::database::Database as _;
use pretty_assertions::assert_eq;
use std::collections::HashSet;

fn ctx() -> Context {
    Context::background()
}

fn mem(id: &str, content: &str, category: &str) -> UserMemory {
    UserMemory {
        id: id.into(),
        created_at: "2024-05-01T10:00:00Z".into(),
        memory: content.into(),
        category: category.into(),
    }
}

struct TestDb {
    db: MemoryDatabase,
    _dir: tempfile::TempDir,
}

impl std::ops::Deref for TestDb {
    type Target = MemoryDatabase;
    fn deref(&self) -> &MemoryDatabase {
        &self.db
    }
}

fn setup_test_db() -> TestDb {
    let dir = tempfile::tempdir().unwrap();
    TestDb {
        db: MemoryDatabase::new(dir.path().join("test.db")),
        _dir: dir,
    }
}

impl TestDb {
    async fn finish(self) {
        self.db.close().await.unwrap();
    }
}

#[tokio::test]
async fn test_new_memory_database() {
    let db = setup_test_db();
    db.finish().await;

    // Go uses "/:invalid:path"; a path under a regular file fails on every
    // OS and even as root.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, b"x").unwrap();
    let bad = MemoryDatabase::new(file.join("sub").join("memory.db"));
    assert!(!file.join("sub").exists(), "constructor should not touch the filesystem");
    let err = bad.add_memory(&ctx(), mem("1", "x", "")).await;
    assert!(err.is_err(), "Should fail with invalid database path");
}

#[tokio::test]
async fn test_add_memory() {
    let db = setup_test_db();
    let memory = mem("test-id-1", "Test memory content", "");
    db.add_memory(&ctx(), memory.clone()).await.unwrap();

    let err = db.add_memory(&ctx(), memory).await.unwrap_err();
    assert!(err.to_string().contains("UNIQUE"), "duplicate ID should fail: {err}");

    let err = db
        .add_memory(&ctx(), mem("", "Empty ID memory", ""))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::EmptyId));
    db.finish().await;
}

#[tokio::test]
async fn test_add_memory_with_category() {
    let db = setup_test_db();
    db.add_memory(&ctx(), mem("cat-1", "User prefers dark mode", "preference"))
        .await
        .unwrap();
    let memories = db.get_memories(&ctx()).await.unwrap();
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].category, "preference");
    db.finish().await;
}

#[tokio::test]
async fn test_get_memories() {
    let db = setup_test_db();
    assert!(db.get_memories(&ctx()).await.unwrap().is_empty());

    let test_memories = vec![
        mem("test-id-1", "First test memory", ""),
        UserMemory {
            created_at: "2024-05-02T11:00:00Z".into(),
            ..mem("test-id-2", "Second test memory", "")
        },
    ];
    for m in &test_memories {
        db.add_memory(&ctx(), m.clone()).await.unwrap();
    }
    let memories = db.get_memories(&ctx()).await.unwrap();
    assert_eq!(memories, test_memories);
    db.finish().await;
}

#[tokio::test]
async fn test_delete_memory() {
    let db = setup_test_db();
    let memory = mem("test-id-1", "Test memory to delete", "");
    db.add_memory(&ctx(), memory.clone()).await.unwrap();
    assert_eq!(db.get_memories(&ctx()).await.unwrap().len(), 1);

    db.delete_memory(&ctx(), memory).await.unwrap();
    assert!(db.get_memories(&ctx()).await.unwrap().is_empty());

    db.delete_memory(&ctx(), mem("non-existent-id", "", ""))
        .await
        .expect("Deleting non-existent memory should not return an error");
    db.finish().await;
}

/// Go sqlite rows plus the wildcard rows from the inmemory suite (sqlite
/// escapes `%`/`_` the same way, so the cases apply).
#[tokio::test]
async fn test_search_memories() {
    let db = setup_test_db();
    for m in crate::database::inmemory::tests::search_fixture() {
        db.add_memory(&ctx(), m).await.unwrap();
    }
    for (name, query, category, want) in crate::database::inmemory::tests::search_cases() {
        let got: Vec<String> = db
            .search_memories(&ctx(), query, category)
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(got, want, "{name}");
    }
    db.finish().await;
}

#[tokio::test]
async fn search_backslash_is_literal() {
    let db = setup_test_db();
    db.add_memory(&ctx(), mem("1", r"path C:\temp\x", "")).await.unwrap();
    db.add_memory(&ctx(), mem("2", "path C:tempx", "")).await.unwrap();
    let got = db.search_memories(&ctx(), r"C:\temp", "").await.unwrap();
    assert_eq!(got.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["1"]);
    db.finish().await;
}

#[tokio::test]
async fn search_lower_folds_ascii_only() {
    // sqlite LOWER() folds ASCII only (see inmemory package doc).
    let db = setup_test_db();
    db.add_memory(&ctx(), mem("1", "Ünïcode", "")).await.unwrap();
    assert!(db.search_memories(&ctx(), "ünïcode", "").await.unwrap().is_empty());
    assert_eq!(db.search_memories(&ctx(), "Ünïcode", "").await.unwrap().len(), 1);
    db.finish().await;
}

#[test]
fn search_statement_matches_go() {
    let (stmt, args) = search_statement("a b_", "Cat");
    assert_eq!(
        stmt,
        "SELECT id, created_at, memory, COALESCE(category, '') FROM memories WHERE \
         LOWER(memory) LIKE LOWER(?) ESCAPE '\\' AND LOWER(memory) LIKE LOWER(?) ESCAPE '\\' \
         AND LOWER(category) = LOWER(?)"
    );
    assert_eq!(args, ["%a%", "%b\\_%", "Cat"]);
    let (stmt, args) = search_statement("", "");
    assert_eq!(stmt, SELECT_MEMORIES);
    assert!(args.is_empty());
}

#[tokio::test]
async fn test_update_memory() {
    let db = setup_test_db();
    let memory = mem("upd-1", "Original content", "fact");
    db.add_memory(&ctx(), memory.clone()).await.unwrap();

    // update content and category
    db.update_memory(
        &ctx(),
        UserMemory {
            id: "upd-1".into(),
            memory: "Updated content".into(),
            category: "decision".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let memories = db.get_memories(&ctx()).await.unwrap();
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].memory, "Updated content");
    assert_eq!(memories[0].category, "decision");
    assert_eq!(memories[0].created_at, memory.created_at);

    // not found
    let err = db
        .update_memory(&ctx(), mem("nonexistent", "something", ""))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::MemoryNotFound(ref id) if id == "nonexistent"));

    // empty ID
    let err = db.update_memory(&ctx(), mem("", "something", "")).await.unwrap_err();
    assert!(matches!(err, Error::EmptyId));
    db.finish().await;
}

#[tokio::test]
async fn test_migration_adds_category() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("migrate.db");

    let db1 = MemoryDatabase::new(&path);
    db1.add_memory(&ctx(), mem("old-1", "Old memory without category", ""))
        .await
        .unwrap();
    db1.close().await.unwrap();

    // Reopen: migration is idempotent.
    let db2 = MemoryDatabase::new(&path);
    let memories = db2.get_memories(&ctx()).await.unwrap();
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].memory, "Old memory without category");
    assert_eq!(memories[0].category, "");
    db2.close().await.unwrap();
}

/// Go's migration test never builds the pre-category schema; this one does.
#[tokio::test]
async fn migration_upgrades_legacy_schema() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    {
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE memories (id TEXT PRIMARY KEY, created_at TEXT, memory TEXT);
             INSERT INTO memories VALUES ('l1', '2023-01-01T00:00:00Z', 'legacy row');",
        )
        .unwrap();
    }
    let db = MemoryDatabase::new(&path);
    let memories = db.get_memories(&ctx()).await.unwrap();
    assert_eq!(memories, vec![mem_at("l1", "2023-01-01T00:00:00Z", "legacy row")]);
    db.add_memory(&ctx(), mem("n1", "new row", "fact")).await.unwrap();
    assert_eq!(db.search_memories(&ctx(), "", "fact").await.unwrap().len(), 1);
    db.close().await.unwrap();
}

fn mem_at(id: &str, created_at: &str, content: &str) -> UserMemory {
    UserMemory {
        id: id.into(),
        created_at: created_at.into(),
        memory: content.into(),
        category: String::new(),
    }
}

#[tokio::test]
async fn schema_is_identical_to_go() {
    let db = setup_test_db();
    let conn = db.ensure_db(&ctx()).await.unwrap();
    let sql: String = lock_conn(&conn)
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='memories'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        sql,
        "CREATE TABLE memories (id TEXT PRIMARY KEY, created_at TEXT, memory TEXT, category TEXT DEFAULT '')"
    );
    drop(conn);
    db.finish().await;
}

#[tokio::test]
async fn test_database_operations_with_canceled_context() {
    let db = setup_test_db();
    let c = Context::background();
    c.cancel.cancel();
    let memory = mem("test-id", "Test memory", "");

    assert!(db.add_memory(&c, memory.clone()).await.is_err());
    assert!(db.get_memories(&c).await.is_err());
    assert!(db.delete_memory(&c, memory.clone()).await.is_err());
    assert!(db.search_memories(&c, "test", "").await.is_err());
    assert!(db.update_memory(&c, memory).await.is_err());
    db.finish().await;
}

#[tokio::test]
async fn canceled_context_after_open_still_fails() {
    let db = setup_test_db();
    db.get_memories(&ctx()).await.unwrap();
    let c = Context::background();
    c.cancel.cancel();
    assert!(matches!(db.get_memories(&c).await, Err(Error::Cancelled)));
    assert!(matches!(
        db.add_memory(&c, mem("x", "y", "")).await,
        Err(Error::Cancelled)
    ));
    assert!(db.get_memories(&ctx()).await.unwrap().is_empty());
    db.finish().await;
}

#[tokio::test]
async fn test_memory_database_uses_wal_and_busy_timeout() {
    // Go pins SANDBOX_VM_ID=""; mutating env races with parallel tests, so
    // derive the expectation from the current env instead.
    let want = sqliteutil::journal_mode().to_lowercase();
    let db = setup_test_db();
    let conn = db.ensure_db(&ctx()).await.unwrap();
    {
        let c = lock_conn(&conn);
        let mode: String = c.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, want);
        let busy: i64 = c.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(busy, 5000);
    }
    drop(conn);
    db.finish().await;
}

#[tokio::test]
async fn test_database_with_multiple_instances() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared.db");
    let db1 = MemoryDatabase::new(&path);
    db1.add_memory(&ctx(), mem("shared-id", "Shared memory", ""))
        .await
        .unwrap();

    let db2 = MemoryDatabase::new(&path);
    let memories = db2.get_memories(&ctx()).await.unwrap();
    assert_eq!(memories.len(), 1, "Second instance should see memory added by first instance");
    assert_eq!(memories[0].id, "shared-id");
    assert_eq!(memories[0].memory, "Shared memory");
    db2.close().await.unwrap();
    db1.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_concurrent_adds_preserve_all_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("concurrent.db");
    const WORKERS: usize = 8;
    const PER_WORKER: usize = 25;

    let dbs: Vec<Arc<MemoryDatabase>> = (0..WORKERS)
        .map(|_| Arc::new(MemoryDatabase::new(&path)))
        .collect();
    let mut handles = Vec::new();
    for (w, db) in dbs.iter().enumerate() {
        let db = db.clone();
        handles.push(tokio::spawn(async move {
            for i in 0..PER_WORKER {
                db.add_memory(&ctx(), mem(&format!("worker-{w}-{i}"), "concurrent add", ""))
                    .await
                    .unwrap();
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let reader = MemoryDatabase::new(&path);
    let memories = reader.get_memories(&ctx()).await.unwrap();
    assert_eq!(memories.len(), WORKERS * PER_WORKER);
    let seen: HashSet<_> = memories.into_iter().map(|m| m.id).collect();
    for w in 0..WORKERS {
        for i in 0..PER_WORKER {
            assert!(seen.contains(&format!("worker-{w}-{i}")));
        }
    }
    reader.close().await.unwrap();
    for db in dbs {
        db.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_concurrent_reads_during_writes() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(MemoryDatabase::new(dir.path().join("reads-writes.db")));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let reader = {
        let (db, done) = (db.clone(), done.clone());
        tokio::spawn(async move {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                for m in db.get_memories(&ctx()).await? {
                    if m.id.is_empty() {
                        return Err(Error::Task("read malformed memory with empty ID".into()));
                    }
                }
            }
            Ok(())
        })
    };

    for i in 0..100 {
        let id = format!("rw-{i}");
        db.add_memory(&ctx(), mem(&id, "initial", "")).await.unwrap();
        db.update_memory(&ctx(), mem(&id, "updated", "")).await.unwrap();
        if i % 3 == 0 {
            db.delete_memory(&ctx(), mem(&id, "", "")).await.unwrap();
        }
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    reader.await.unwrap().unwrap();
    db.close().await.unwrap();
}

#[tokio::test]
async fn test_write_creates_persistent_lock_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.db");
    let db = MemoryDatabase::new(&path);
    let lock_path = lock_path_for_database(&path);

    db.add_memory(&ctx(), mem("lock-file", "creates lock", "")).await.unwrap();
    assert!(lock_path.is_file());
    db.update_memory(&ctx(), mem("lock-file", "preserves lock", ""))
        .await
        .unwrap();
    assert!(lock_path.is_file());
    db.close().await.unwrap();
}

#[tokio::test]
async fn close_is_idempotent_and_reopens_lazily() {
    let db = setup_test_db();
    db.close().await.unwrap();
    db.add_memory(&ctx(), mem("a", "b", "")).await.unwrap();
    db.close().await.unwrap();
    db.close().await.unwrap();
    assert_eq!(db.get_memories(&ctx()).await.unwrap().len(), 1);
    db.finish().await;
}

#[tokio::test]
async fn unicode_and_quotes_round_trip() {
    let db = setup_test_db();
    let m = mem("ü-1", "it's \"quoted\" — 日本語 🚀", "préférence");
    db.add_memory(&ctx(), m.clone()).await.unwrap();
    assert_eq!(db.get_memories(&ctx()).await.unwrap(), vec![m]);
    assert_eq!(db.search_memories(&ctx(), "日本語", "").await.unwrap().len(), 1);
    db.finish().await;
}
