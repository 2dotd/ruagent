//! Port of `pkg/tools/builtin/tasks/tasks_test.go` (34 test functions).
//!
//! Deviations from Go:
//! - `t.TempDir()` → `tempfile::TempDir` returned alongside the toolset (the
//!   directory must outlive the calls, Go's framework keeps it until test end).
//! - Go's unexported `createTask(ctx, args)` seam (which always returns a nil
//!   error) → the public `create_task` returning `ToolCallResult`; the
//!   `require.NoError(t, err)` rows drop with it.
//! - `t.Context()` per goroutine → `Context::background()` per spawned task;
//!   `wg.Go`/`WaitGroup` → `tokio::spawn` + `JoinHandle`s.
//! - `t.Run` subtests in `malformed_store_is_preserved` stay a loop inside
//!   one test function (matching Go's table loop).
//! - `tools.SchemaToMap` → `ruagent_core::schema::schema_to_map`.
//! - Two port additions with no Go counterpart:
//!   `schemas_match_go_ground_truth` pins the seven `MustSchemaFor` dumps
//!   byte-for-byte (generated from the Go module), and
//!   `list_tasks_empty_store_returns_null` pins Go's nil-slice `null`
//!   output for an empty/filtered-to-empty list.

use super::*;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

/// Go `newTestTasksTool`: a fresh temp dir with `tasks.json` inside.
fn new_test_tasks_tool() -> (TempDir, Arc<TasksToolSet>) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("tasks.json");
    (dir, TasksToolSet::new(path))
}

/// Parse a tool result output into `Task`, failing the test with the output
/// on parse errors (Go: `require.NoError(t, json.Unmarshal(...))`).
fn task_from(result: &ToolCallResult) -> Task {
    serde_json::from_str(&result.output)
        .unwrap_or_else(|e| panic!("parsing task output {:?}: {e}", result.output))
}

fn task_with_effective_from(result: &ToolCallResult) -> TaskWithEffective {
    serde_json::from_str(&result.output)
        .unwrap_or_else(|e| panic!("parsing task output {:?}: {e}", result.output))
}

/// Go `TestTasksTool_DisplayNames`: every tool has a display name distinct
/// from its name (`DisplayName` is `cmp.Or(Annotations.Title, Name)`).
#[tokio::test]
async fn display_names() {
    let (_dir, tool) = new_test_tasks_tool();
    let all = tool.tools(&Context::background()).await.unwrap();
    for tl in &all {
        assert!(!tl.annotations.title.is_empty(), "{}", tl.name);
        assert_ne!(tl.name, tl.annotations.title, "{}", tl.name);
    }
}

/// Go `TestTasksTool_ConcurrentInstancesKeepEveryCreate`: 40 independent
/// toolsets racing on one store file all keep their create.
#[tokio::test]
async fn concurrent_instances_keep_every_create() {
    const COUNT: usize = 40;
    let dir = TempDir::new().unwrap();
    let storage_path = dir.path().join("tasks.json");
    let mut handles = Vec::with_capacity(COUNT);
    for i in 0..COUNT {
        let path = storage_path.clone();
        handles.push(tokio::spawn(async move {
            TasksToolSet::new(path)
                .create_task(
                    &Context::background(),
                    CreateTaskArgs {
                        title: format!("Task {i}"),
                        ..Default::default()
                    },
                )
                .await
        }));
    }
    for handle in handles {
        let result = handle.await.unwrap();
        assert!(!result.is_error, "{}", result.output);
    }
    let store = TasksToolSet::new(storage_path).load().unwrap();
    assert_eq!(store.tasks.len(), COUNT);
}

/// Go `TestTasksTool_MissingStoreStartsEmpty`.
#[tokio::test]
async fn missing_store_starts_empty() {
    let (_dir, tool) = new_test_tasks_tool();
    let store = tool.load().unwrap();
    assert!(store.tasks.is_empty());

    let result = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "First".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
}

/// Go `TestTasksTool_MalformedStoreIsPreserved`: a corrupt store file fails
/// every mutating operation and is never overwritten.
#[tokio::test]
async fn malformed_store_is_preserved() {
    for op in ["create", "update"] {
        let (_dir, tool) = new_test_tasks_tool();
        let path = tool.state.file_path.clone();
        let original = b"{\"tasks\":".to_vec();
        std::fs::write(&path, &original).unwrap();

        let result = if op == "create" {
            tool.create_task(
                &Context::background(),
                CreateTaskArgs {
                    title: "New".into(),
                    ..Default::default()
                },
            )
            .await
        } else {
            tool.update_task(
                &Context::background(),
                UpdateTaskArgs {
                    id: "existing".into(),
                    title: "Changed".into(),
                    ..Default::default()
                },
            )
            .await
        };
        assert!(result.is_error, "{op}: {}", result.output);
        assert!(
            result.output.contains("parsing task store"),
            "{op}: {}",
            result.output
        );

        let got = std::fs::read(&path).unwrap();
        assert_eq!(got, original, "{op}: store file was overwritten");
    }
}

/// Go `TestTasksTool_CreateTask`.
#[tokio::test]
async fn create_task() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Build feature".into(),
                description: "Implement the new feature".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);

    let task = task_from(&result);
    assert!(!task.id.is_empty());
    assert_eq!(task.title, "Build feature");
    assert_eq!(task.description, "Implement the new feature");
    assert_eq!(task.priority, PRIORITY_MEDIUM);
    assert_eq!(task.status, STATUS_PENDING);
    assert!(task.dependencies.is_empty());
    assert!(!task.created_at.is_empty());
    assert!(!task.updated_at.is_empty());
}

/// Go `TestTasksTool_CreateTask_WithPriority`.
#[tokio::test]
async fn create_task_with_priority() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Critical bug".into(),
                priority: "critical".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    let task = task_from(&result);
    assert_eq!(task.priority, PRIORITY_CRITICAL);
}

/// Go `TestTasksTool_CreateTask_InvalidPriority`.
#[tokio::test]
async fn create_task_invalid_priority() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Bad priority".into(),
                priority: "urgent".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("invalid priority"),
        "{}",
        result.output
    );
}

/// Go `TestTasksTool_CreateTask_WithDependencies`.
#[tokio::test]
async fn create_task_with_dependencies() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Task A".into(),
                ..Default::default()
            },
        )
        .await;
    let task_a = task_from(&r1);

    let r2 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Task B".into(),
                dependencies: Some(vec![task_a.id.clone()]),
                ..Default::default()
            },
        )
        .await;
    assert!(!r2.is_error, "{}", r2.output);
    let task_b = task_from(&r2);
    assert_eq!(task_b.dependencies, vec![task_a.id]);
}

/// Go `TestTasksTool_CreateTask_InvalidDependency`.
#[tokio::test]
async fn create_task_invalid_dependency() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Task with bad dep".into(),
                dependencies: Some(vec!["nonexistent".into()]),
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("dependency task not found"),
        "{}",
        result.output
    );
}

/// Go `TestTasksTool_CreateTask_FromFile`: absolute, relative and symlinked
/// paths inside the base directory all read the file as the description.
#[tokio::test]
async fn create_task_from_file() {
    let (dir, tool) = new_test_tasks_tool();
    let docs = dir.path().join("docs");
    std::fs::create_dir(&docs).unwrap();
    let md_file = docs.join("desc.md");
    std::fs::write(&md_file, "# Description\nFrom file").unwrap();
    // Go creates the link with a relative target (`docs/desc.md`); rooted_read
    // follows relative in-root symlinks and rejects absolute targets.
    std::os::unix::fs::symlink("docs/desc.md", dir.path().join("desc-link.md")).unwrap();

    for path in [
        md_file.to_string_lossy().into_owned(),
        "docs/desc.md".to_string(),
        "desc-link.md".to_string(),
    ] {
        let result = tool
            .create_task(
                &Context::background(),
                CreateTaskArgs {
                    title: "File task".into(),
                    path: path.clone(),
                    ..Default::default()
                },
            )
            .await;
        assert!(!result.is_error, "{path}: {}", result.output);
        let task = task_from(&result);
        assert_eq!(task.description, "# Description\nFrom file");
    }
}

/// Go `TestTasksTool_CreateTask_RejectsDescriptionOutsideBasePath`: absolute
/// outside, relative escape and escaping symlink all fail without leaking the
/// file content.
#[tokio::test]
async fn create_task_rejects_description_outside_base_path() {
    let (dir, tool) = new_test_tasks_tool();
    let outside_dir = TempDir::new().unwrap();
    let outside = outside_dir.path().join("outside.md");
    std::fs::write(&outside, "secret").unwrap();
    std::os::unix::fs::symlink(&outside, dir.path().join("outside-link.md")).unwrap();

    // Go `filepath.Rel(tool.basePath, outside)`.
    let rel_outside = relativize(&tool.state.base_path, &outside).unwrap();
    for path in [
        outside.to_string_lossy().into_owned(),
        rel_outside.to_string_lossy().into_owned(),
        "outside-link.md".to_string(),
    ] {
        let result = tool
            .create_task(
                &Context::background(),
                CreateTaskArgs {
                    title: "File task".into(),
                    path: path.clone(),
                    ..Default::default()
                },
            )
            .await;
        assert!(result.is_error, "{path}");
        assert!(
            !result.output.contains("secret"),
            "{path}: {}",
            result.output
        );
    }
}

/// Go `TestTasksTool_GetTask`.
#[tokio::test]
async fn get_task() {
    let (_dir, tool) = new_test_tasks_tool();
    let r = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Test".into(),
                ..Default::default()
            },
        )
        .await;
    let created = task_from(&r);

    let result = tool
        .get_task(GetTaskArgs {
            id: created.id.clone(),
        })
        .await;
    assert!(!result.is_error, "{}", result.output);
    let got = task_with_effective_from(&result);
    assert_eq!(got.task.id, created.id);
    assert_eq!(got.effective_status, STATUS_PENDING);
}

/// Go `TestTasksTool_GetTask_Blocked`: a task with a non-done dependency
/// reports the blocked effective status.
#[tokio::test]
async fn get_task_blocked() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Blocker".into(),
                ..Default::default()
            },
        )
        .await;
    let blocker = task_from(&r1);

    let r2 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Blocked".into(),
                dependencies: Some(vec![blocker.id.clone()]),
                ..Default::default()
            },
        )
        .await;
    let blocked = task_from(&r2);

    let result = tool.get_task(GetTaskArgs { id: blocked.id }).await;
    assert!(!result.is_error, "{}", result.output);
    let got = task_with_effective_from(&result);
    assert_eq!(got.effective_status, STATUS_BLOCKED);
}

/// Go `TestTasksTool_GetTask_NotFound`.
#[tokio::test]
async fn get_task_not_found() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool
        .get_task(GetTaskArgs {
            id: "nonexistent".into(),
        })
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("task not found"),
        "{}",
        result.output
    );
}

/// Go `TestTasksTool_UpdateTask`.
#[tokio::test]
async fn update_task() {
    let (_dir, tool) = new_test_tasks_tool();
    let r = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Original".into(),
                ..Default::default()
            },
        )
        .await;
    let task = task_from(&r);

    let result = tool
        .update_task(
            &Context::background(),
            UpdateTaskArgs {
                id: task.id.clone(),
                title: "Updated".into(),
                priority: "high".into(),
                status: "in_progress".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    let updated = task_from(&result);
    assert_eq!(updated.title, "Updated");
    assert_eq!(updated.priority, PRIORITY_HIGH);
    assert_eq!(updated.status, STATUS_IN_PROGRESS);
}

/// Go `TestTasksTool_UpdateTask_NotFound`.
#[tokio::test]
async fn update_task_not_found() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool
        .update_task(
            &Context::background(),
            UpdateTaskArgs {
                id: "nope".into(),
                title: "X".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("task not found"),
        "{}",
        result.output
    );
}

/// Go `TestTasksTool_UpdateTask_InvalidStatus`.
#[tokio::test]
async fn update_task_invalid_status() {
    let (_dir, tool) = new_test_tasks_tool();
    let r = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "T".into(),
                ..Default::default()
            },
        )
        .await;
    let task = task_from(&r);

    let result = tool
        .update_task(
            &Context::background(),
            UpdateTaskArgs {
                id: task.id.clone(),
                status: "invalid".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("invalid status"),
        "{}",
        result.output
    );
}

/// Go `TestTasksTool_DeleteTask`.
#[tokio::test]
async fn delete_task() {
    let (_dir, tool) = new_test_tasks_tool();
    let r = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "To delete".into(),
                ..Default::default()
            },
        )
        .await;
    let task = task_from(&r);

    let result = tool
        .delete_task(
            &Context::background(),
            DeleteTaskArgs {
                id: task.id.clone(),
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains(&task.id), "{}", result.output);

    // Verify it's gone.
    let get_result = tool.get_task(GetTaskArgs { id: task.id }).await;
    assert!(get_result.is_error);
}

/// Go `TestTasksTool_DeleteTask_RemovesDependencies`: deleting a task prunes
/// it from every other task's dependency list.
#[tokio::test]
async fn delete_task_removes_dependencies() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Dep".into(),
                ..Default::default()
            },
        )
        .await;
    let dep = task_from(&r1);

    let r2 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Dependent".into(),
                dependencies: Some(vec![dep.id.clone()]),
                ..Default::default()
            },
        )
        .await;
    let dependent = task_from(&r2);

    tool.delete_task(&Context::background(), DeleteTaskArgs { id: dep.id })
        .await;

    let get_result = tool.get_task(GetTaskArgs { id: dependent.id }).await;
    assert!(!get_result.is_error, "{}", get_result.output);
    let got = task_with_effective_from(&get_result);
    assert!(got.task.dependencies.is_empty());
    assert_eq!(got.effective_status, STATUS_PENDING);
}

/// Go `TestTasksTool_DeleteTask_NotFound`.
#[tokio::test]
async fn delete_task_not_found() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool
        .delete_task(&Context::background(), DeleteTaskArgs { id: "nope".into() })
        .await;
    assert!(result.is_error);
}

/// Go `TestTasksTool_ListTasks`: sorted by priority, critical first.
#[tokio::test]
async fn list_tasks() {
    let (_dir, tool) = new_test_tasks_tool();
    for (title, priority) in [("Low", "low"), ("Critical", "critical"), ("High", "high")] {
        tool.create_task(
            &Context::background(),
            CreateTaskArgs {
                title: title.into(),
                priority: priority.into(),
                ..Default::default()
            },
        )
        .await;
    }

    let result = tool.list_tasks(ListTasksArgs::default()).await;
    assert!(!result.is_error, "{}", result.output);
    let tasks: Vec<TaskWithEffective> = serde_json::from_str(&result.output).unwrap();
    assert_eq!(tasks.len(), 3);
    assert_eq!(tasks[0].task.title, "Critical");
    assert_eq!(tasks[1].task.title, "High");
    assert_eq!(tasks[2].task.title, "Low");
}

/// Go `TestTasksTool_ListTasks_FilterByStatus`.
#[tokio::test]
async fn list_tasks_filter_by_status() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Pending".into(),
                ..Default::default()
            },
        )
        .await;
    let task1 = task_from(&r1);

    tool.create_task(
        &Context::background(),
        CreateTaskArgs {
            title: "Also pending".into(),
            ..Default::default()
        },
    )
    .await;

    tool.update_task(
        &Context::background(),
        UpdateTaskArgs {
            id: task1.id.clone(),
            status: "done".into(),
            ..Default::default()
        },
    )
    .await;

    let result = tool
        .list_tasks(ListTasksArgs {
            status: "pending".into(),
            ..Default::default()
        })
        .await;
    assert!(!result.is_error, "{}", result.output);
    let tasks: Vec<TaskWithEffective> = serde_json::from_str(&result.output).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].task.title, "Also pending");
}

/// Go `TestTasksTool_ListTasks_FilterByPriority`.
#[tokio::test]
async fn list_tasks_filter_by_priority() {
    let (_dir, tool) = new_test_tasks_tool();
    for (title, priority) in [("High", "high"), ("Low", "low"), ("Also high", "high")] {
        tool.create_task(
            &Context::background(),
            CreateTaskArgs {
                title: title.into(),
                priority: priority.into(),
                ..Default::default()
            },
        )
        .await;
    }

    let result = tool
        .list_tasks(ListTasksArgs {
            priority: "high".into(),
            ..Default::default()
        })
        .await;
    assert!(!result.is_error, "{}", result.output);
    let tasks: Vec<TaskWithEffective> = serde_json::from_str(&result.output).unwrap();
    assert_eq!(tasks.len(), 2);
    for task in tasks {
        assert_eq!(task.task.priority, PRIORITY_HIGH);
    }
}

/// Go `TestTasksTool_ListTasks_BlockedLast`: a blocked critical task sorts
/// after free lower-priority ones.
#[tokio::test]
async fn list_tasks_blocked_last() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Blocker".into(),
                priority: "low".into(),
                ..Default::default()
            },
        )
        .await;
    let blocker = task_from(&r1);

    tool.create_task(
        &Context::background(),
        CreateTaskArgs {
            title: "Blocked critical".into(),
            priority: "critical".into(),
            dependencies: Some(vec![blocker.id.clone()]),
            ..Default::default()
        },
    )
    .await;
    tool.create_task(
        &Context::background(),
        CreateTaskArgs {
            title: "Free medium".into(),
            ..Default::default()
        },
    )
    .await;

    let result = tool.list_tasks(ListTasksArgs::default()).await;
    assert!(!result.is_error, "{}", result.output);
    let tasks: Vec<TaskWithEffective> = serde_json::from_str(&result.output).unwrap();
    assert_eq!(tasks.len(), 3);
    // Blocked task should be last regardless of priority.
    assert_eq!(tasks[2].effective_status, STATUS_BLOCKED);
    assert_eq!(tasks[2].task.title, "Blocked critical");
}

/// Go `TestTasksTool_NextTask`: the highest-priority actionable task wins
/// (the blocked critical one is skipped in favour of the free high one).
#[tokio::test]
async fn next_task() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Blocker".into(),
                priority: "high".into(),
                ..Default::default()
            },
        )
        .await;
    let blocker = task_from(&r1);

    tool.create_task(
        &Context::background(),
        CreateTaskArgs {
            title: "Blocked".into(),
            priority: "critical".into(),
            dependencies: Some(vec![blocker.id.clone()]),
            ..Default::default()
        },
    )
    .await;
    tool.create_task(
        &Context::background(),
        CreateTaskArgs {
            title: "Free low".into(),
            priority: "low".into(),
            ..Default::default()
        },
    )
    .await;

    let result = tool.next_task().await;
    assert!(!result.is_error, "{}", result.output);
    let task = task_with_effective_from(&result);
    assert_eq!(task.task.title, "Blocker");
}

/// Go `TestTasksTool_NextTask_NoneAvailable`.
#[tokio::test]
async fn next_task_none_available() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Done".into(),
                ..Default::default()
            },
        )
        .await;
    let task = task_from(&r1);
    tool.update_task(
        &Context::background(),
        UpdateTaskArgs {
            id: task.id.clone(),
            status: "done".into(),
            ..Default::default()
        },
    )
    .await;

    let result = tool.next_task().await;
    assert!(
        result.output.contains("No actionable tasks"),
        "{}",
        result.output
    );
}

/// Go `TestTasksTool_AddDependency`.
#[tokio::test]
async fn add_dependency() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "A".into(),
                ..Default::default()
            },
        )
        .await;
    let task_a = task_from(&r1);
    let r2 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "B".into(),
                ..Default::default()
            },
        )
        .await;
    let task_b = task_from(&r2);

    let result = tool
        .add_dependency(
            &Context::background(),
            AddDependencyArgs {
                task_id: task_b.id.clone(),
                depends_on_id: task_a.id.clone(),
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    let updated = task_from(&result);
    assert!(updated.dependencies.contains(&task_a.id));
}

/// Go `TestTasksTool_AddDependency_Cycle`: A depends-on-B while B already
/// depends on A is rejected.
#[tokio::test]
async fn add_dependency_cycle() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "A".into(),
                ..Default::default()
            },
        )
        .await;
    let task_a = task_from(&r1);

    let r2 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "B".into(),
                dependencies: Some(vec![task_a.id.clone()]),
                ..Default::default()
            },
        )
        .await;
    let task_b = task_from(&r2);

    let result = tool
        .add_dependency(
            &Context::background(),
            AddDependencyArgs {
                task_id: task_a.id.clone(),
                depends_on_id: task_b.id.clone(),
            },
        )
        .await;
    assert!(result.is_error);
    assert!(result.output.contains("cycle"), "{}", result.output);
}

/// Go `TestTasksTool_AddDependency_Duplicate`.
#[tokio::test]
async fn add_dependency_duplicate() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "A".into(),
                ..Default::default()
            },
        )
        .await;
    let task_a = task_from(&r1);

    let r2 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "B".into(),
                dependencies: Some(vec![task_a.id.clone()]),
                ..Default::default()
            },
        )
        .await;
    let task_b = task_from(&r2);

    let result = tool
        .add_dependency(
            &Context::background(),
            AddDependencyArgs {
                task_id: task_b.id.clone(),
                depends_on_id: task_a.id.clone(),
            },
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("dependency already exists"),
        "{}",
        result.output
    );
}

/// Go `TestTasksTool_RemoveDependency`.
#[tokio::test]
async fn remove_dependency() {
    let (_dir, tool) = new_test_tasks_tool();
    let r1 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "A".into(),
                ..Default::default()
            },
        )
        .await;
    let task_a = task_from(&r1);

    let r2 = tool
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "B".into(),
                dependencies: Some(vec![task_a.id.clone()]),
                ..Default::default()
            },
        )
        .await;
    let task_b = task_from(&r2);

    let result = tool
        .remove_dependency(
            &Context::background(),
            RemoveDependencyArgs {
                task_id: task_b.id.clone(),
                depends_on_id: task_a.id.clone(),
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    let updated = task_from(&result);
    assert!(updated.dependencies.is_empty());
}

/// Go `TestTasksTool_RemoveDependency_NotFound`.
#[tokio::test]
async fn remove_dependency_not_found() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool
        .remove_dependency(
            &Context::background(),
            RemoveDependencyArgs {
                task_id: "nope".into(),
                depends_on_id: "other".into(),
            },
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("task not found"),
        "{}",
        result.output
    );
}

/// Go `TestTasksTool_Persistence`: two toolsets over one path share the
/// store.
#[tokio::test]
async fn persistence() {
    let dir = TempDir::new().unwrap();
    let storage_path = dir.path().join("tasks.json");

    let tool1 = TasksToolSet::new(&storage_path);
    let r = tool1
        .create_task(
            &Context::background(),
            CreateTaskArgs {
                title: "Persistent".into(),
                ..Default::default()
            },
        )
        .await;
    let task = task_from(&r);

    let tool2 = TasksToolSet::new(&storage_path);
    let result = tool2.get_task(GetTaskArgs { id: task.id }).await;
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Persistent"), "{}", result.output);
}

/// Go `TestTasksTool_ParametersAreObjects`: every tool with a parameters
/// schema declares `"type": "object"` (next_task has none).
#[tokio::test]
async fn parameters_are_objects() {
    let (_dir, tool) = new_test_tasks_tool();
    let all = tool.tools(&Context::background()).await.unwrap();
    assert!(!all.is_empty());

    for tl in &all {
        if tl.parameters.is_null() {
            // Go: `tl.Parameters == nil` → skip.
            continue;
        }
        let m = ruagent_core::schema::schema_to_map(&tl.parameters).unwrap();
        assert_eq!(m.get("type"), Some(&json!("object")), "{}", tl.name);
    }
}

/// Go `TestTasksTool_Instructions`.
#[tokio::test]
async fn instructions() {
    let (_dir, tool) = new_test_tasks_tool();
    assert!(!tool.instructions().is_empty());
}

/// Port addition (no Go counterpart): the seven `MustSchemaFor` schemas
/// match the jsonschema-go ground-truth dump byte-for-byte (property order =
/// struct declaration order, generated from the Go module).
#[test]
fn schemas_match_go_ground_truth() {
    let ground_truth: [(&str, Value); 7] = [
        (
            "create_task",
            serde_json::from_str(                r#"{"additionalProperties":false,"properties":{"title":{"description":"Short title for the task","type":"string"},"description":{"description":"Task description (ignored if path is given)","type":"string"},"path":{"description":"Path to a markdown file whose content becomes the task description","type":"string"},"priority":{"description":"Priority: critical, high, medium (default), or low","type":"string"},"dependencies":{"description":"IDs of tasks that must be completed before this one","items":{"type":"string"},"type":["null","array"]}},"required":["title"],"type":"object"}"#
)
            .unwrap(),
        ),
        (
            "get_task",
            serde_json::from_str(                r#"{"additionalProperties":false,"properties":{"id":{"description":"Task ID","type":"string"}},"required":["id"],"type":"object"}"#
)
            .unwrap(),
        ),
        (
            "update_task",
            serde_json::from_str(                r#"{"additionalProperties":false,"properties":{"id":{"description":"Task ID to update","type":"string"},"title":{"description":"New title","type":"string"},"description":{"description":"New description","type":"string"},"path":{"description":"Read new description from this file","type":"string"},"priority":{"description":"New priority: critical, high, medium, or low","type":"string"},"status":{"description":"New status: pending, in_progress, done, or blocked","type":"string"},"dependencies":{"description":"Replace dependency list with these task IDs","items":{"type":"string"},"type":["null","array"]}},"required":["id"],"type":"object"}"#
)
            .unwrap(),
        ),
        (
            "delete_task",
            serde_json::from_str(                r#"{"additionalProperties":false,"properties":{"id":{"description":"Task ID to delete","type":"string"}},"required":["id"],"type":"object"}"#
)
            .unwrap(),
        ),
        (
            "list_tasks",
            serde_json::from_str(                r#"{"additionalProperties":false,"properties":{"status":{"description":"Filter by effective status: pending, in_progress, done, blocked","type":"string"},"priority":{"description":"Filter by priority level: critical, high, medium, low","type":"string"}},"type":"object"}"#
)
            .unwrap(),
        ),
        (
            "add_dependency",
            serde_json::from_str(                r#"{"additionalProperties":false,"properties":{"taskId":{"description":"The task that depends on another","type":"string"},"dependsOnId":{"description":"The task that must be completed first","type":"string"}},"required":["taskId","dependsOnId"],"type":"object"}"#
)
            .unwrap(),
        ),
        (
            "remove_dependency",
            serde_json::from_str(                r#"{"additionalProperties":false,"properties":{"taskId":{"description":"The task to remove the dependency from","type":"string"},"dependsOnId":{"description":"The dependency to remove","type":"string"}},"required":["taskId","dependsOnId"],"type":"object"}"#
)
            .unwrap(),
        ),
    ];
    let ports: [(&str, Value); 7] = [
        ("create_task", create_task_schema()),
        ("get_task", get_task_schema()),
        ("update_task", update_task_schema()),
        ("delete_task", delete_task_schema()),
        ("list_tasks", list_tasks_schema()),
        ("add_dependency", add_dependency_schema()),
        ("remove_dependency", remove_dependency_schema()),
    ];
    for (name, expected) in ground_truth {
        let got = ports
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v)
            .expect("schema present");
        // Byte equality: preserve_order keeps the declaration order that
        // Go's recordDeclarationOrder pins.
        assert_eq!(
            serde_json::to_string(got).unwrap(),
            serde_json::to_string(&expected).unwrap(),
            "{name} schema diverges from the Go ground truth"
        );
    }
}

/// Port addition (no Go counterpart): an empty store (or a filter that
/// matches nothing) marshals Go's nil slice as the literal `null`.
#[tokio::test]
async fn list_tasks_empty_store_returns_null() {
    let (_dir, tool) = new_test_tasks_tool();
    let result = tool.list_tasks(ListTasksArgs::default()).await;
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.output, "null");

    // A filter that matches nothing behaves the same.
    tool.create_task(
        &Context::background(),
        CreateTaskArgs {
            title: "Only".into(),
            ..Default::default()
        },
    )
    .await;
    let result = tool
        .list_tasks(ListTasksArgs {
            status: "done".into(),
            ..Default::default()
        })
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.output, "null");
}
