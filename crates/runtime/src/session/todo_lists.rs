//! Port of docker-agent `pkg/session/todo_lists.go`: conversation-scoped todo
//! lists, retained under (and deleted with) their root session.
//!
//! Deviations (same as the think scratchpad, see `think_scratchpad.rs`):
//! - Go callers type-assert `session.Store` to `TodoListStore`; Rust exposes
//!   the capability as `Store::todo_list_store` (default `None`).
//! - `ErrTodoListOwner` is a message constant plus [`is_todo_list_owner`].
//! - Go migration 033 creates `todo_lists`; the Rust schema creates it with
//!   `CREATE TABLE IF NOT EXISTS` on every open.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use ruagent_core::tools::todo::{List, ListUpdate, Todo};
use ruagent_core::{Context, Error as CoreError, Result};
use rusqlite::{OptionalExtension, params};

use super::store::{InMemorySessionStore, SqliteSessionStore, err_empty_id, sql_err};

/// Go `ErrTodoListOwner`.
pub const ERR_TODO_LIST_OWNER: &str = "todo list root missing or ownership inconsistent";

/// Whether an error is Go's `ErrTodoListOwner`.
pub fn is_todo_list_owner(e: &CoreError) -> bool {
    e.to_string().contains(ERR_TODO_LIST_OWNER)
}

fn err_todo_list_owner() -> CoreError {
    CoreError::Other(anyhow::anyhow!(ERR_TODO_LIST_OWNER))
}

/// Go `TodoListKey`: separates conversations, callers and configured todo
/// toolsets.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct TodoListKey {
    pub session_id: String,
    pub agent_name: String,
    pub toolset_key: String,
}

/// Go `TodoListStore`: conversation-scoped todo lists. `root_id` owns
/// cleanup, not the list's sharing identity.
#[async_trait]
pub trait TodoListStore: Send + Sync {
    /// Atomically replaces a list with what `update` returns; a failed
    /// update leaves the list as it was.
    async fn update_todo_list(
        &self,
        ctx: &Context,
        root_id: &str,
        key: &TodoListKey,
        update: ListUpdate<'_>,
    ) -> Result<List>;
    /// A list; one never written is empty.
    async fn read_todo_list(&self, ctx: &Context, root_id: &str, key: &TodoListKey)
    -> Result<List>;
}

/// Go `validateTodoListKey`.
fn validate_todo_list_key(root_id: &str, key: &TodoListKey) -> Result<()> {
    if root_id.is_empty() || key.session_id.is_empty() {
        return Err(err_empty_id());
    }
    if key.agent_name.is_empty() || key.toolset_key.is_empty() {
        return Err(err_todo_list_owner());
    }
    Ok(())
}

/// Go `cloneTodoList`: the update callback works on its own copy, so a
/// failed update leaves the stored list untouched.
fn clone_todo_list(list: &List) -> List {
    List {
        todos: list.todos.clone(),
        last_id: list.last_id,
    }
}

/// Go `InMemorySessionStore.todoLists` / `todoListOwners` (guarded by
/// `todoListMu`). Lock order: scratchpad, todo lists, then sessions.
#[derive(Default)]
pub(super) struct TodoListState {
    lists: HashMap<String, HashMap<TodoListKey, List>>,
    owners: HashMap<String, String>,
}

impl TodoListState {
    /// Go `deleteTodoListsLocked`: drop the lists of deleted sessions and of
    /// deleted roots.
    pub(super) fn delete_todo_lists_locked(&mut self, deleted: &HashSet<String>) {
        self.lists.retain(|root_id, lists| {
            if deleted.contains(root_id) {
                return false;
            }
            lists.retain(|key, _| !deleted.contains(&key.session_id));
            true
        });
        self.owners.retain(|session_id, root_id| {
            !deleted.contains(session_id) && !deleted.contains(root_id)
        });
    }
}

impl InMemorySessionStore {
    /// Go `checkTodoListOwnerLocked`.
    fn check_todo_list_owner_locked(
        &self,
        ctx: &Context,
        state: &TodoListState,
        root_id: &str,
        session_id: &str,
    ) -> Result<()> {
        if ctx.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        if !self.is_root_session(root_id) {
            return Err(err_todo_list_owner());
        }
        if state
            .owners
            .get(session_id)
            .is_some_and(|owner| owner != root_id)
        {
            return Err(err_todo_list_owner());
        }
        Ok(())
    }
}

#[async_trait]
impl TodoListStore for InMemorySessionStore {
    async fn update_todo_list(
        &self,
        ctx: &Context,
        root_id: &str,
        key: &TodoListKey,
        update: ListUpdate<'_>,
    ) -> Result<List> {
        validate_todo_list_key(root_id, key)?;
        let mut state = self.todo_lists.lock().unwrap();
        self.check_todo_list_owner_locked(ctx, &state, root_id, &key.session_id)?;
        let current = state
            .lists
            .get(root_id)
            .and_then(|l| l.get(key))
            .map(clone_todo_list)
            .unwrap_or_default();
        let list = update(current)?;
        state
            .lists
            .entry(root_id.to_string())
            .or_default()
            .insert(key.clone(), list.clone());
        state
            .owners
            .insert(key.session_id.clone(), root_id.to_string());
        Ok(list)
    }

    async fn read_todo_list(
        &self,
        ctx: &Context,
        root_id: &str,
        key: &TodoListKey,
    ) -> Result<List> {
        validate_todo_list_key(root_id, key)?;
        let state = self.todo_lists.lock().unwrap();
        self.check_todo_list_owner_locked(ctx, &state, root_id, &key.session_id)?;
        Ok(state
            .lists
            .get(root_id)
            .and_then(|l| l.get(key))
            .cloned()
            .unwrap_or_default())
    }
}

/// Go `readTodoList`: the owner check, then the stored list.
fn read_todo_list(c: &rusqlite::Connection, root_id: &str, key: &TodoListKey) -> Result<List> {
    let (is_root, owned_elsewhere): (bool, bool) = c
        .query_row(
            "SELECT
                 EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND (parent_id IS NULL OR parent_id = '')),
                 EXISTS (SELECT 1 FROM todo_lists WHERE session_id = ?2 AND root_id != ?1)",
            params![root_id, key.session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| CoreError::Other(anyhow::anyhow!("check todo list owner: {e}")))?;
    if !is_root || owned_elsewhere {
        return Err(err_todo_list_owner());
    }
    let row: Option<(i64, String)> = c
        .query_row(
            "SELECT last_id, todos FROM todo_lists
             WHERE session_id = ?1 AND agent_name = ?2 AND toolset_key = ?3",
            params![key.session_id, key.agent_name, key.toolset_key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| CoreError::Other(anyhow::anyhow!("read todo list: {e}")))?;
    let Some((last_id, encoded)) = row else {
        return Ok(List::default());
    };
    let todos: Vec<Todo> = serde_json::from_str(&encoded)
        .map_err(|e| CoreError::Other(anyhow::anyhow!("decode todo list: {e}")))?;
    Ok(List { todos, last_id })
}

#[async_trait]
impl TodoListStore for SqliteSessionStore {
    async fn update_todo_list(
        &self,
        ctx: &Context,
        root_id: &str,
        key: &TodoListKey,
        update: ListUpdate<'_>,
    ) -> Result<List> {
        validate_todo_list_key(root_id, key)?;
        if ctx.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        self.run(|c| {
            let tx = c
                .transaction()
                .map_err(|e| CoreError::Other(anyhow::anyhow!("begin todo list update: {e}")))?;
            // Take the write lock before reading: a read transaction cannot
            // upgrade once another connection has written. The insert takes
            // it even when the list already exists.
            tx.execute(
                "INSERT INTO todo_lists (root_id, session_id, agent_name, toolset_key, last_id, todos)
                 SELECT ?1, ?2, ?3, ?4, 0, '[]'
                 WHERE EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND (parent_id IS NULL OR parent_id = ''))
                 ON CONFLICT (session_id, agent_name, toolset_key) DO NOTHING",
                params![root_id, key.session_id, key.agent_name, key.toolset_key],
            )
            .map_err(|e| CoreError::Other(anyhow::anyhow!("create todo list: {e}")))?;
            let list = update(read_todo_list(&tx, root_id, key)?)?;
            let encoded = serde_json::to_string(&list.todos)
                .map_err(|e| CoreError::Other(anyhow::anyhow!("encode todo list: {e}")))?;
            tx.execute(
                "UPDATE todo_lists SET last_id = ?1, todos = ?2
                 WHERE session_id = ?3 AND agent_name = ?4 AND toolset_key = ?5",
                params![list.last_id, encoded, key.session_id, key.agent_name, key.toolset_key],
            )
            .map_err(|e| CoreError::Other(anyhow::anyhow!("save todo list: {e}")))?;
            tx.commit()
                .map_err(|e| CoreError::Other(anyhow::anyhow!("commit todo list: {e}")))?;
            Ok(list)
        })
    }

    async fn read_todo_list(
        &self,
        ctx: &Context,
        root_id: &str,
        key: &TodoListKey,
    ) -> Result<List> {
        validate_todo_list_key(root_id, key)?;
        if ctx.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        self.run(|c| {
            let tx = c.transaction().map_err(sql_err)?;
            read_todo_list(&tx, root_id, key)
        })
    }
}

#[cfg(test)]
#[path = "todo_lists_test.rs"]
mod todo_lists_test;
