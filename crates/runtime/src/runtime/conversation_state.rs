//! Port of the conversation-state half of docker-agent
//! `pkg/runtime/tool_dispatch.go`: binding a caller's think and todo
//! toolsets to the conversation's think scratchpads and todo lists in the
//! session store (`thoughtAppender`, `todoLists`, `bindTodoLists`,
//! `conversationTodoLists`, `stateRoot`, `toolsetOwners`,
//! `todoListFromHistory`).
//!
//! Deviations:
//! - Go keys owners on the `*think.ToolSet` / `*todo.ToolSet` pointer the
//!   tool hands over. Rust tools hand over an owner token
//!   (`ScratchpadOwner` / `ListOwner`), matched by address against each
//!   toolset's `scratchpad_owner()` / `list_owner()`.
//! - Go seeds the stream's lineage root from the live-session registry
//!   (`scratchpadRootKey`, loop.go:214). Live sessions are not ported, so
//!   the root always comes from the stored ancestry.
//! - The commands path (`storeSession`, which stores a never-stored session
//!   before its first list change) is not bound: slash commands do not run
//!   todo tools in the Rust runtime yet.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ruagent_core::chat::MessageRole;
use ruagent_core::tools::todo::{ConversationLists, List, ListUpdate, Todo};
use ruagent_core::tools::{ScratchpadAppender, ToolSet, as_cap};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::builtin::think::{ScratchpadOwner, ThinkToolSet};
use ruagent_tools::builtin::todo::{
    ListOwner, TOOL_NAME_CREATE_TODO, TOOL_NAME_CREATE_TODOS, TOOL_NAME_LIST_TODOS,
    TOOL_NAME_UPDATE_TODOS, TodoToolSet,
};
use ruagent_tools::graph::walk;
use ruagent_tools::result_meta::decode_result_meta;

use crate::agent::Agent;
use crate::session::store::Store;
use crate::session::think_scratchpad::{ERR_SCRATCHPAD_OWNER, ScratchpadKey};
use crate::session::todo_lists::{ERR_TODO_LIST_OWNER, TodoListKey};
use crate::session::{Session, SharedSession};

fn err(msg: impl std::fmt::Display) -> Error {
    Error::Other(anyhow::anyhow!("{msg}"))
}

/// Go `toolsetOwners[T]`: each `T` among the caller's and the session's
/// extra toolsets, keyed by its position among them (`cfg:N` / `extra:N`).
fn toolset_owners<T: ToolSet>(
    caller: &Agent,
    extras: &[Arc<dyn ToolSet>],
) -> Vec<(Arc<T>, String)> {
    let mut owners: Vec<(Arc<T>, String)> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for (prefix, sets) in [("cfg", caller.tool_sets()), ("extra", extras.to_vec())] {
        let mut ordinal = 0;
        for ts in &sets {
            walk(ts, &mut |node| {
                if let Some(owner) = as_cap::<T>(node) {
                    if seen.insert(Arc::as_ptr(&owner) as *const () as usize) {
                        owners.push((owner, format!("{prefix}:{ordinal}")));
                        ordinal += 1;
                    }
                }
                true
            });
        }
    }
    owners
}

/// The fields of a session [`state_root`] reads.
#[derive(Clone)]
struct Lineage {
    id: String,
    parent_id: String,
    origin: String,
}

impl Lineage {
    fn of(sess: &SharedSession) -> Self {
        let s = sess.read().unwrap();
        Self {
            id: s.id.clone(),
            parent_id: s.parent_id.clone(),
            origin: s.origin.clone(),
        }
    }
}

/// Go `stateRoot`: the persisted root session that owns the conversation
/// state a toolset keeps for `sess`.
async fn state_root(
    store: &dyn Store,
    sess: &Lineage,
    kind: &str,
    err_owner: &str,
) -> Result<String> {
    let mut root = sess.id.clone();
    if !sess.parent_id.is_empty() {
        root = sess.parent_id.clone();
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(root.clone()) {
                return Err(err(err_owner));
            }
            let parent = store
                .get_session(&root)
                .await
                .map_err(|e| err(format!("resolve {kind} root: {e}")))?;
            if parent.parent_id.is_empty() {
                break;
            }
            root = parent.parent_id;
        }
    }
    // Delegated children need not have the protocol origin of their root.
    if root == sess.id {
        store
            .get_session_by_origin(&root, &sess.origin)
            .await
            .map_err(|e| err(format!("{kind} root unavailable: {e}")))?;
    }
    Ok(root)
}

/// Go `thoughtAppender`: binds the caller's think toolsets to the
/// conversation's scratchpads.
pub(crate) struct ThoughtAppender {
    store: Arc<dyn Store>,
    owners: Vec<(Arc<ThinkToolSet>, String)>,
    session_id: String,
    agent_name: String,
    /// Resolved once per batch when there is a think toolset to serve.
    root: Option<std::result::Result<String, String>>,
}

impl ThoughtAppender {
    pub(crate) async fn bind(store: Arc<dyn Store>, sess: &SharedSession, caller: &Agent) -> Self {
        let extras = sess.read().unwrap().extra_tool_sets.0.clone();
        let lineage = Lineage::of(sess);
        // Go `thinkOwners`.
        let owners = toolset_owners::<ThinkToolSet>(caller, &extras);
        // Go `thoughtRoot`: resolved once per batch.
        let root = if !owners.is_empty() && store.think_scratchpad_store().is_some() {
            Some(
                state_root(store.as_ref(), &lineage, "think", ERR_SCRATCHPAD_OWNER)
                    .await
                    .map_err(|e| e.to_string()),
            )
        } else {
            None
        };
        Self {
            store,
            owners,
            session_id: lineage.id,
            agent_name: caller.name().to_string(),
            root,
        }
    }
}

#[async_trait]
impl ScratchpadAppender for ThoughtAppender {
    async fn append_thought(
        &self,
        ctx: &Context,
        owner: &(dyn Any + Send + Sync),
        thought: &str,
    ) -> Result<Vec<String>> {
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let key = owner
            .downcast_ref::<ScratchpadOwner>()
            .and_then(|o| {
                self.owners
                    .iter()
                    .find(|(ts, _)| std::ptr::eq(ts.scratchpad_owner(), o))
            })
            .map(|(_, k)| k.clone())
            .ok_or_else(|| err("unknown think scratchpad owner"))?;
        let Some(store) = self.store.think_scratchpad_store() else {
            return Err(err("session store does not support think scratchpads"));
        };
        let root = match &self.root {
            Some(Ok(root)) => root,
            Some(Err(e)) => return Err(err(e)),
            None => return Err(err(ERR_SCRATCHPAD_OWNER)),
        };
        store
            .append_thought(
                ctx,
                root,
                &ScratchpadKey {
                    session_id: self.session_id.clone(),
                    agent_name: self.agent_name.clone(),
                    toolset_key: key,
                },
                thought,
            )
            .await
    }
}

/// Go `conversationTodoLists`.
pub(crate) struct ConversationTodoLists {
    store: Arc<dyn Store>,
    owners: Vec<(Arc<TodoToolSet>, String)>,
    sess: SharedSession,
    session_id: String,
    agent_name: String,
    /// The single todo toolset's history, when there is exactly one.
    seed_from_history: bool,
    seed: OnceLock<List>,
    /// Go `rootMu` + `root`: only a resolved root is kept (a failure may be
    /// transient).
    root: tokio::sync::Mutex<Option<String>>,
}

impl ConversationTodoLists {
    /// Go `todoLists` / `bindTodoLists`: `None` when the store cannot keep
    /// lists or no todo toolset keeps its list with the conversation.
    pub(crate) fn bind_todo_lists(
        store: Arc<dyn Store>,
        sess: &SharedSession,
        caller: &Agent,
    ) -> Option<Arc<dyn ConversationLists>> {
        store.todo_list_store()?;
        let (session_id, extras) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.extra_tool_sets.0.clone())
        };
        let all = toolset_owners::<TodoToolSet>(caller, &extras);
        let seed_from_history = all.len() == 1;
        let owners: Vec<_> = all
            .into_iter()
            .filter(|(ts, _)| !ts.keeps_own_list())
            .collect();
        if owners.is_empty() {
            return None;
        }
        Some(Arc::new(Self {
            store,
            owners,
            sess: sess.clone(),
            session_id,
            agent_name: caller.name().to_string(),
            seed_from_history,
            seed: OnceLock::new(),
            root: tokio::sync::Mutex::new(None),
        }))
    }

    /// Go `rootID`: resolved on the first call that needs it, since that
    /// loads stored sessions.
    async fn root_id(&self) -> Result<String> {
        let mut root = self.root.lock().await;
        if let Some(r) = root.as_ref() {
            return Ok(r.clone());
        }
        let lineage = Lineage::of(&self.sess);
        let resolved =
            state_root(self.store.as_ref(), &lineage, "todo", ERR_TODO_LIST_OWNER).await?;
        *root = Some(resolved.clone());
        Ok(resolved)
    }

    async fn key(
        &self,
        ctx: &Context,
        owner: &(dyn Any + Send + Sync),
    ) -> Result<(String, TodoListKey)> {
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let toolset_key = owner
            .downcast_ref::<ListOwner>()
            .and_then(|o| {
                self.owners
                    .iter()
                    .find(|(ts, _)| std::ptr::eq(ts.list_owner(), o))
            })
            .map(|(_, k)| k.clone())
            .ok_or_else(|| err("unknown todo list owner"))?;
        let root = self.root_id().await?;
        Ok((
            root,
            TodoListKey {
                session_id: self.session_id.clone(),
                agent_name: self.agent_name.clone(),
                toolset_key,
            },
        ))
    }

    /// Go `seeded`: a list never written starts from what the
    /// conversation's history last showed, so a branch, a fork or a
    /// conversation recorded before lists were stored keeps its IDs.
    fn seeded(&self, list: List) -> List {
        if list.last_id != 0 || !list.todos.is_empty() {
            return list;
        }
        self.seed
            .get_or_init(|| {
                if !self.seed_from_history {
                    return List::default();
                }
                todo_list_from_history(&self.sess.read().unwrap(), &self.agent_name)
            })
            .clone()
    }
}

#[async_trait]
impl ConversationLists for ConversationTodoLists {
    async fn update_todo_list(
        &self,
        ctx: &Context,
        owner: &(dyn Any + Send + Sync),
        update: ListUpdate<'_>,
    ) -> Result<List> {
        let (root, key) = self.key(ctx, owner).await?;
        let lists = self.store.todo_list_store().expect("checked at bind");
        lists
            .update_todo_list(
                ctx,
                &root,
                &key,
                Box::new(move |list| update(self.seeded(list))),
            )
            .await
    }

    async fn read_todo_list(&self, ctx: &Context, owner: &(dyn Any + Send + Sync)) -> Result<List> {
        let (root, key) = self.key(ctx, owner).await?;
        let lists = self.store.todo_list_store().expect("checked at bind");
        Ok(self.seeded(lists.read_todo_list(ctx, &root, &key).await?))
    }
}

/// Go `todoListFromHistory`: the newest of `agent_name`'s todo results in
/// `sess`, its sub-sessions aside (IDs only grow; results may be out of
/// order).
pub(crate) fn todo_list_from_history(sess: &Session, agent_name: &str) -> List {
    let mut list = List::default();
    let mut todo_calls: HashMap<String, bool> = HashMap::new();
    for msg in sess.messages.iter().filter_map(|i| i.message.as_ref()) {
        if msg.agent_name != agent_name {
            continue;
        }
        let m = &msg.message;
        match m.role {
            MessageRole::Assistant => {
                for call in &m.tool_calls {
                    todo_calls.insert(call.id.clone(), is_todo_tool(&call.function.name));
                }
            }
            MessageRole::Tool => {
                if !todo_calls.get(&m.tool_call_id).copied().unwrap_or(false) || m.is_error {
                    continue;
                }
                let Some(todos) = decode_result_meta::<Vec<Todo>>(m.tool_result_meta.as_ref())
                else {
                    continue;
                };
                let last = highest_todo_id(&todos);
                if last >= list.last_id {
                    list = List {
                        todos,
                        last_id: last,
                    };
                }
            }
            _ => {}
        }
    }
    list
}

/// Go `highestTodoID`.
fn highest_todo_id(todos: &[Todo]) -> i64 {
    todos
        .iter()
        .filter_map(|t| t.id.strip_prefix("todo_")?.parse::<i64>().ok())
        .max()
        .unwrap_or(0)
        .max(0)
}

/// Go `isTodoTool`.
fn is_todo_tool(name: &str) -> bool {
    matches!(
        name,
        TOOL_NAME_CREATE_TODO
            | TOOL_NAME_CREATE_TODOS
            | TOOL_NAME_UPDATE_TODOS
            | TOOL_NAME_LIST_TODOS
    )
}
