//! Port of `pkg/tools/builtin/todo` (+ `todo/types`). Tool-name constants are
//! frozen API.
//!
//! Deviations from Go:
//! - `todo/types` lives in `ruagent_core::tools::todo` so the runtime can
//!   offer `ConversationLists` through `ToolRuntime::todo_lists`; `Todo`,
//!   `List` and `ConversationLists` are re-exported here.
//! - `annotateTodoSpan` (OTel span attributes) has no Rust tracing
//!   counterpart in the tools crate.
//! - Go's `WithStorage(nil)` panics; a Rust `Arc` cannot be null, so the
//!   option simply does not exist.
//! - Go's `Storage` methods thread a `context.Context` for future persistent
//!   backends; the Rust trait is sync and context-free.
//! - Go's `ToolSet.Instructions` is served through the `Instructable`
//!   capability, as everywhere else in ruagent-tools.

use std::any::{Any, TypeId};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use ruagent_config::latest::Toolset;
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Capability, Tool, ToolAnnotations, ToolCallResult, ToolRuntime, ToolSet,
};
use ruagent_core::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::new_runtime_handler;

/// Go `types.ToolNameCreateTodo`.
pub const TOOL_NAME_CREATE_TODO: &str = "create_todo";
/// Go `types.ToolNameCreateTodos`.
pub const TOOL_NAME_CREATE_TODOS: &str = "create_todos";
/// Go `types.ToolNameListTodos`.
pub const TOOL_NAME_LIST_TODOS: &str = "list_todos";
/// Go `types.ToolNameUpdateTodos`.
pub const TOOL_NAME_UPDATE_TODOS: &str = "update_todos";

pub use ruagent_core::tools::todo::{ConversationLists, List, Todo};

/// Go `Storage`.
pub trait TodoStorage: Send + Sync {
    /// Go `Add`.
    fn add(&self, todo: Todo);
    /// Go `All`: a copy of all todo items.
    fn all(&self) -> Vec<Todo>;
    /// Go `Len`.
    fn len(&self) -> usize;
    /// Go has no `IsEmpty`; clippy's `len_without_is_empty` requires it.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Go `FindByID`: the index of the todo with the given ID; Go returns -1
    /// when absent, Rust an `Option`.
    fn find_by_id(&self, id: &str) -> Option<usize>;
    /// Go `Update`: modifies the todo at the given index. Boxed (not
    /// generic) so the trait stays dyn-compatible, as Go's interface is.
    fn update(&self, index: usize, f: Box<dyn FnOnce(Todo) -> Todo>);
    /// Go `Clear`.
    fn clear(&self);
}

/// Go `MemoryTodoStorage` (backed by `concurrent.Slice`).
#[derive(Default)]
pub struct MemoryTodoStorage {
    todos: Mutex<Vec<Todo>>,
}

impl MemoryTodoStorage {
    /// Go `NewMemoryTodoStorage`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

impl TodoStorage for MemoryTodoStorage {
    fn add(&self, todo: Todo) {
        self.todos.lock().unwrap().push(todo);
    }
    fn all(&self) -> Vec<Todo> {
        self.todos.lock().unwrap().clone()
    }
    fn len(&self) -> usize {
        self.todos.lock().unwrap().len()
    }
    fn find_by_id(&self, id: &str) -> Option<usize> {
        self.todos.lock().unwrap().iter().position(|t| t.id == id)
    }
    fn update(&self, index: usize, f: Box<dyn FnOnce(Todo) -> Todo>) {
        let mut todos = self.todos.lock().unwrap();
        if let Some(slot) = todos.get_mut(index) {
            let old = std::mem::take(slot);
            *slot = f(old);
        }
    }
    fn clear(&self) {
        self.todos.lock().unwrap().clear();
    }
}

/// Go `CreateTodoArgs`.
#[derive(Deserialize)]
pub struct CreateTodoArgs {
    /// Go jsonschema tag: `Description of the todo item`.
    pub description: String,
}

/// Go `CreateTodosArgs`.
#[derive(Deserialize)]
pub struct CreateTodosArgs {
    /// Go jsonschema tag: `Descriptions of the todo items`.
    pub descriptions: Vec<String>,
}

/// Go `Update`.
#[derive(Clone, Serialize, Deserialize)]
pub struct Update {
    /// Go jsonschema tag: `ID of the todo item`.
    pub id: String,
    /// Go jsonschema tag: `New status (pending, in-progress, completed)`.
    pub status: String,
}

/// Go `UpdateTodosArgs`.
#[derive(Deserialize)]
pub struct UpdateTodosArgs {
    /// Go jsonschema tag: `List of todo updates`.
    pub updates: Vec<Update>,
}

/// Go `CreateTodoOutput`.
#[derive(Serialize, Deserialize)]
pub struct CreateTodoOutput {
    /// Go jsonschema tag: `The created todo item`.
    pub created: Todo,
    /// Go jsonschema tag: `Current state of all todo items`.
    #[serde(rename = "all_todos")]
    pub all_todos: Vec<Todo>,
    /// Go jsonschema tag: `Reminder about incomplete todos that still need to be completed` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reminder: String,
}

/// Go `CreateTodosOutput`.
#[derive(Serialize, Deserialize)]
pub struct CreateTodosOutput {
    /// Go jsonschema tag: `List of created todo items`.
    pub created: Vec<Todo>,
    /// Go jsonschema tag: `Current state of all todo items`.
    #[serde(rename = "all_todos")]
    pub all_todos: Vec<Todo>,
    /// Go jsonschema tag: `Reminder about incomplete todos that still need to be completed` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reminder: String,
}

/// Go `UpdateTodosOutput`. `all_todos` mirrors Go's `json:"all_todos"` on a
/// nil slice: the all-not-found error path serialises it as `null`.
#[derive(Serialize, Deserialize)]
pub struct UpdateTodosOutput {
    /// Go jsonschema tag: `List of successfully updated todos` (`omitempty`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updated: Vec<Update>,
    /// Go jsonschema tag: `IDs of todos that were not found` (`omitempty`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_found: Vec<String>,
    /// Go jsonschema tag: `Current state of all todo items`.
    #[serde(rename = "all_todos")]
    pub all_todos: Option<Vec<Todo>>,
    /// Go jsonschema tag: `Reminder about incomplete todos that still need to be completed` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reminder: String,
}

/// Go `ListTodosOutput`.
#[derive(Serialize, Deserialize)]
pub struct ListTodosOutput {
    /// Go jsonschema tag: `List of all current todo items`.
    pub todos: Vec<Todo>,
    /// Go jsonschema tag: `Reminder about incomplete todos that still need to be completed` (`omitempty`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reminder: String,
}

/// Go `ConversationListsEnabled` (`conversation_lists.go`,
/// `conversation_lists_small.go`): false only in the small browser build, to
/// fit its size budget; a browser session builds its own toolsets, so their
/// lists are its own.
pub const CONVERSATION_LISTS_ENABLED: bool =
    !cfg!(all(target_family = "wasm", feature = "wasm_small"));

/// Conversation-list owner key: one per toolset, nonzero size so distinct
/// toolsets have distinct addresses (Go keys on the `*ToolSet`).
pub struct ListOwner {
    _byte: u8,
}

/// Go `todoHandler`.
struct TodoHandler {
    owner: Arc<ListOwner>,
    storage: Arc<dyn TodoStorage>,
    own_storage: bool,
    next_id: AtomicI64,
}

impl TodoHandler {
    fn new(storage: Arc<dyn TodoStorage>, own_storage: bool) -> Self {
        Self {
            owner: Arc::new(ListOwner { _byte: 0 }),
            storage,
            own_storage,
            next_id: AtomicI64::new(0),
        }
    }

    /// Go `conversationLists`: the conversation's lists when the runtime
    /// keeps them for this toolset.
    fn conversation_lists<'a>(&self, rt: &'a dyn ToolRuntime) -> Option<&'a dyn ConversationLists> {
        if !CONVERSATION_LISTS_ENABLED || self.own_storage || !rt.supports(Capability::TodoLists) {
            return None;
        }
        rt.todo_lists()
    }

    /// Go `addToList`.
    async fn add_to_list(
        &self,
        ctx: &Context,
        lists: &dyn ConversationLists,
        descriptions: &[String],
    ) -> Result<(Vec<Todo>, Vec<Todo>)> {
        let mut created = Vec::with_capacity(descriptions.len());
        let list = lists
            .update_todo_list(
                ctx,
                self.owner.as_ref(),
                Box::new(|mut list: List| {
                    for desc in descriptions {
                        list.last_id += 1;
                        let todo = Todo {
                            id: format!("todo_{}", list.last_id),
                            description: desc.clone(),
                            status: "pending".to_string(),
                        };
                        list.todos.push(todo.clone());
                        created.push(todo);
                    }
                    Ok(list)
                }),
            )
            .await?;
        Ok((created, list.todos))
    }

    /// Go `updateInList`.
    async fn update_in_list(
        &self,
        ctx: &Context,
        lists: &dyn ConversationLists,
        updates: &[Update],
        updated: &mut Vec<Update>,
        not_found: &mut Vec<String>,
    ) -> Result<Vec<Todo>> {
        let list = lists
            .update_todo_list(
                ctx,
                self.owner.as_ref(),
                Box::new(|mut list: List| {
                    updated.clear();
                    not_found.clear();
                    for u in updates {
                        match list.todos.iter_mut().find(|t| t.id == u.id) {
                            None => not_found.push(u.id.clone()),
                            Some(t) => {
                                t.status = u.status.clone();
                                updated.push(u.clone());
                            }
                        }
                    }
                    Ok(list)
                }),
            )
            .await?;
        Ok(list.todos)
    }

    /// Go `addTodo`.
    fn add_todo(&self, description: &str) -> Todo {
        let todo = Todo {
            id: format!("todo_{}", self.next_id.fetch_add(1, Ordering::SeqCst) + 1),
            description: description.to_string(),
            status: "pending".to_string(),
        };
        self.storage.add(todo.clone());
        todo
    }

    /// Go `createTodo`.
    async fn create_todo(
        &self,
        ctx: &Context,
        params: CreateTodoArgs,
        rt: &dyn ToolRuntime,
    ) -> ToolCallResult {
        let (created, all) = if let Some(lists) = self.conversation_lists(rt) {
            match self
                .add_to_list(ctx, lists, std::slice::from_ref(&params.description))
                .await
            {
                Ok((mut added, all)) => (added.remove(0), all),
                Err(e) => return ToolCallResult::error(e.to_string()),
            }
        } else {
            (self.add_todo(&params.description), self.storage.all())
        };
        json_result(
            &CreateTodoOutput {
                created,
                all_todos: all.clone(),
                reminder: incomplete_reminder(&all),
            },
            &all,
        )
    }

    /// Go `createTodos`.
    async fn create_todos(
        &self,
        ctx: &Context,
        params: CreateTodosArgs,
        rt: &dyn ToolRuntime,
    ) -> ToolCallResult {
        let (created, all) = if let Some(lists) = self.conversation_lists(rt) {
            match self.add_to_list(ctx, lists, &params.descriptions).await {
                Ok(v) => v,
                Err(e) => return ToolCallResult::error(e.to_string()),
            }
        } else {
            let created = params
                .descriptions
                .iter()
                .map(|d| self.add_todo(d))
                .collect();
            (created, self.storage.all())
        };
        json_result(
            &CreateTodosOutput {
                created,
                all_todos: all.clone(),
                reminder: incomplete_reminder(&all),
            },
            &all,
        )
    }

    /// Go `updateTodos`.
    async fn update_todos(
        &self,
        ctx: &Context,
        params: UpdateTodosArgs,
        rt: &dyn ToolRuntime,
    ) -> ToolCallResult {
        let mut updated: Vec<Update> = Vec::new();
        let mut not_found: Vec<String> = Vec::new();
        let all = if let Some(lists) = self.conversation_lists(rt) {
            match self
                .update_in_list(ctx, lists, &params.updates, &mut updated, &mut not_found)
                .await
            {
                Ok(all) => all,
                Err(e) => return ToolCallResult::error(e.to_string()),
            }
        } else {
            for u in &params.updates {
                match self.storage.find_by_id(&u.id) {
                    None => not_found.push(u.id.clone()),
                    Some(idx) => {
                        let status = u.status.clone();
                        self.storage.update(
                            idx,
                            Box::new(move |mut t| {
                                t.status = status;
                                t
                            }),
                        );
                        updated.push(u.clone());
                    }
                }
            }
            self.storage.all()
        };

        if !not_found.is_empty() && updated.is_empty() {
            // Go: the partially-filled result is serialised with IsError.
            let mut res = json_result(
                &UpdateTodosOutput {
                    updated: Vec::new(),
                    not_found,
                    all_todos: None,
                    reminder: String::new(),
                },
                &all,
            );
            res.is_error = true;
            return res;
        }

        json_result(
            &UpdateTodosOutput {
                updated,
                not_found,
                all_todos: Some(all.clone()),
                reminder: incomplete_reminder(&all),
            },
            &all,
        )
    }

    /// Go `listTodos`.
    async fn list_todos(&self, ctx: &Context, rt: &dyn ToolRuntime) -> ToolCallResult {
        let all = if let Some(lists) = self.conversation_lists(rt) {
            match lists.read_todo_list(ctx, self.owner.as_ref()).await {
                Ok(list) => list.todos,
                Err(e) => return ToolCallResult::error(e.to_string()),
            }
        } else {
            self.storage.all()
        };
        json_result(
            &ListTodosOutput {
                todos: all.clone(),
                reminder: incomplete_reminder(&all),
            },
            &all,
        )
    }
}

/// Go `jsonResult`: JSON-serialised output plus the list as Meta.
fn json_result(v: &impl Serialize, all: &[Todo]) -> ToolCallResult {
    match serde_json::to_string(v) {
        Ok(output) => ToolCallResult {
            output,
            meta: serde_json::to_value(all).ok(),
            ..Default::default()
        },
        Err(e) => ToolCallResult::error(format!("marshaling todo output: {e}")),
    }
}

/// Go `incompleteReminder`.
fn incomplete_reminder(all: &[Todo]) -> String {
    let render = |status: &str| -> Vec<String> {
        all.iter()
            .filter(|t| t.status == status)
            .map(|t| format!("[{}] {}", t.id, t.description))
            .collect()
    };
    let pending = render("pending");
    let in_progress = render("in-progress");
    if pending.is_empty() && in_progress.is_empty() {
        return String::new();
    }
    let mut b = String::from("The following todos are still incomplete and MUST be completed:");
    for s in in_progress {
        b.push_str(" (in-progress) ");
        b.push_str(&s);
    }
    for s in pending {
        b.push_str(" (pending) ");
        b.push_str(&s);
    }
    b
}

/// Go `ToolSet`.
pub struct TodoToolSet {
    handler: Arc<TodoHandler>,
}

/// Go `newSharedTodoTool` (`sync.OnceValue(NewShared)`): one list for every
/// conversation and agent using it.
static SHARED: OnceLock<Arc<TodoToolSet>> = OnceLock::new();

impl TodoToolSet {
    fn build(storage: Arc<dyn TodoStorage>, own_storage: bool) -> Arc<Self> {
        Arc::new(Self {
            handler: Arc::new(TodoHandler::new(storage, own_storage)),
        })
    }

    /// Go `New()` with the default memory storage: the list follows the
    /// conversation when the runtime offers lists.
    pub fn new() -> Arc<Self> {
        Self::build(MemoryTodoStorage::new(), false)
    }

    /// Go `New(WithStorage(storage))`: the list stays in `storage`.
    pub fn with_storage(storage: Arc<dyn TodoStorage>) -> Arc<Self> {
        Self::build(storage, true)
    }

    /// Go `newSharedTodoTool()`: the process-wide `shared: true` set.
    pub fn shared() -> Arc<Self> {
        SHARED.get_or_init(Self::new_shared).clone()
    }

    /// Go `NewShared`: a toolset that keeps its list itself, for every
    /// conversation and agent using it.
    pub fn new_shared() -> Arc<Self> {
        Self::build(MemoryTodoStorage::new(), true)
    }

    /// Go `KeepsOwnList`: whether the toolset keeps its list itself (shared,
    /// or built with a storage) instead of with the conversation.
    pub fn keeps_own_list(&self) -> bool {
        self.handler.own_storage
    }

    /// The owner token this toolset hands to
    /// [`ConversationLists`]; a host maps it back to the toolset (Go keys
    /// the lists on the `*ToolSet` itself).
    pub fn list_owner(&self) -> &ListOwner {
        &self.handler.owner
    }

    /// Go `CreateToolSet`.
    pub fn create(toolset: &Toolset) -> Result<Arc<Self>> {
        if toolset.shared {
            Ok(Self::shared())
        } else {
            Ok(Self::new())
        }
    }
}

impl Default for TodoToolSet {
    fn default() -> Self {
        Self {
            handler: Arc::new(TodoHandler::new(MemoryTodoStorage::new(), false)),
        }
    }
}

impl Instructable for TodoToolSet {
    fn instructions(&self) -> String {
        r#"## Todo Tools

Track task progress with todos:
- Create todos for each major step before starting complex work (prefer batch create_todos)
- Update status to "in-progress" before starting, "completed" immediately after finishing
- Every todo MUST be marked "completed" before your final response
- Batch multiple updates in a single update_todos call
- Never leave todos pending or in-progress when done"#
            .to_string()
    }
}

/// Go `tools.MustSchemaFor[CreateTodoArgs]()`.
pub fn create_todo_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "description": {"type": "string", "description": "Description of the todo item"}
        },
        "required": ["description"]
    })
}

/// Go `tools.MustSchemaFor[CreateTodosArgs]()`.
pub fn create_todos_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "descriptions": {"type": "array", "items": {"type": "string"}, "description": "Descriptions of the todo items"}
        },
        "required": ["descriptions"]
    })
}

/// Go `tools.MustSchemaFor[UpdateTodosArgs]()`.
pub fn update_todos_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "updates": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string", "description": "ID of the todo item"},
                        "status": {"type": "string", "description": "New status (pending, in-progress, completed)"}
                    },
                    "required": ["id", "status"]
                },
                "description": "List of todo updates"
            }
        },
        "required": ["updates"]
    })
}

fn todo_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {"type": "string", "description": "ID of the todo item"},
            "description": {"type": "string", "description": "Description of the todo item"},
            "status": {"type": "string", "description": "Status of the todo item (pending, in-progress, completed)"}
        },
        "required": ["id", "description", "status"]
    })
}

fn reminders_schema() -> Value {
    json!({"type": "string", "description": "Reminder about incomplete todos that still need to be completed"})
}

/// Go `tools.MustSchemaFor[CreateTodoOutput]()`.
pub fn create_todo_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "created": todo_schema(),
            "all_todos": {"type": "array", "items": todo_schema()},
            "reminder": reminders_schema()
        },
        "required": ["created", "all_todos"]
    })
}

/// Go `tools.MustSchemaFor[CreateTodosOutput]()`.
pub fn create_todos_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "created": {"type": "array", "items": todo_schema()},
            "all_todos": {"type": "array", "items": todo_schema()},
            "reminder": reminders_schema()
        },
        "required": ["created", "all_todos"]
    })
}

/// Go `tools.MustSchemaFor[UpdateTodosOutput]()`.
pub fn update_todos_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "updated": {"type": "array", "items": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "ID of the todo item"},
                    "status": {"type": "string", "description": "New status (pending, in-progress, completed)"}
                }
            }},
            "not_found": {"type": "array", "items": {"type": "string"}},
            "all_todos": {"type": "array", "items": todo_schema()},
            "reminder": reminders_schema()
        },
        "required": ["all_todos"]
    })
}

/// Go `tools.MustSchemaFor[ListTodosOutput]()`.
pub fn list_todos_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "todos": {"type": "array", "items": todo_schema()},
            "reminder": reminders_schema()
        },
        "required": ["todos"]
    })
}

#[async_trait]
impl ToolSet for TodoToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let h = self.handler.clone();
        let create = {
            let h = h.clone();
            new_runtime_handler(create_todo_schema(), move |ctx, a: CreateTodoArgs, rt| {
                let h = h.clone();
                Box::pin(async move { Ok(h.create_todo(ctx, a, rt).await) })
            })
        };
        let create_all = {
            let h = h.clone();
            new_runtime_handler(create_todos_schema(), move |ctx, a: CreateTodosArgs, rt| {
                let h = h.clone();
                Box::pin(async move { Ok(h.create_todos(ctx, a, rt).await) })
            })
        };
        let update = {
            let h = h.clone();
            new_runtime_handler(update_todos_schema(), move |ctx, a: UpdateTodosArgs, rt| {
                let h = h.clone();
                Box::pin(async move { Ok(h.update_todos(ctx, a, rt).await) })
            })
        };
        let list = {
            let h = h.clone();
            new_runtime_handler(Value::Null, move |ctx, _a: EmptyArgs, rt| {
                let h = h.clone();
                Box::pin(async move { Ok(h.list_todos(ctx, rt).await) })
            })
        };
        let title = |t: &str| ToolAnnotations {
            read_only_hint: Some(true),
            title: t.into(),
            ..Default::default()
        };
        Ok(vec![
            Tool {
                name: TOOL_NAME_CREATE_TODO.into(),
                category: "todo".into(),
                // Go: "Technically not read-only but has practically no destructive side effects."
                description: "Create a new todo item with a description".into(),
                parameters: create_todo_schema(),
                output_schema: create_todo_output_schema(),
                handler: Some(create),
                annotations: title("Create TODO"),
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_CREATE_TODOS.into(),
                category: "todo".into(),
                description: "Create a list of new todo items with descriptions".into(),
                parameters: create_todos_schema(),
                output_schema: create_todos_output_schema(),
                handler: Some(create_all),
                annotations: title("Create TODOs"),
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_UPDATE_TODOS.into(),
                category: "todo".into(),
                description: "Update the status of one or more todo item(s)".into(),
                parameters: update_todos_schema(),
                output_schema: update_todos_output_schema(),
                handler: Some(update),
                annotations: title("Update TODOs"),
                ..Default::default()
            },
            Tool {
                // Go leaves `Parameters` unset; the provider schema conversion
                // normalises null to an empty object.
                name: TOOL_NAME_LIST_TODOS.into(),
                category: "todo".into(),
                description: "List all current todos with their status".into(),
                output_schema: list_todos_output_schema(),
                handler: Some(list),
                annotations: title("List TODOs"),
                ..Default::default()
            },
        ])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

/// Go `listTodos` takes no arguments.
#[derive(Deserialize)]
struct EmptyArgs {}

#[cfg(test)]
#[path = "todo_tests.rs"]
mod tests;
