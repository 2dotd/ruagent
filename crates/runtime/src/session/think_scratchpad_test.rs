//! Port of docker-agent `pkg/session/think_scratchpad_test.go`.
//!
//! Deviations:
//! - `TestThinkScratchpadMigrationUpgrade`: Rust records no per-table
//!   migration row (store.rs module docs), so the upgrade drops the table
//!   only; reopening recreates it, which is the Go assertion.
//! - `TestThinkScratchpadSQLiteDeletionWithoutForeignKeys`: the Rust store
//!   always enables foreign keys when it opens, so the test turns them off
//!   on the store's connection afterwards (Go opens a raw `sql.DB` that never
//!   enables them).
//! - Go's in-memory `scratchpadOwners` assertions read the private map
//!   directly; so do these, through `InMemorySessionStore::scratchpad`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use ruagent_core::{Context, Error as CoreError};

use super::*;
use crate::session::store::{is_not_found, InMemorySessionStore, SqliteSessionStore, Store};
use crate::session::{Item, Session};

/// Go `scratchpadStores`: one in-memory and one file-backed SQLite store.
/// The tempdir guard keeps the database alive for the case.
async fn scratchpad_stores<F, Fut>(check: F)
where
    F: Fn(Arc<dyn Store>, Option<Arc<InMemorySessionStore>>) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let memory = Arc::new(InMemorySessionStore::new());
    check(memory.clone(), Some(memory)).await;
    let dir = tempfile::tempdir().unwrap();
    let sqlite: Arc<dyn Store> = Arc::new(open_sqlite(&dir.path().join("sessions.db")));
    check(sqlite.clone(), None).await;
    sqlite.close().await.unwrap();
}

fn open_sqlite(path: &Path) -> SqliteSessionStore {
    SqliteSessionStore::open(path).unwrap()
}

fn appender(store: &Arc<dyn Store>) -> &dyn ThinkScratchpadStore {
    store
        .think_scratchpad_store()
        .expect("store has think scratchpads")
}

fn key(session_id: &str, agent_name: &str, toolset_key: &str) -> ScratchpadKey {
    ScratchpadKey {
        session_id: session_id.into(),
        agent_name: agent_name.into(),
        toolset_key: toolset_key.into(),
    }
}

fn cancelled() -> Context {
    let ctx = Context::background().child();
    ctx.cancel.cancel();
    ctx
}

fn child_of(parent: &Session) -> Session {
    let mut child = Session::new();
    child.parent_id = parent.id.clone();
    child
}

fn owners(memory: &InMemorySessionStore) -> HashMap<String, String> {
    memory.scratchpad.lock().unwrap().owners.clone()
}

fn owners_of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(s, r)| (s.to_string(), r.to_string()))
        .collect()
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Go `TestThinkScratchpadStore`.
#[tokio::test]
async fn test_think_scratchpad_store() {
    scratchpad_stores(|store, _| async move {
        let ctx = Context::background();
        let pad = appender(&store);
        let root = Session::new();
        let k = key(&root.id, "root", "cfg:0");
        let err = pad
            .append_thought(&ctx, &root.id, &k, "before persistence")
            .await
            .unwrap_err();
        assert!(is_scratchpad_owner(&err), "{err}");
        store.update_session(&root).await.unwrap();
        let mut stale = store.get_session(&root.id).await.unwrap();
        stale.origin = root.origin.clone();
        let mut out = pad
            .append_thought(&ctx, &root.id, &k, "first\nline")
            .await
            .unwrap();
        assert_eq!(out, strings(&["first\nline"]));
        out[0] = "caller mutation".into();
        store.update_session(&stale).await.unwrap();
        let summary = Item {
            summary: "compacted".into(),
            ..Default::default()
        };
        store
            .persist_compaction(&stale, 0, 0, &summary)
            .await
            .unwrap();
        let out = pad.append_thought(&ctx, &root.id, &k, "").await.unwrap();
        assert_eq!(out, strings(&["first\nline", ""]));
        for other in [
            key(&root.id, "worker", "cfg:0"),
            key(&root.id, "root", "cfg:1"),
            key("unpersisted-child", "root", "cfg:0"),
        ] {
            let out = pad
                .append_thought(&ctx, &root.id, &other, "isolated")
                .await
                .unwrap();
            assert_eq!(out, strings(&["isolated"]), "{other:?}");
        }
        let other_root = Session::new();
        store.update_session(&other_root).await.unwrap();
        let err = pad
            .append_thought(&ctx, &other_root.id, &k, "wrong owner")
            .await
            .unwrap_err();
        assert!(is_scratchpad_owner(&err), "{err}");
        let mut wrong_key = k.clone();
        wrong_key.agent_name = "different-agent".into();
        let err = pad
            .append_thought(
                &ctx,
                &other_root.id,
                &wrong_key,
                "wrong root with fresh key",
            )
            .await
            .unwrap_err();
        assert!(is_scratchpad_owner(&err), "{err}");
        let err = pad
            .append_thought(&cancelled(), &root.id, &k, "cancelled")
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Cancelled), "{err}");
        let out = pad
            .append_thought(&ctx, &root.id, &k, "last")
            .await
            .unwrap();
        assert_eq!(out, strings(&["first\nline", "", "last"]));
    })
    .await;
}

/// Go `TestThinkScratchpadConcurrent`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_think_scratchpad_concurrent() {
    scratchpad_stores(|store, _| async move {
        let root = Session::new();
        store.update_session(&root).await.unwrap();
        let k = key(&root.id, "root", "cfg:0");
        const N: usize = 64;
        let thoughts: Vec<String> = (0..N).map(|i| format!("thought-{i}")).collect();
        let mut tasks = Vec::new();
        for thought in thoughts.clone() {
            let (store, root_id, k) = (store.clone(), root.id.clone(), k.clone());
            tasks.push(tokio::spawn(async move {
                appender(&store)
                    .append_thought(&Context::background(), &root_id, &k, &thought)
                    .await
                    .map(|out| (thought, out))
            }));
        }
        let mut lengths = HashSet::new();
        for task in tasks {
            let (thought, out) = task.await.unwrap().unwrap();
            assert_eq!(out.last().unwrap(), &thought);
            lengths.insert(out.len());
        }
        assert_eq!(lengths.len(), N);
        let out = appender(&store)
            .append_thought(&Context::background(), &root.id, &k, "final")
            .await
            .unwrap();
        assert_eq!(out.len(), N + 1);
        let mut got = out[..N].to_vec();
        got.sort();
        let mut want = thoughts;
        want.sort();
        assert_eq!(got, want);
    })
    .await;
}

/// Go `TestThinkScratchpadDeletion`.
#[tokio::test]
async fn test_think_scratchpad_deletion() {
    scratchpad_stores(|store, _| async move {
        let ctx = Context::background();
        let pad = appender(&store);
        let root = Session::new();
        let child = child_of(&root);
        let grandchild = child_of(&child);
        for sess in [&root, &child, &grandchild] {
            store.update_session(sess).await.unwrap();
        }
        let keys = [
            key(&root.id, "root", "cfg:0"),
            key(&child.id, "worker", "cfg:0"),
            key(&grandchild.id, "worker", "cfg:0"),
            key("aborted", "worker", "cfg:0"),
        ];
        for k in &keys {
            pad.append_thought(&ctx, &root.id, k, "initial")
                .await
                .unwrap();
        }
        store.delete_session(&child.id).await.unwrap();
        for k in &keys[1..3] {
            let out = pad
                .append_thought(&ctx, &root.id, k, "after child deletion")
                .await
                .unwrap();
            assert_eq!(out, strings(&["after child deletion"]), "{k:?}");
        }
        let out = pad
            .append_thought(&ctx, &root.id, &keys[3], "still root owned")
            .await
            .unwrap();
        assert_eq!(out, strings(&["initial", "still root owned"]));
        store.delete_session(&root.id).await.unwrap();
        let err = pad
            .append_thought(&ctx, &root.id, &keys[3], "no resurrection")
            .await
            .unwrap_err();
        assert!(is_scratchpad_owner(&err), "{err}");
        store.update_session(&root).await.unwrap();
        for k in &keys {
            let out = pad
                .append_thought(&ctx, &root.id, k, "after root deletion")
                .await
                .unwrap();
            assert_eq!(out, strings(&["after root deletion"]), "{k:?}");
        }
    })
    .await;
}

/// Go `TestThinkScratchpadSQLiteReopenAndMultipleHandles`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_think_scratchpad_sqlite_reopen_and_multiple_handles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.db");
    let store = open_sqlite(&path);
    let root = Session::new();
    store.update_session(&root).await.unwrap();
    let k = key(&root.id, "root", "cfg:0");
    store
        .append_thought(&Context::background(), &root.id, &k, "before restart")
        .await
        .unwrap();
    store.close().await.unwrap();
    let store = Arc::new(open_sqlite(&path));
    let second = Arc::new(open_sqlite(&path));
    let mut tasks = Vec::new();
    for i in 0..20 {
        let writer = if i % 2 == 0 {
            second.clone()
        } else {
            store.clone()
        };
        let (root_id, k) = (root.id.clone(), k.clone());
        tasks.push(tokio::spawn(async move {
            writer
                .append_thought(&Context::background(), &root_id, &k, &i.to_string())
                .await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let out = store
        .append_thought(&Context::background(), &root.id, &k, "end")
        .await
        .unwrap();
    assert_eq!(out.len(), 22);
    assert_eq!(out[0], "before restart");
    assert_eq!(out[21], "end");
    store.close().await.unwrap();
    second.close().await.unwrap();
}

/// Go `TestThinkScratchpadMigrationUpgrade`.
#[tokio::test]
async fn test_think_scratchpad_migration_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.db");
    let store = open_sqlite(&path);
    let root = Session::new();
    store.update_session(&root).await.unwrap();
    store
        .run(|c| {
            c.execute_batch("DROP TABLE think_scratchpad")
                .map_err(crate::session::store::sql_err)
        })
        .unwrap();
    store.close().await.unwrap();
    let store = open_sqlite(&path);
    let out = store
        .append_thought(
            &Context::background(),
            &root.id,
            &key(&root.id, "root", "cfg:0"),
            "upgraded",
        )
        .await
        .unwrap();
    assert_eq!(out, strings(&["upgraded"]));
    store.close().await.unwrap();
    // Go re-runs InitializeMigrations; the Rust equivalent is a clean reopen.
    open_sqlite(&path).close().await.unwrap();
}

/// Go `TestThinkScratchpadDeleteRollback`.
#[tokio::test]
async fn test_think_scratchpad_delete_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_sqlite(&dir.path().join("sessions.db"));
    let root = Session::new();
    let child = child_of(&root);
    for sess in [&root, &child] {
        store.update_session(sess).await.unwrap();
    }
    let k = key(&child.id, "worker", "cfg:0");
    store
        .append_thought(&Context::background(), &root.id, &k, "retained")
        .await
        .unwrap();
    store
        .run(|c| {
            c.execute_batch(
                "CREATE TRIGGER prevent_session_delete BEFORE DELETE ON sessions BEGIN SELECT RAISE(ABORT, 'delete blocked'); END;",
            )
            .map_err(crate::session::store::sql_err)
        })
        .unwrap();
    assert!(store.delete_session(&child.id).await.is_err());
    let out = store
        .append_thought(&Context::background(), &root.id, &k, "after failed delete")
        .await
        .unwrap();
    assert_eq!(out, strings(&["retained", "after failed delete"]));
}

fn count(store: &SqliteSessionStore, sql: &str, arg: Option<&str>) -> i64 {
    store
        .run(|c| {
            match arg {
                Some(a) => c.query_row(sql, [a], |r| r.get(0)),
                None => c.query_row(sql, [], |r| r.get(0)),
            }
            .map_err(crate::session::store::sql_err)
        })
        .unwrap()
}

/// Go `TestThinkScratchpadSQLiteDeletionWithoutForeignKeys`.
#[tokio::test]
async fn test_think_scratchpad_sqlite_deletion_without_foreign_keys() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_sqlite(&dir.path().join("sessions.db"));
    store
        .run(|c| {
            c.execute_batch("PRAGMA foreign_keys = OFF")
                .map_err(crate::session::store::sql_err)
        })
        .unwrap();
    assert_eq!(count(&store, "PRAGMA foreign_keys", None), 0);
    let ctx = Context::background();
    let roots = [Session::new(), Session::new()];
    let mut keys = Vec::new();
    for root in &roots {
        store.update_session(root).await.unwrap();
        let ks = vec![
            key(&root.id, "root", "cfg:0"),
            key(&format!("{}-unpersisted", root.id), "worker", "cfg:0"),
        ];
        for k in &ks {
            store
                .append_thought(&ctx, &root.id, k, "initial")
                .await
                .unwrap();
        }
        keys.push(ks);
    }
    store.delete_session(&roots[0].id).await.unwrap();
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM think_scratchpad WHERE root_id = ?1",
            Some(&roots[0].id)
        ),
        0
    );
    assert_eq!(
        count(&store, "SELECT COUNT(*) FROM think_scratchpad", None),
        2
    );
    for k in &keys[1] {
        let out = store
            .append_thought(&ctx, &roots[1].id, k, "unrelated survives")
            .await
            .unwrap();
        assert_eq!(out, strings(&["initial", "unrelated survives"]));
    }
    store.delete_session(&roots[1].id).await.unwrap();
    assert_eq!(
        count(&store, "SELECT COUNT(*) FROM think_scratchpad", None),
        0
    );
    store.update_session(&roots[0]).await.unwrap();
    for k in &keys[0] {
        let out = store
            .append_thought(&ctx, &roots[0].id, k, "recreated")
            .await
            .unwrap();
        assert_eq!(out, strings(&["recreated"]));
    }
}

/// Go `TestThinkScratchpadOwnershipAcrossKeys`.
#[tokio::test]
async fn test_think_scratchpad_ownership_across_keys() {
    scratchpad_stores(|store, _| async move {
        let ctx = Context::background();
        let pad = appender(&store);
        let roots = [Session::new(), Session::new()];
        for root in &roots {
            store.update_session(root).await.unwrap();
        }
        for agent in ["root", "worker"] {
            for toolset in ["cfg:0", "cfg:1"] {
                let k = key("unpersisted", agent, toolset);
                let out = pad
                    .append_thought(&ctx, &roots[0].id, &k, "first")
                    .await
                    .unwrap();
                assert_eq!(out, strings(&["first"]));
                let err = pad
                    .append_thought(&ctx, &roots[1].id, &k, "wrong owner")
                    .await
                    .unwrap_err();
                assert!(is_scratchpad_owner(&err), "{err}");
            }
        }
    })
    .await;
}

/// Go `TestThinkScratchpadOwnershipDeletion`.
#[tokio::test]
async fn test_think_scratchpad_ownership_deletion() {
    scratchpad_stores(|store, memory| async move {
        let ctx = Context::background();
        let pad = appender(&store);
        let (root, other_root, child) = (Session::new(), Session::new(), Session::new());
        for sess in [&root, &other_root] {
            store.update_session(sess).await.unwrap();
        }
        store.add_sub_session(&root.id, &child).await.unwrap();
        let keys = [
            key(&child.id, "worker", "cfg:0"),
            key("unpersisted", "worker", "cfg:0"),
        ];
        let unrelated = key(&other_root.id, "root", "cfg:0");
        for k in std::iter::once(&unrelated).chain(keys.iter()) {
            let owner = if *k == unrelated {
                &other_root.id
            } else {
                &root.id
            };
            pad.append_thought(&ctx, owner, k, "initial").await.unwrap();
        }
        if let Some(memory) = &memory {
            assert_eq!(
                owners(memory),
                owners_of(&[
                    (&child.id, &root.id),
                    ("unpersisted", &root.id),
                    (&other_root.id, &other_root.id),
                ])
            );
        }
        store.delete_session(&child.id).await.unwrap();
        if let Some(memory) = &memory {
            assert_eq!(
                owners(memory),
                owners_of(&[("unpersisted", &root.id), (&other_root.id, &other_root.id)])
            );
        }
        let out = pad
            .append_thought(
                &ctx,
                &other_root.id,
                &keys[0],
                "new owner after child deletion",
            )
            .await
            .unwrap();
        assert_eq!(out, strings(&["new owner after child deletion"]));
        let err = pad
            .append_thought(&ctx, &other_root.id, &keys[1], "still root owned")
            .await
            .unwrap_err();
        assert!(is_scratchpad_owner(&err), "{err}");
        store.delete_session(&root.id).await.unwrap();
        if let Some(memory) = &memory {
            assert_eq!(
                owners(memory),
                owners_of(&[(&other_root.id, &other_root.id)])
            );
        }
        let out = pad
            .append_thought(
                &ctx,
                &other_root.id,
                &keys[1],
                "new owner after root deletion",
            )
            .await
            .unwrap();
        assert_eq!(out, strings(&["new owner after root deletion"]));
        let out = pad
            .append_thought(&ctx, &other_root.id, &unrelated, "unrelated survives")
            .await
            .unwrap();
        assert_eq!(out, strings(&["initial", "unrelated survives"]));
    })
    .await;
}

/// Go `TestThinkScratchpadRejectedAppendDoesNotClaimOwnership`.
#[tokio::test]
async fn test_think_scratchpad_rejected_append_does_not_claim_ownership() {
    scratchpad_stores(|store, memory| async move {
        let pad = appender(&store);
        let (root, child) = (Session::new(), Session::new());
        store.update_session(&root).await.unwrap();
        store.add_sub_session(&root.id, &child).await.unwrap();
        for (name, is_cancelled, owner) in [
            ("missing", false, "missing-root".to_string()),
            ("non-root", false, child.id.clone()),
            ("cancelled", true, root.id.clone()),
        ] {
            let k = key(name, "worker", "cfg:0");
            let ctx = if is_cancelled {
                cancelled()
            } else {
                Context::background()
            };
            let err = pad
                .append_thought(&ctx, &owner, &k, "rejected")
                .await
                .unwrap_err();
            if is_cancelled {
                assert!(matches!(err, CoreError::Cancelled), "{name}: {err}");
            } else {
                assert!(is_scratchpad_owner(&err), "{name}: {err}");
            }
            if let Some(memory) = &memory {
                assert!(!owners(memory).contains_key(&k.session_id), "{name}");
            }
            let other_root = Session::new();
            store.update_session(&other_root).await.unwrap();
            let out = pad
                .append_thought(&Context::background(), &other_root.id, &k, "accepted")
                .await
                .unwrap();
            assert_eq!(out, strings(&["accepted"]), "{name}");
        }
    })
    .await;
}

/// Rust edge case: a deleted child is gone from the in-memory map too, the
/// same as SQLite (Go stores sub-sessions under their own id).
#[tokio::test]
async fn test_in_memory_sub_session_is_deletable() {
    let store = InMemorySessionStore::new();
    let (root, child) = (Session::new(), Session::new());
    store.update_session(&root).await.unwrap();
    store.add_sub_session(&root.id, &child).await.unwrap();
    assert_eq!(
        store.get_session(&child.id).await.unwrap().parent_id,
        root.id
    );
    store.delete_session(&child.id).await.unwrap();
    assert!(is_not_found(
        &store.get_session(&child.id).await.unwrap_err()
    ));
}
