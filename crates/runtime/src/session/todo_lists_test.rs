//! Port of docker-agent `pkg/session/todo_lists_test.go`, one Rust test per
//! Go func. Deviations follow `think_scratchpad_test.rs`:
//! - `TestTodoListMigrationUpgrade`: Rust records no per-table migration
//!   row, so the upgrade drops the table only; reopening recreates it.
//! - `TestTodoListSQLiteDeletionWithoutForeignKeys`: the Rust store enables
//!   foreign keys when it opens, so the test turns them off afterwards.
//! - Go's `ErrorIs(context.Canceled)` → `Error::Cancelled`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use ruagent_core::tools::todo::{List, ListUpdate, Todo};
use ruagent_core::{Context, Error as CoreError};

use super::*;
use crate::session::Session;
use crate::session::store::{
    InMemorySessionStore, SqliteSessionStore, Store, err_empty_id, sql_err,
};

/// Go `scratchpadStores`: one in-memory and one file-backed SQLite store.
async fn todo_stores<F, Fut>(check: F)
where
    F: Fn(Arc<dyn Store>) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    check(Arc::new(InMemorySessionStore::new())).await;
    let dir = tempfile::tempdir().unwrap();
    let sqlite: Arc<dyn Store> = Arc::new(open_sqlite(&dir.path().join("sessions.db")));
    check(sqlite.clone()).await;
    sqlite.close().await.unwrap();
}

fn open_sqlite(path: &Path) -> SqliteSessionStore {
    SqliteSessionStore::open(path).unwrap()
}

fn lists(store: &Arc<dyn Store>) -> &dyn TodoListStore {
    store.todo_list_store().expect("store keeps todo lists")
}

fn key(session_id: &str, agent_name: &str, toolset_key: &str) -> TodoListKey {
    TodoListKey {
        session_id: session_id.into(),
        agent_name: agent_name.into(),
        toolset_key: toolset_key.into(),
    }
}

fn child_of(parent: &Session) -> Session {
    let mut child = Session::new();
    child.parent_id = parent.id.clone();
    child
}

fn cancelled() -> Context {
    let ctx = Context::background().child();
    ctx.cancel.cancel();
    ctx
}

/// Go `addTodo`.
fn add_todo(description: &str) -> ListUpdate<'static> {
    let description = description.to_string();
    Box::new(move |mut list: List| {
        list.last_id += 1;
        list.todos.push(Todo {
            id: format!("todo_{}", list.last_id),
            description,
            status: "pending".into(),
        });
        Ok(list)
    })
}

/// Go `descriptions`.
fn descriptions(list: &List) -> Vec<String> {
    list.todos.iter().map(|t| t.description.clone()).collect()
}

fn todo(id: &str, description: &str, status: &str) -> Todo {
    Todo {
        id: id.into(),
        description: description.into(),
        status: status.into(),
    }
}

fn assert_owner_err(r: ruagent_core::Result<List>) {
    let e = r.unwrap_err();
    assert!(is_todo_list_owner(&e), "{e}");
}

#[tokio::test]
async fn test_todo_list_store() {
    todo_stores(|store| async move {
        let ctx = Context::background();
        let l = lists(&store);
        let root = Session::new();
        let k = key(&root.id, "root", "cfg:0");
        assert_owner_err(
            l.update_todo_list(&ctx, &root.id, &k, add_todo("before persistence"))
                .await,
        );
        assert_owner_err(l.read_todo_list(&ctx, &root.id, &k).await);
        store.update_session(&root).await.unwrap();

        assert_eq!(
            l.read_todo_list(&ctx, &root.id, &k).await.unwrap(),
            List::default()
        );
        let mut list = l
            .update_todo_list(&ctx, &root.id, &k, add_todo("first"))
            .await
            .unwrap();
        assert_eq!(
            list,
            List {
                todos: vec![todo("todo_1", "first", "pending")],
                last_id: 1
            }
        );
        list.todos[0].status = "caller mutation".into();
        let mut read = l.read_todo_list(&ctx, &root.id, &k).await.unwrap();
        assert_eq!(read.todos[0].status, "pending", "callers get a copy");
        read.todos[0].status = "caller mutation".into();
        let list = l
            .update_todo_list(
                &ctx,
                &root.id,
                &k,
                Box::new(|mut list: List| {
                    assert_eq!(list.todos[0].status, "pending");
                    list.todos[0].status = "completed".into();
                    add_todo("second")(list)
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            list,
            List {
                todos: vec![
                    todo("todo_1", "first", "completed"),
                    todo("todo_2", "second", "pending")
                ],
                last_id: 2
            }
        );
        assert_eq!(l.read_todo_list(&ctx, &root.id, &k).await.unwrap(), list);

        let e = l
            .update_todo_list(
                &ctx,
                &root.id,
                &k,
                Box::new(|_| Err(CoreError::Other(anyhow::anyhow!("rejected")))),
            )
            .await
            .unwrap_err();
        assert_eq!(e.to_string(), "rejected");
        assert_eq!(
            l.read_todo_list(&ctx, &root.id, &k).await.unwrap(),
            list,
            "a failed update leaves the list as it was"
        );

        for other in [
            key(&root.id, "worker", "cfg:0"),
            key(&root.id, "root", "cfg:1"),
            key("unpersisted-child", "root", "cfg:0"),
        ] {
            let isolated = l
                .update_todo_list(&ctx, &root.id, &other, add_todo("isolated"))
                .await
                .unwrap();
            assert_eq!(descriptions(&isolated), ["isolated"], "{other:?}");
        }

        let other_root = Session::new();
        store.update_session(&other_root).await.unwrap();
        assert_owner_err(
            l.update_todo_list(&ctx, &other_root.id, &k, add_todo("wrong owner"))
                .await,
        );
        assert_owner_err(l.read_todo_list(&ctx, &other_root.id, &k).await);
        let mut fresh = k.clone();
        fresh.agent_name = "different-agent".into();
        assert_owner_err(
            l.update_todo_list(
                &ctx,
                &other_root.id,
                &fresh,
                add_todo("wrong root with fresh key"),
            )
            .await,
        );

        let child = child_of(&root);
        store.update_session(&child).await.unwrap();
        assert_owner_err(
            l.update_todo_list(
                &ctx,
                &child.id,
                &key(&child.id, "worker", "cfg:0"),
                add_todo("child as root"),
            )
            .await,
        );

        let e = l
            .update_todo_list(&ctx, "", &k, add_todo("no root"))
            .await
            .unwrap_err();
        assert_eq!(e.to_string(), err_empty_id().to_string());
        assert_owner_err(
            l.read_todo_list(&ctx, &root.id, &key(&root.id, "root", ""))
                .await,
        );
        let e = l
            .update_todo_list(&cancelled(), &root.id, &k, add_todo("cancelled"))
            .await
            .unwrap_err();
        assert!(matches!(e, CoreError::Cancelled), "{e}");

        assert_eq!(l.read_todo_list(&ctx, &root.id, &k).await.unwrap(), list);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_todo_list_store_concurrent() {
    todo_stores(|store| async move {
        let root = Session::new();
        store.update_session(&root).await.unwrap();
        let k = key(&root.id, "root", "cfg:0");
        const N: usize = 64;
        let tasks: Vec<_> = (0..N)
            .map(|i| {
                let (store, root_id, k) = (store.clone(), root.id.clone(), k.clone());
                tokio::spawn(async move {
                    lists(&store)
                        .update_todo_list(
                            &Context::background(),
                            &root_id,
                            &k,
                            add_todo(&format!("todo-{i}")),
                        )
                        .await
                })
            })
            .collect();
        for t in tasks {
            t.await.unwrap().unwrap();
        }
        let list = lists(&store)
            .read_todo_list(&Context::background(), &root.id, &k)
            .await
            .unwrap();
        assert_eq!(list.todos.len(), N);
        assert_eq!(list.last_id, N as i64);
        let ids: HashSet<_> = list.todos.iter().map(|t| t.id.clone()).collect();
        assert_eq!(ids.len(), N, "every update saw the one before it");
    })
    .await;
}

#[tokio::test]
async fn test_todo_list_store_deletion() {
    todo_stores(|store| async move {
        let ctx = Context::background();
        let l = lists(&store);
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
            l.update_todo_list(&ctx, &root.id, k, add_todo("initial"))
                .await
                .unwrap();
        }
        store.delete_session(&child.id).await.unwrap();
        for k in &keys[1..3] {
            let list = l.read_todo_list(&ctx, &root.id, k).await.unwrap();
            assert!(list.todos.is_empty(), "{k:?}");
        }
        let list = l.read_todo_list(&ctx, &root.id, &keys[3]).await.unwrap();
        assert_eq!(
            descriptions(&list),
            ["initial"],
            "lists of unpersisted children stay with their root"
        );

        store.delete_session(&root.id).await.unwrap();
        assert_owner_err(
            l.update_todo_list(&ctx, &root.id, &keys[3], add_todo("no resurrection"))
                .await,
        );
        store.update_session(&root).await.unwrap();
        for k in &keys {
            let list = l.read_todo_list(&ctx, &root.id, k).await.unwrap();
            assert!(list.todos.is_empty(), "{k:?}");
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_todo_list_store_sqlite_reopen_and_multiple_handles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.db");
    let store = open_sqlite(&path);
    let root = Session::new();
    store.update_session(&root).await.unwrap();
    let k = key(&root.id, "root", "cfg:0");
    store
        .update_todo_list(
            &Context::background(),
            &root.id,
            &k,
            add_todo("before restart"),
        )
        .await
        .unwrap();
    store.close().await.unwrap();

    let store = Arc::new(open_sqlite(&path));
    let second = Arc::new(open_sqlite(&path));
    let tasks: Vec<_> = (0..20)
        .map(|i| {
            let writer = if i % 2 == 0 {
                second.clone()
            } else {
                store.clone()
            };
            let (root_id, k) = (root.id.clone(), k.clone());
            tokio::spawn(async move {
                writer
                    .update_todo_list(
                        &Context::background(),
                        &root_id,
                        &k,
                        add_todo(&format!("handle-{i}")),
                    )
                    .await
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    let list = store
        .read_todo_list(&Context::background(), &root.id, &k)
        .await
        .unwrap();
    assert_eq!(list.todos.len(), 21);
    assert_eq!(list.last_id, 21);
    assert_eq!(list.todos[0].description, "before restart");
    store.close().await.unwrap();
    second.close().await.unwrap();
}

#[tokio::test]
async fn test_todo_list_migration_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.db");
    let store = open_sqlite(&path);
    let root = Session::new();
    store.update_session(&root).await.unwrap();
    store
        .run(|c| c.execute_batch("DROP TABLE todo_lists").map_err(sql_err))
        .unwrap();
    store.close().await.unwrap();

    let store = open_sqlite(&path);
    let list = store
        .update_todo_list(
            &Context::background(),
            &root.id,
            &key(&root.id, "root", "cfg:0"),
            add_todo("upgraded"),
        )
        .await
        .unwrap();
    assert_eq!(descriptions(&list), ["upgraded"]);
    store.close().await.unwrap();
}

#[tokio::test]
async fn test_todo_list_delete_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_sqlite(&dir.path().join("sessions.db"));
    let root = Session::new();
    let child = child_of(&root);
    for sess in [&root, &child] {
        store.update_session(sess).await.unwrap();
    }
    let k = key(&child.id, "worker", "cfg:0");
    store
        .update_todo_list(&Context::background(), &root.id, &k, add_todo("retained"))
        .await
        .unwrap();
    store
        .run(|c| {
            c.execute_batch(
                "CREATE TRIGGER prevent_session_delete BEFORE DELETE ON sessions BEGIN SELECT RAISE(ABORT, 'delete blocked'); END;",
            )
            .map_err(sql_err)
        })
        .unwrap();
    assert!(store.delete_session(&child.id).await.is_err());
    let list = store
        .read_todo_list(&Context::background(), &root.id, &k)
        .await
        .unwrap();
    assert_eq!(descriptions(&list), ["retained"]);
}

fn count(store: &SqliteSessionStore, sql: &str, arg: Option<&str>) -> i64 {
    store
        .run(|c| {
            match arg {
                Some(a) => c.query_row(sql, [a], |r| r.get(0)),
                None => c.query_row(sql, [], |r| r.get(0)),
            }
            .map_err(sql_err)
        })
        .unwrap()
}

#[tokio::test]
async fn test_todo_list_sqlite_deletion_without_foreign_keys() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_sqlite(&dir.path().join("sessions.db"));
    store
        .run(|c| {
            c.execute_batch("PRAGMA foreign_keys = OFF")
                .map_err(sql_err)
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
                .update_todo_list(&ctx, &root.id, k, add_todo("initial"))
                .await
                .unwrap();
        }
        keys.push(ks);
    }
    store.delete_session(&roots[0].id).await.unwrap();
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM todo_lists WHERE root_id = ?1",
            Some(&roots[0].id)
        ),
        0
    );
    assert_eq!(count(&store, "SELECT COUNT(*) FROM todo_lists", None), 2);
    for k in &keys[1] {
        let list = store.read_todo_list(&ctx, &roots[1].id, k).await.unwrap();
        assert_eq!(descriptions(&list), ["initial"]);
    }
    store.delete_session(&roots[1].id).await.unwrap();
    assert_eq!(count(&store, "SELECT COUNT(*) FROM todo_lists", None), 0);
}
