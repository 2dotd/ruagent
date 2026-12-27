//! Port of `pkg/tools/builtin/todo/todo_test.go` — the storage-path tests,
//! 1:1. The `conversationRuntime` tests (`TestTodoTool_ConversationList*`,
//! `_OwnStorageIgnoresConversationList`, `_ConversationListEmptyIsArray`)
//! stay in Go until `types.ConversationLists` has a Rust runtime counterpart
//! (see the module docs); `TestTodoTool_WithStorage_NilPanics` has no Rust
//! counterpart because an `Arc` cannot be null.
//!
//! `compatibility_test.go` (`TestTodoAlias`) is moot: Rust has one `Todo`
//! type, so the toolset and its results necessarily share type identity.

use ruagent_core::schema::schema_to_map;
use ruagent_core::tools::ToolCallResult;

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

fn create(tool: &TodoToolSet, description: &str) -> ToolCallResult {
    tool.handler.create_todo(CreateTodoArgs {
        description: description.to_string(),
    })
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
#[test]
fn todo_tool_create_todo() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    let result = create(&tool, "Test todo item");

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
#[test]
fn todo_tool_create_todos() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    let result = tool.handler.create_todos(CreateTodosArgs {
        descriptions: vec![
            "First".to_string(),
            "Second".to_string(),
            "Third".to_string(),
        ],
    });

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
    let result = tool.handler.create_todos(CreateTodosArgs {
        descriptions: vec!["Last".to_string()],
    });
    assert!(!result.is_error);

    let output: CreateTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert_eq!(output.created.len(), 1);
    assert_eq!(output.created[0].id, "todo_4");
    assert_eq!(output.all_todos.len(), 4);
    assert_eq!(storage.len(), 4);
    require_meta(&result, 4);
}

/// Go `TestTodoTool_ListTodos`.
#[test]
fn todo_tool_list_todos() {
    let tool = TodoToolSet::new();

    let descs = ["First", "Second", "Third"];
    for d in descs {
        assert!(!create(&tool, d).is_error);
    }

    let result = tool.handler.list_todos();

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
#[test]
fn todo_tool_list_todos_empty() {
    let tool = TodoToolSet::new();

    let result = tool.handler.list_todos();

    let output: ListTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert!(output.todos.is_empty());
    assert!(output.reminder.is_empty());

    require_meta(&result, 0);
}

/// Go `TestTodoTool_UpdateTodos`.
#[test]
fn todo_tool_update_todos() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    tool.handler.create_todos(CreateTodosArgs {
        descriptions: vec![
            "First".to_string(),
            "Second".to_string(),
            "Third".to_string(),
        ],
    });

    let result = tool.handler.update_todos(UpdateTodosArgs {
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
    });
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
#[test]
fn todo_tool_update_todos_partial_failure() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    tool.handler.create_todos(CreateTodosArgs {
        descriptions: vec!["First".to_string(), "Second".to_string()],
    });

    let result = tool.handler.update_todos(UpdateTodosArgs {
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
    });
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
#[test]
fn todo_tool_update_todos_all_not_found() {
    let tool = TodoToolSet::new();

    let result = tool.handler.update_todos(UpdateTodosArgs {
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
    });
    assert!(result.is_error);

    let output: UpdateTodosOutput = serde_json::from_str(&result.output).unwrap();
    assert!(output.updated.is_empty());
    assert_eq!(output.not_found.len(), 2);
    assert_eq!(output.not_found[0], "nonexistent1");
    assert_eq!(output.not_found[1], "nonexistent2");
}

/// Go `TestTodoTool_UpdateTodos_AllCompleted_NoAutoRemoval`.
#[test]
fn todo_tool_update_todos_all_completed_no_auto_removal() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    tool.handler.create_todos(CreateTodosArgs {
        descriptions: vec!["First".to_string(), "Second".to_string()],
    });

    let result = tool.handler.update_todos(UpdateTodosArgs {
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
    });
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
#[test]
fn todo_tool_with_storage() {
    let storage = MemoryTodoStorage::new();
    let tool = TodoToolSet::with_storage(storage.clone());

    assert!(!create(&tool, "Test item").is_error);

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
#[test]
fn todo_tool_create_todo_full_state_output() {
    let tool = TodoToolSet::new();

    // Create first todo
    let result1 = create(&tool, "First");
    let out1: CreateTodoOutput = serde_json::from_str(&result1.output).unwrap();
    assert_eq!(out1.all_todos.len(), 1);
    assert!(out1.reminder.contains("todo_1"));

    // Create second todo — response shows both
    let result2 = create(&tool, "Second");
    let out2: CreateTodoOutput = serde_json::from_str(&result2.output).unwrap();
    assert_eq!(out2.all_todos.len(), 2);
    assert!(out2.reminder.contains("todo_1"));
    assert!(out2.reminder.contains("todo_2"));
}
