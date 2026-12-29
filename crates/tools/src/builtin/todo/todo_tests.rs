//! Port of `pkg/tools/builtin/todo/todo_test.go` and `compatibility_test.go`,
//! 1:1. `TestTodoTool_WithStorage_NilPanics` has no Rust counterpart: an
//! `Arc` cannot be null.

use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;

use ruagent_core::schema::schema_to_map;
use ruagent_core::tools::todo::ListUpdate;
use ruagent_core::tools::{NoopRuntime, ToolCallResult};

use super::*;

/// Go `requireMeta`: asserts that result.Meta is a []Todo of the expected
/// length.
fn require_meta(result: &ToolCallResult, expected_len: usize) {
    let meta_todos = result
        .meta
        .as_ref()
        .and_then(Value::as_array)
        .expect("Meta should be an array of todos");
    assert_eq!(meta_todos.len(), expected_len);
}

async fn create(tool: &TodoToolSet, description: &str) -> ToolCallResult {
    tool.handler
        .create_todo(
            &Context::background(),
            CreateTodoArgs {
                description: description.to_string(),
            },
            &NoopRuntime,
        )
        .await
}

/// Go `TestTodoTool_DisplayNames`.
#[tokio::test]
async fn todo_tool_display_names() {
    let tool = TodoToolSet::new();
    let all = tool.tools(&Context::background()).await.unwrap();
    assert!(!all.is_empty());
    for tool in all {
        let display = tool.display_name();
        assert!(!display.is_empty());
        assert_ne!(tool.name, display);
    }
}

/// Go `TestTodoTool_CreateTodo`.
#[tokio::test]
async fn todo_tool_create_todo() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    let result = create(&tool, "Test todo item").await;

    let output: CreateTodoOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output.created.id, "todo_1");
    assert_eq!(output.created.description, "Test todo item");
    assert_eq!(output.created.status, "pending");

    // Full state is included in the response
    assert_eq!(output.all_todos.len(), 1);
    assert_eq!(output.all_todos[0].id, "todo_1");
    assert!(output.reminder.contains("todo_1"));

    assert_eq!(storage.len(), 1);
    require_meta(&result, 1);
}

/// Go `TestTodoTool_CreateTodos`.
#[tokio::test]
async fn todo_tool_create_todos() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    let result = tool
        .handler
        .create_todos(
            &Context::background(),
            CreateTodosArgs {
                descriptions: vec![
                    "First".to_string(),
                    "Second".to_string(),
                    "Third".to_string(),
                ],
            },
            &NoopRuntime,
        )
        .await;

    let output: CreateTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output.created.len(), 3);
    assert_eq!(output.created[0].id, "todo_1");
    assert_eq!(output.created[0].description, "First");
    assert_eq!(output.created[0].status, "pending");
    assert_eq!(output.created[1].id, "todo_2");
    assert_eq!(output.created[2].id, "todo_3");

    // Full state included in response
    assert_eq!(output.all_todos.len(), 3);
    assert!(output.reminder.contains("todo_1"));
    assert!(output.reminder.contains("todo_2"));
    assert!(output.reminder.contains("todo_3"));

    assert_eq!(storage.len(), 3);
    require_meta(&result, 3);

    // A second call continues the ID sequence and includes all 4 items
    let result = tool
        .handler
        .create_todos(
            &Context::background(),
            CreateTodosArgs {
                descriptions: vec!["Last".to_string()],
            },
            &NoopRuntime,
        )
        .await;
    assert!(!result.is_error);

    let output: CreateTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output.created.len(), 1);
    assert_eq!(output.created[0].id, "todo_4");
    assert_eq!(output.all_todos.len(), 4);
    assert_eq!(storage.len(), 4);
    require_meta(&result, 4);
}

/// Go `TestTodoTool_ListTodos`.
#[tokio::test]
async fn todo_tool_list_todos() {
    let tool = TodoToolSet::new();

    let descs = ["First", "Second", "Third"];
    for d in descs {
        assert!(!create(&tool, d).await.is_error);
    }

    let result = tool
        .handler
        .list_todos(&Context::background(), &NoopRuntime)
        .await;

    let output: ListTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output.todos.len(), 3);
    for (i, d) in descs.iter().enumerate() {
        assert_eq!(&output.todos[i].description, d);
        assert_eq!(output.todos[i].status, "pending");
    }

    // All pending, so reminder should list all of them
    assert!(output.reminder.contains("todo_1"));
    assert!(output.reminder.contains("todo_2"));
    assert!(output.reminder.contains("todo_3"));

    require_meta(&result, 3);
}

/// Go `TestTodoTool_ListTodos_Empty`.
#[tokio::test]
async fn todo_tool_list_todos_empty() {
    let tool = TodoToolSet::new();

    let result = tool
        .handler
        .list_todos(&Context::background(), &NoopRuntime)
        .await;

    let output: ListTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert!(output.todos.is_empty());
    assert!(output.reminder.is_empty());

    require_meta(&result, 0);
}

/// Go `TestTodoTool_UpdateTodos`.
#[tokio::test]
async fn todo_tool_update_todos() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    tool.handler
        .create_todos(
            &Context::background(),
            CreateTodosArgs {
                descriptions: vec![
                    "First".to_string(),
                    "Second".to_string(),
                    "Third".to_string(),
                ],
            },
            &NoopRuntime,
        )
        .await;

    let result = tool
        .handler
        .update_todos(
            &Context::background(),
            UpdateTodosArgs {
                updates: vec![
                    Update {
                        id: "todo_1".into(),
                        status: "completed".into(),
                    },
                    Update {
                        id: "todo_3".into(),
                        status: "in-progress".into(),
                    },
                ],
            },
            &NoopRuntime,
        )
        .await;
    assert!(!result.is_error);

    let output: UpdateTodosOutput = serde_json::from_str(&result.output).unwrap();
    let updated = &output.updated;
    assert_eq!(updated.len(), 2);
    assert_eq!(updated[0].id, "todo_1");
    assert_eq!(updated[0].status, "completed");
    assert_eq!(updated[1].id, "todo_3");
    assert_eq!(updated[1].status, "in-progress");
    assert!(output.not_found.is_empty());

    // Full state included in response
    let all = output.all_todos.expect("all_todos present");
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].status, "completed");
    assert_eq!(all[1].status, "pending");
    assert_eq!(all[2].status, "in-progress");

    // Reminder should list incomplete todos
    assert!(output.reminder.contains("todo_2"));
    assert!(output.reminder.contains("todo_3"));
    assert!(!output.reminder.contains("todo_1")); // completed, should not appear

    let todos = storage.all();
    assert_eq!(todos.len(), 3);
    assert_eq!(todos[0].status, "completed");
    assert_eq!(todos[1].status, "pending");
    assert_eq!(todos[2].status, "in-progress");

    require_meta(&result, 3);
}

/// Go `TestTodoTool_UpdateTodos_PartialFailure`.
#[tokio::test]
async fn todo_tool_update_todos_partial_failure() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    tool.handler
        .create_todos(
            &Context::background(),
            CreateTodosArgs {
                descriptions: vec!["First".to_string(), "Second".to_string()],
            },
            &NoopRuntime,
        )
        .await;

    let result = tool
        .handler
        .update_todos(
            &Context::background(),
            UpdateTodosArgs {
                updates: vec![
                    Update {
                        id: "todo_1".into(),
                        status: "completed".into(),
                    },
                    Update {
                        id: "nonexistent".into(),
                        status: "completed".into(),
                    },
                ],
            },
            &NoopRuntime,
        )
        .await;
    assert!(!result.is_error);

    let output: UpdateTodosOutput = serde_json::from_str(&result.output).unwrap();
    let updated = &output.updated;
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].id, "todo_1");
    assert_eq!(output.not_found.len(), 1);
    assert_eq!(output.not_found[0], "nonexistent");

    // Reminder should mention the still-pending todo
    assert!(output.reminder.contains("todo_2"));

    let todos = storage.all();
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[0].status, "completed");
    assert_eq!(todos[1].status, "pending");
}

/// Go `TestTodoTool_UpdateTodos_AllNotFound`.
#[tokio::test]
async fn todo_tool_update_todos_all_not_found() {
    let tool = TodoToolSet::new();

    let result = tool
        .handler
        .update_todos(
            &Context::background(),
            UpdateTodosArgs {
                updates: vec![
                    Update {
                        id: "nonexistent1".into(),
                        status: "completed".into(),
                    },
                    Update {
                        id: "nonexistent2".into(),
                        status: "completed".into(),
                    },
                ],
            },
            &NoopRuntime,
        )
        .await;
    assert!(result.is_error);

    let output: UpdateTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert!(output.updated.is_empty());
    assert_eq!(output.not_found.len(), 2);
    assert_eq!(output.not_found[0], "nonexistent1");
    assert_eq!(output.not_found[1], "nonexistent2");
}

/// Go `TestTodoTool_UpdateTodos_AllCompleted_NoAutoRemoval`.
#[tokio::test]
async fn todo_tool_update_todos_all_completed_no_auto_removal() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    tool.handler
        .create_todos(
            &Context::background(),
            CreateTodosArgs {
                descriptions: vec!["First".to_string(), "Second".to_string()],
            },
            &NoopRuntime,
        )
        .await;

    let result = tool
        .handler
        .update_todos(
            &Context::background(),
            UpdateTodosArgs {
                updates: vec![
                    Update {
                        id: "todo_1".into(),
                        status: "completed".into(),
                    },
                    Update {
                        id: "todo_2".into(),
                        status: "completed".into(),
                    },
                ],
            },
            &NoopRuntime,
        )
        .await;
    assert!(!result.is_error);

    let output: UpdateTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output.updated.len(), 2);
    assert!(output.reminder.is_empty()); // no reminder when all completed

    // Full state shows both items as completed
    let all = output.all_todos.expect("all_todos present");
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].status, "completed");
    assert_eq!(all[1].status, "completed");

    // Todos remain in storage (no auto-clear on completion)
    assert_eq!(storage.len(), 2);
    require_meta(&result, 2);
}

/// Go `TestTodoTool_WithStorage`.
#[tokio::test]
async fn todo_tool_with_storage() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    assert!(!create(&tool, "Test item").await.is_error);

    assert_eq!(storage.len(), 1);
    assert_eq!(storage.all()[0].description, "Test item");
}

/// Go `TestTodoTool_OutputSchema`.
#[tokio::test]
async fn todo_tool_output_schema() {
    let tool = TodoToolSet::new();
    let all_tools = tool.tools(&Context::background()).await.unwrap();
    assert!(!all_tools.is_empty());
    for tool in all_tools {
        assert!(!tool.output_schema.is_null());
    }
}

/// Go `TestTodoTool_ParametersAreObjects`.
#[tokio::test]
async fn todo_tool_parameters_are_objects() {
    let tool = TodoToolSet::new();
    let all_tools = tool.tools(&Context::background()).await.unwrap();
    assert!(!all_tools.is_empty());
    for tool in all_tools {
        let m = schema_to_map(&tool.parameters).unwrap();
        assert_eq!(m.get("type").and_then(Value::as_str), Some("object"));
    }
}

/// Go `TestTodoTool_CreateTodo_FullStateOutput`.
#[tokio::test]
async fn todo_tool_create_todo_full_state_output() {
    let tool = TodoToolSet::new();

    // Create first todo
    let result1 = create(&tool, "First").await;
    let out1: CreateTodoOutput = serde_json::from_str(&result1.output).unwrap();
    assert_eq!(out1.all_todos.len(), 1);
    assert!(out1.reminder.contains("todo_1"));

    // Create second todo — response shows both
    let result2 = create(&tool, "Second").await;
    let out2: CreateTodoOutput = serde_json::from_str(&result2.output).unwrap();
    assert_eq!(out2.all_todos.len(), 2);
    assert!(out2.reminder.contains("todo_1"));
    assert!(out2.reminder.contains("todo_2"));
}

/// Go `TestTodoAlias`: the toolset's `Todo` is the shared wire type.
#[test]
fn todo_alias() {
    let todos: Vec<ruagent_core::tools::todo::Todo> = vec![Todo::default()];
    let _: Vec<Todo> = todos;
}

/// Go `conversationRuntime`: lists keyed by the owner's address.
#[derive(Default)]
struct ConversationRuntime {
    lists: Mutex<HashMap<usize, List>>,
    err: Option<String>,
    calls: AtomicUsize,
}

fn owner_key(owner: &(dyn Any + Send + Sync)) -> usize {
    owner as *const (dyn Any + Send + Sync) as *const () as usize
}

fn key(tool: &TodoToolSet) -> usize {
    Arc::as_ptr(&tool.handler.owner) as *const () as usize
}

impl ConversationRuntime {
    fn list(&self, tool: &TodoToolSet) -> List {
        self.lists
            .lock()
            .unwrap()
            .get(&key(tool))
            .cloned()
            .unwrap_or_default()
    }

    fn set(&self, tool: &TodoToolSet, list: List) {
        self.lists.lock().unwrap().insert(key(tool), list);
    }

    fn check(&self) -> Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match &self.err {
            Some(e) => Err(ruagent_core::Error::Other(anyhow::anyhow!("{e}"))),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl ConversationLists for ConversationRuntime {
    async fn update_todo_list(
        &self,
        _ctx: &Context,
        owner: &(dyn Any + Send + Sync),
        update: ListUpdate<'_>,
    ) -> Result<List> {
        self.check()?;
        let mut lists = self.lists.lock().unwrap();
        let current = lists.get(&owner_key(owner)).cloned().unwrap_or_default();
        let list = update(current)?;
        lists.insert(owner_key(owner), list.clone());
        Ok(list)
    }

    async fn read_todo_list(
        &self,
        _ctx: &Context,
        owner: &(dyn Any + Send + Sync),
    ) -> Result<List> {
        self.check()?;
        Ok(self
            .lists
            .lock()
            .unwrap()
            .get(&owner_key(owner))
            .cloned()
            .unwrap_or_default())
    }
}

#[async_trait]
impl ToolRuntime for ConversationRuntime {
    fn supports(&self, capability: Capability) -> bool {
        capability == Capability::TodoLists
    }
    fn todo_lists(&self) -> Option<&dyn ConversationLists> {
        Some(self)
    }
}

fn todo(id: &str, description: &str, status: &str) -> Todo {
    Todo {
        id: id.into(),
        description: description.into(),
        status: status.into(),
    }
}

fn update_args(id: &str, status: &str) -> UpdateTodosArgs {
    UpdateTodosArgs {
        updates: vec![Update {
            id: id.into(),
            status: status.into(),
        }],
    }
}

/// Go `TestTodoTool_ConversationList`.
#[tokio::test]
async fn todo_tool_conversation_list() {
    let ctx = Context::background();
    let rt = ConversationRuntime::default();
    let tool = TodoToolSet::new();

    let args = CreateTodosArgs {
        descriptions: vec!["First".into(), "Second".into()],
    };
    let result = tool.handler.create_todos(&ctx, args, &rt).await;
    assert!(!result.is_error, "{}", result.output);
    let created: CreateTodosOutput = serde_json::from_str(&result.output).unwrap();
    let ids: Vec<&str> = created.created.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["todo_1", "todo_2"]);
    assert_eq!(rt.list(&tool).last_id, 2);
    require_meta(&result, 2);
    assert_eq!(
        tool.handler.storage.len(),
        0,
        "the toolset's own storage stays empty"
    );

    let result = tool
        .handler
        .update_todos(&ctx, update_args("todo_2", "completed"), &rt)
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(rt.list(&tool).todos[1].status, "completed");

    let result = tool.handler.list_todos(&ctx, &rt).await;
    let listed: ListTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(rt.list(&tool).todos, listed.todos);
    assert!(listed.reminder.contains("todo_1"));
    assert!(!listed.reminder.contains("todo_2"));

    let other = TodoToolSet::new();
    let result = other.handler.list_todos(&ctx, &rt).await;
    require_meta(&result, 0);
}

/// Go `TestTodoTool_ConversationListContinuesIDs`.
#[tokio::test]
async fn todo_tool_conversation_list_continues_ids() {
    let ctx = Context::background();
    let rt = ConversationRuntime::default();
    let resumed = TodoToolSet::new();
    rt.set(
        &resumed,
        List {
            todos: vec![todo("todo_1", "Kept", "in-progress")],
            last_id: 3,
        },
    );

    let result = resumed
        .handler
        .update_todos(&ctx, update_args("todo_1", "completed"), &rt)
        .await;
    assert!(!result.is_error, "{}", result.output);

    let args = CreateTodoArgs {
        description: "Next".into(),
    };
    let result = resumed.handler.create_todo(&ctx, args, &rt).await;
    let output: CreateTodoOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(
        output.created.id, "todo_4",
        "an ID is never handed out twice"
    );
    assert_eq!(
        output.all_todos,
        [
            todo("todo_1", "Kept", "completed"),
            todo("todo_4", "Next", "pending")
        ]
    );
}

/// Go `TestTodoTool_ConversationListUpdateNotFound`.
#[tokio::test]
async fn todo_tool_conversation_list_update_not_found() {
    let rt = ConversationRuntime::default();
    let tool = TodoToolSet::new();
    rt.set(
        &tool,
        List {
            todos: vec![todo("todo_1", "Kept", "pending")],
            last_id: 1,
        },
    );

    let result = tool
        .handler
        .update_todos(
            &Context::background(),
            update_args("todo_9", "completed"),
            &rt,
        )
        .await;
    assert!(result.is_error);
    let output: UpdateTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output.not_found, ["todo_9"]);
    require_meta(&result, 1);
}

/// Go `TestTodoTool_ConversationListError`.
#[tokio::test]
async fn todo_tool_conversation_list_error() {
    let ctx = Context::background();
    let rt = ConversationRuntime {
        err: Some("todo list root missing".into()),
        ..Default::default()
    };
    let tool = TodoToolSet::new();

    let create = tool
        .handler
        .create_todo(
            &ctx,
            CreateTodoArgs {
                description: "Lost".into(),
            },
            &rt,
        )
        .await;
    let update = tool
        .handler
        .update_todos(&ctx, update_args("todo_1", "completed"), &rt)
        .await;
    let list = tool.handler.list_todos(&ctx, &rt).await;
    for (name, result) in [("create", create), ("update", update), ("list", list)] {
        assert!(result.is_error, "{name}");
        assert!(
            result.output.contains("todo list root missing"),
            "{name}: {}",
            result.output
        );
    }
    assert_eq!(
        tool.handler.storage.len(),
        0,
        "a store failure never falls back to the toolset's own storage"
    );
}

/// Go `TestTodoTool_OwnStorageIgnoresConversationList`.
#[tokio::test]
async fn todo_tool_own_storage_ignores_conversation_list() {
    let ctx = Context::background();
    let rt = ConversationRuntime::default();
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    let args = CreateTodoArgs {
        description: "Local".into(),
    };
    tool.handler.create_todo(&ctx, args, &rt).await;
    assert_eq!(storage.len(), 1);

    let shared = TodoToolSet::create(&Toolset {
        r#type: "todo".into(),
        shared: true,
        ..Default::default()
    })
    .unwrap();
    shared.handler.list_todos(&ctx, &rt).await;
    shared
        .handler
        .update_todos(&ctx, update_args("todo_0", "completed"), &rt)
        .await;
    let browser_shared = TodoToolSet::new_shared();
    let args = CreateTodoArgs {
        description: "Shared".into(),
    };
    browser_shared.handler.create_todo(&ctx, args, &rt).await;
    assert_eq!(
        rt.calls.load(Ordering::SeqCst),
        0,
        "shared and custom-storage lists stay out of the conversation"
    );
    assert!(tool.keeps_own_list());
    assert!(shared.keeps_own_list());
    assert!(browser_shared.keeps_own_list());
    assert!(!TodoToolSet::new().keeps_own_list());
}

/// Go `TestTodoTool_ConversationListEmptyIsArray`.
#[tokio::test]
async fn todo_tool_conversation_list_empty_is_array() {
    let ctx = Context::background();
    let rt = ConversationRuntime::default();
    let tool = TodoToolSet::new();

    let args = CreateTodosArgs {
        descriptions: vec![],
    };
    let result = tool.handler.create_todos(&ctx, args, &rt).await;
    let output: Value = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output, json!({"created": [], "all_todos": []}));
    assert_eq!(
        result.meta,
        Some(json!([])),
        "an empty list is [] as with the toolset's own storage"
    );

    let result = tool
        .handler
        .update_todos(&ctx, UpdateTodosArgs { updates: vec![] }, &rt)
        .await;
    let output: Value = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output, json!({"all_todos": []}));
}
