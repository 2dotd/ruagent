//! Port of `pkg/tools/builtin/tasks`: persistent, cross-session task
//! management with priorities, statuses and dependencies, backed by a JSON
//! store file guarded by the shared advisory [`FileLock`].
//!
//! Source: `tasks.go` (711 LOC) + `creator.go`. Deviations from Go:
//!
//! - Go's unexported handler methods (`createTask` et al.) return
//!   `(*tools.ToolCallResult, error)` with a nil error on every path (all
//!   failures become `tools.ResultError`); the port returns
//!   [`ToolCallResult`] directly.
//! - `sync.Mutex` → `tokio::sync::Mutex<()>` (handlers are async). Go's
//!   `defer release()` for the file lock becomes an explicit `unlock`
//!   after the body, errors ignored exactly like Go's `_ = Unlock()`.
//! - `os.OpenRoot` + `root.ReadFile` in `resolveDescription` reuses the
//!   skills port's symlink-safe [`rooted_read`] after the same pre-
//!   validation Go's `os.Root` does implicitly: names that are absolute or
//!   contain `..` components are rejected (Go's openat rejects them).
//! - `filepath.Rel` is ported component-wise for the absolute-path branch
//!   (`relativize`); Go's error branches (mixed absolute/relative,
//!   different volumes) cannot occur between two absolute Unix paths, so
//!   the "invalid file path" error is unreachable there but kept for parity.
//! - `time.Now().UTC().Format(time.RFC3339)` →
//!   `chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)`
//!   (same second-precision `...Z` form).
//! - `uuid.NewV4()` → `uuid::Uuid::new_v4()`.
//! - Go's `map[string]Task` → `BTreeMap`: Go's JSON marshal sorts map keys
//!   (matching BTreeMap serialization) but its *iteration* order is random;
//!   the stable sort keys on (blocked, priority, createdAt), so results are
//!   deterministic in Go only while those keys differ. Ties (same priority
//!   and same RFC3339 second) come out in key order here, in arbitrary
//!   order in Go.
//! - Go's nil-vs-empty distinction for `dependencies` collapses: a store
//!   file missing the field deserializes to `[]` (Go keeps nil, which only
//!   differs in the re-serialized `null` vs `[]` of the store file; all
//!   behavioural checks iterate the list either way).
//! - `listTasks` on an empty store (or an empty filter result) marshals Go's
//!   nil slice as `null`; the port emits the literal `null` for that case.
//! - `next_task` is registered in Go as a raw `tools.ToolHandler` (no typed
//!   parameters, no argument unmarshaling); [`NextTaskHandler`] keeps that:
//!   it ignores the call entirely.
//! - `atomicfile.Write` → `ruagent_support::atomicfile::write`; `os.MkdirAll`
//!   with mode `0o700` uses `DirBuilder` on Unix (mode is a no-op elsewhere).
//! - Store files are written with `serde_json::to_string_pretty`, which like
//!   `json.MarshalIndent` uses two-space indent and sorted keys, but unlike
//!   Go's `encoding/json` it does not escape `<`, `>` and `&` as `\u003c`
//!   etc. inside strings; both forms parse back identically.
//! - Go `json`/`io` error texts inside the wrapped messages (`%w`) differ
//!   from Rust's `Display` forms; the prefixes ("reading task store: …",
//!   "parsing task store: …", …) are pinned verbatim.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet,
};
use ruagent_core::Result;
use ruagent_memory::database::FileLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::builtin::skills::rooted_read;
use crate::capabilities::Instructable;
use crate::handler::{new_handler, result_json};

/// Go `ToolNameAddDependency`.
pub const TOOL_NAME_ADD_DEPENDENCY: &str = "add_dependency";
/// Go `ToolNameCreateTask`.
pub const TOOL_NAME_CREATE_TASK: &str = "create_task";
/// Go `ToolNameDeleteTask`.
pub const TOOL_NAME_DELETE_TASK: &str = "delete_task";
/// Go `ToolNameGetTask`.
pub const TOOL_NAME_GET_TASK: &str = "get_task";
/// Go `ToolNameListTasks`.
pub const TOOL_NAME_LIST_TASKS: &str = "list_tasks";
/// Go `ToolNameNextTask`.
pub const TOOL_NAME_NEXT_TASK: &str = "next_task";
/// Go `ToolNameRemoveDependency`.
pub const TOOL_NAME_REMOVE_DEPENDENCY: &str = "remove_dependency";
/// Go `ToolNameUpdateTask`.
pub const TOOL_NAME_UPDATE_TASK: &str = "update_task";

/// Go `category`.
const CATEGORY: &str = "tasks";

/// Go `TaskPriority` (a named string type; any string round-trips through
/// the store file, validation happens at the argument level).
pub type TaskPriority = String;
/// Go `TaskStatus` (same story as [`TaskPriority`]).
pub type TaskStatus = String;

/// Go `PriorityCritical`.
pub const PRIORITY_CRITICAL: &str = "critical";
/// Go `PriorityHigh`.
pub const PRIORITY_HIGH: &str = "high";
/// Go `PriorityMedium`.
pub const PRIORITY_MEDIUM: &str = "medium";
/// Go `PriorityLow`.
pub const PRIORITY_LOW: &str = "low";

/// Go `StatusPending`.
pub const STATUS_PENDING: &str = "pending";
/// Go `StatusInProgress`.
pub const STATUS_IN_PROGRESS: &str = "in_progress";
/// Go `StatusDone`.
pub const STATUS_DONE: &str = "done";
/// Go `StatusBlocked`.
pub const STATUS_BLOCKED: &str = "blocked";

/// Go `priorityOrder`: missing keys (unknown priorities) read as 0.
fn priority_order(priority: &str) -> i64 {
    match priority {
        PRIORITY_CRITICAL => 0,
        PRIORITY_HIGH => 1,
        PRIORITY_MEDIUM => 2,
        PRIORITY_LOW => 3,
        _ => 0,
    }
}

/// Go `validPriority` (the `priorityOrder` map lookup).
fn valid_priority(priority: &str) -> bool {
    matches!(
        priority,
        PRIORITY_CRITICAL | PRIORITY_HIGH | PRIORITY_MEDIUM | PRIORITY_LOW
    )
}

/// Go `validStatus`.
fn valid_status(status: &str) -> bool {
    matches!(
        status,
        STATUS_PENDING | STATUS_IN_PROGRESS | STATUS_DONE | STATUS_BLOCKED
    )
}

/// Go `Task`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub priority: TaskPriority,
    #[serde(default)]
    pub status: TaskStatus,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
    #[serde(default, rename = "updatedAt")]
    pub updated_at: String,
}

/// Go `taskWithEffective` (embedded `Task` plus `effectiveStatus`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskWithEffective {
    #[serde(flatten)]
    pub task: Task,
    #[serde(default, rename = "effectiveStatus")]
    pub effective_status: TaskStatus,
}

/// Go `taskStore`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct TaskStore {
    #[serde(default)]
    pub tasks: BTreeMap<String, Task>,
}

/// Go `CreateTaskArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateTaskArgs {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub priority: String,
    #[serde(default)]
    pub dependencies: Option<Vec<String>>,
}

/// Go `GetTaskArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GetTaskArgs {
    pub id: String,
}

/// Go `UpdateTaskArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateTaskArgs {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub priority: String,
    #[serde(default)]
    pub status: String,
    /// Go `[]string`: nil means "leave the list alone", an explicit (even
    /// empty) array replaces it.
    #[serde(default)]
    pub dependencies: Option<Vec<String>>,
}

/// Go `DeleteTaskArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeleteTaskArgs {
    pub id: String,
}

/// Go `ListTasksArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListTasksArgs {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub priority: String,
}

/// Go `AddDependencyArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AddDependencyArgs {
    #[serde(rename = "taskId")]
    pub task_id: String,
    #[serde(rename = "dependsOnId")]
    pub depends_on_id: String,
}

/// Go `RemoveDependencyArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RemoveDependencyArgs {
    #[serde(rename = "taskId")]
    pub task_id: String,
    #[serde(rename = "dependsOnId")]
    pub depends_on_id: String,
}

/// Go `MustSchemaFor[CreateTaskArgs]()`.
pub fn create_task_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "title": {
                "description": "Short title for the task",
                "type": "string"
            },
            "description": {
                "description": "Task description (ignored if path is given)",
                "type": "string"
            },
            "path": {
                "description": "Path to a markdown file whose content becomes the task description",
                "type": "string"
            },
            "priority": {
                "description": "Priority: critical, high, medium (default), or low",
                "type": "string"
            },
            "dependencies": {
                "description": "IDs of tasks that must be completed before this one",
                "items": {"type": "string"},
                "type": ["null", "array"]
            }
        },
        "required": ["title"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[GetTaskArgs]()`.
pub fn get_task_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "id": {
                "description": "Task ID",
                "type": "string"
            }
        },
        "required": ["id"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[UpdateTaskArgs]()`.
pub fn update_task_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "id": {
                "description": "Task ID to update",
                "type": "string"
            },
            "title": {
                "description": "New title",
                "type": "string"
            },
            "description": {
                "description": "New description",
                "type": "string"
            },
            "path": {
                "description": "Read new description from this file",
                "type": "string"
            },
            "priority": {
                "description": "New priority: critical, high, medium, or low",
                "type": "string"
            },
            "status": {
                "description": "New status: pending, in_progress, done, or blocked",
                "type": "string"
            },
            "dependencies": {
                "description": "Replace dependency list with these task IDs",
                "items": {"type": "string"},
                "type": ["null", "array"]
            }
        },
        "required": ["id"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[DeleteTaskArgs]()`.
pub fn delete_task_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "id": {
                "description": "Task ID to delete",
                "type": "string"
            }
        },
        "required": ["id"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[ListTasksArgs]()`: no required fields.
pub fn list_tasks_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "status": {
                "description": "Filter by effective status: pending, in_progress, done, blocked",
                "type": "string"
            },
            "priority": {
                "description": "Filter by priority level: critical, high, medium, low",
                "type": "string"
            }
        },
        "type": "object"
    })
}

/// Go `MustSchemaFor[AddDependencyArgs]()`.
pub fn add_dependency_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "taskId": {
                "description": "The task that depends on another",
                "type": "string"
            },
            "dependsOnId": {
                "description": "The task that must be completed first",
                "type": "string"
            }
        },
        "required": ["taskId", "dependsOnId"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[RemoveDependencyArgs]()`.
pub fn remove_dependency_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "taskId": {
                "description": "The task to remove the dependency from",
                "type": "string"
            },
            "dependsOnId": {
                "description": "The dependency to remove",
                "type": "string"
            }
        },
        "required": ["taskId", "dependsOnId"],
        "type": "object"
    })
}

/// Go `now`: `time.Now().UTC().Format(time.RFC3339)`.
fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Go `effectiveStatus`.
fn effective_status(task: &Task, tasks: &BTreeMap<String, Task>) -> TaskStatus {
    if task.status == STATUS_DONE {
        return STATUS_DONE.to_string();
    }
    for dep_id in &task.dependencies {
        if let Some(dep) = tasks.get(dep_id) {
            if dep.status != STATUS_DONE {
                return STATUS_BLOCKED.to_string();
            }
        }
    }
    task.status.clone()
}

/// Go `hasCycle`: depth-first walk from `deps` looking for `startID`.
fn has_cycle(tasks: &BTreeMap<String, Task>, start_id: &str, deps: &[String]) -> bool {
    let mut visited: HashSet<String> = HashSet::new();
    let mut stack: Vec<String> = deps.to_vec();
    while let Some(current) = stack.pop() {
        if current == start_id {
            return true;
        }
        // Go `visited[current]` reads false for missing keys before setting.
        if !visited.insert(current.clone()) {
            continue;
        }
        if let Some(task) = tasks.get(&current) {
            stack.extend(task.dependencies.iter().cloned());
        }
    }
    false
}

/// Go `sortTasks`: `slices.SortStableFunc` with the blocked-last,
/// priority-then-createdAt comparison.
fn sort_tasks(tasks: &mut [TaskWithEffective]) {
    tasks.sort_by(|a, b| {
        let a_blocked = a.effective_status == STATUS_BLOCKED;
        let b_blocked = b.effective_status == STATUS_BLOCKED;
        if a_blocked != b_blocked {
            return if a_blocked {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            };
        }
        priority_order(&a.task.priority)
            .cmp(&priority_order(&b.task.priority))
            .then_with(|| a.task.created_at.cmp(&b.task.created_at))
    });
}

/// Go `taskWithEffectiveResult`.
fn task_with_effective_result(task: &Task, tasks: &BTreeMap<String, Task>) -> ToolCallResult {
    result_json(&TaskWithEffective {
        task: task.clone(),
        effective_status: effective_status(task, tasks),
    })
}

/// Go `filepath.Rel` for the absolute-path branch of `resolveDescription`
/// (both inputs absolute): strip the shared component prefix, then one `..`
/// per remaining base component. Component iteration normalizes `.` and
/// repeated separators like Go's `Clean`.
fn relativize(base: &Path, target: &Path) -> std::result::Result<PathBuf, String> {
    let base_components: Vec<_> = base.components().collect();
    let target_components: Vec<_> = target.components().collect();
    let shared = base_components
        .iter()
        .zip(&target_components)
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = PathBuf::new();
    for _ in shared..base_components.len() {
        out.push("..");
    }
    for component in &target_components[shared..] {
        out.push(component.as_os_str());
    }
    Ok(out)
}

/// Go `os.MkdirAll(..., 0o700)`: private directory on Unix; the mode is a
/// no-op elsewhere.
#[cfg(unix)]
fn create_dir_0700(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700).recursive(true);
    builder.create(dir)
}

#[cfg(not(unix))]
fn create_dir_0700(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

struct State {
    /// Go `mu sync.Mutex`, held across the whole handler.
    mu: tokio::sync::Mutex<()>,
    file_path: PathBuf,
    base_path: PathBuf,
    file_lock: FileLock,
}

impl State {
    /// Go `(*ToolSet).load`.
    fn load(&self) -> std::result::Result<TaskStore, String> {
        match std::fs::read(&self.file_path) {
            Ok(data) => {
                let store: TaskStore = serde_json::from_slice(&data)
                    .map_err(|e| format!("parsing task store: {e}"))?;
                Ok(store)
            }
            // Go `errors.Is(err, os.ErrNotExist)`: a missing store (or a
            // missing parent directory) starts empty.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TaskStore::default()),
            Err(e) => Err(format!("reading task store: {e}")),
        }
    }

    /// Go `(*ToolSet).save`.
    fn save(&self, store: &TaskStore) -> std::result::Result<(), String> {
        // Go `os.MkdirAll(filepath.Dir(t.filePath), 0o700)` on every save.
        let dir = self.file_path.parent().unwrap_or_else(|| Path::new(""));
        create_dir_0700(dir).map_err(|e| format!("creating storage directory: {e}"))?;
        let data = serde_json::to_string_pretty(store)
            .map_err(|e| format!("marshaling task store: {e}"))?;
        ruagent_support::atomicfile::write(&self.file_path, data.as_bytes(), 0o600)
            .map_err(|e| e.to_string())
    }

    /// Go `(*ToolSet).lock`.
    async fn lock(&self, ctx: &Context) -> std::result::Result<(), String> {
        self.file_lock
            .lock(ctx)
            .await
            .map_err(|e| format!("locking task store: {e}"))
    }

    /// Go `(*ToolSet).resolveDescription`: a non-empty `file_path` replaces
    /// the description with the file's content, read inside the store's
    /// base directory.
    fn resolve_description(
        &self,
        description: &str,
        file_path: &str,
    ) -> std::result::Result<String, String> {
        if file_path.is_empty() {
            return Ok(description.to_string());
        }
        // Go `os.OpenRoot(t.basePath)`: canonicalizing the root surfaces the
        // same "cannot open the directory" failure.
        std::fs::canonicalize(&self.base_path)
            .map_err(|e| format!("opening task directory: {e}"))?;
        let name = if Path::new(file_path).is_absolute() {
            let rel = relativize(&self.base_path, Path::new(file_path))
                .map_err(|e| format!("invalid file path: {e}"))?;
            rel.to_string_lossy().into_owned()
        } else {
            file_path.to_string()
        };
        // Go's `os.Root` rejects names that are absolute or carry `..`
        // components; `rooted_read` assumes a pre-validated relative name.
        let name_path = Path::new(&name);
        if name_path.is_absolute()
            || name_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(format!("reading file {file_path}: invalid argument"));
        }
        rooted_read(&self.base_path, &name).map_err(|e| format!("reading file {file_path}: {e}"))
    }

    /// Go `(*ToolSet).createTask`.
    async fn create_task(&self, ctx: &Context, args: CreateTaskArgs) -> ToolCallResult {
        // Go resolves the description and validates the priority before
        // taking the locks.
        let desc = match self.resolve_description(&args.description, &args.path) {
            Ok(desc) => desc,
            Err(e) => return ToolCallResult::error(e),
        };
        let priority = if args.priority.is_empty() {
            PRIORITY_MEDIUM.to_string()
        } else if !valid_priority(&args.priority) {
            return ToolCallResult::error(format!("invalid priority: {}", args.priority));
        } else {
            args.priority.clone()
        };

        let _mu = self.mu.lock().await;
        if let Err(e) = self.lock(ctx).await {
            return ToolCallResult::error(e);
        }
        let result = async {
            let mut store = match self.load() {
                Ok(store) => store,
                Err(e) => return ToolCallResult::error(e),
            };
            let id = Uuid::new_v4().to_string();
            let deps = args.dependencies.unwrap_or_default();
            for dep_id in &deps {
                if !store.tasks.contains_key(dep_id) {
                    return ToolCallResult::error(format!("dependency task not found: {dep_id}"));
                }
            }
            if has_cycle(&store.tasks, &id, &deps) {
                return ToolCallResult::error("adding these dependencies would create a cycle");
            }
            let task = Task {
                id,
                title: args.title,
                description: desc,
                priority,
                status: STATUS_PENDING.to_string(),
                dependencies: deps,
                created_at: now(),
                updated_at: now(),
            };
            store.tasks.insert(task.id.clone(), task.clone());
            if let Err(e) = self.save(&store) {
                return ToolCallResult::error(e);
            }
            result_json(&task)
        }
        .await;
        // Go `defer release()` ignores the unlock error.
        let _ = self.file_lock.unlock().await;
        result
    }

    /// Go `(*ToolSet).getTask` (no file lock, matching Go).
    async fn get_task(&self, args: GetTaskArgs) -> ToolCallResult {
        let _mu = self.mu.lock().await;
        let store = match self.load() {
            Ok(store) => store,
            Err(e) => return ToolCallResult::error(e),
        };
        match store.tasks.get(&args.id) {
            Some(task) => task_with_effective_result(task, &store.tasks),
            None => ToolCallResult::error(format!("task not found: {}", args.id)),
        }
    }

    /// Go `(*ToolSet).updateTask`.
    async fn update_task(&self, ctx: &Context, args: UpdateTaskArgs) -> ToolCallResult {
        let _mu = self.mu.lock().await;
        if let Err(e) = self.lock(ctx).await {
            return ToolCallResult::error(e);
        }
        let result = async {
            let mut store = match self.load() {
                Ok(store) => store,
                Err(e) => return ToolCallResult::error(e),
            };
            let Some(mut task) = store.tasks.get(&args.id).cloned() else {
                return ToolCallResult::error(format!("task not found: {}", args.id));
            };
            if !args.title.is_empty() {
                task.title = args.title.clone();
            }
            if !args.path.is_empty() || !args.description.is_empty() {
                match self.resolve_description(&args.description, &args.path) {
                    Ok(desc) => task.description = desc,
                    Err(e) => return ToolCallResult::error(e),
                }
            }
            if !args.priority.is_empty() {
                if !valid_priority(&args.priority) {
                    return ToolCallResult::error(format!("invalid priority: {}", args.priority));
                }
                task.priority = args.priority.clone();
            }
            if !args.status.is_empty() {
                if !valid_status(&args.status) {
                    return ToolCallResult::error(format!("invalid status: {}", args.status));
                }
                task.status = args.status.clone();
            }
            if let Some(deps) = &args.dependencies {
                for dep_id in deps {
                    if !store.tasks.contains_key(dep_id) {
                        return ToolCallResult::error(format!(
                            "dependency task not found: {dep_id}"
                        ));
                    }
                }
                if has_cycle(&store.tasks, &args.id, deps) {
                    return ToolCallResult::error("adding these dependencies would create a cycle");
                }
                task.dependencies = deps.clone();
            }
            task.updated_at = now();
            store.tasks.insert(args.id.clone(), task.clone());
            if let Err(e) = self.save(&store) {
                return ToolCallResult::error(e);
            }
            result_json(&task)
        }
        .await;
        let _ = self.file_lock.unlock().await;
        result
    }

    /// Go `(*ToolSet).deleteTask`.
    async fn delete_task(&self, ctx: &Context, args: DeleteTaskArgs) -> ToolCallResult {
        let _mu = self.mu.lock().await;
        if let Err(e) = self.lock(ctx).await {
            return ToolCallResult::error(e);
        }
        let result = async {
            let mut store = match self.load() {
                Ok(store) => store,
                Err(e) => return ToolCallResult::error(e),
            };
            if !store.tasks.contains_key(&args.id) {
                return ToolCallResult::error(format!("task not found: {}", args.id));
            }
            // Go prunes the deleted ID from every other task's list.
            for task in store.tasks.values_mut() {
                task.dependencies.retain(|d| d != &args.id);
            }
            store.tasks.remove(&args.id);
            if let Err(e) = self.save(&store) {
                return ToolCallResult::error(e);
            }
            result_json(&json!({"deleted": args.id}))
        }
        .await;
        let _ = self.file_lock.unlock().await;
        result
    }

    /// Go `(*ToolSet).listTasks` (no file lock, matching Go).
    async fn list_tasks(&self, args: ListTasksArgs) -> ToolCallResult {
        let _mu = self.mu.lock().await;
        let store = match self.load() {
            Ok(store) => store,
            Err(e) => return ToolCallResult::error(e),
        };
        let mut tasks: Vec<TaskWithEffective> = store
            .tasks
            .values()
            .map(|task| TaskWithEffective {
                task: task.clone(),
                effective_status: effective_status(task, &store.tasks),
            })
            .collect();
        if !args.status.is_empty() {
            tasks.retain(|t| t.effective_status == args.status);
        }
        if !args.priority.is_empty() {
            tasks.retain(|t| t.task.priority == args.priority);
        }
        sort_tasks(&mut tasks);
        // Go's nil slice marshals as `null` (empty store or empty filter).
        if tasks.is_empty() {
            return ToolCallResult::success("null".to_string());
        }
        result_json(&tasks)
    }

    /// Go `(*ToolSet).nextTask` (no file lock, matching Go). The Go handler
    /// ignores its `ToolCall` and `Runtime` arguments entirely.
    async fn next_task(&self) -> ToolCallResult {
        let _mu = self.mu.lock().await;
        let store = match self.load() {
            Ok(store) => store,
            Err(e) => return ToolCallResult::error(e),
        };
        let mut tasks: Vec<TaskWithEffective> = store
            .tasks
            .values()
            .map(|task| TaskWithEffective {
                task: task.clone(),
                effective_status: effective_status(task, &store.tasks),
            })
            .collect();
        sort_tasks(&mut tasks);
        for task in &tasks {
            if task.effective_status != STATUS_BLOCKED && task.effective_status != STATUS_DONE {
                return result_json(task);
            }
        }
        ToolCallResult::success("No actionable tasks. Everything is either done or blocked.")
    }

    /// Go `(*ToolSet).addDependency`.
    async fn add_dependency(&self, ctx: &Context, args: AddDependencyArgs) -> ToolCallResult {
        let _mu = self.mu.lock().await;
        if let Err(e) = self.lock(ctx).await {
            return ToolCallResult::error(e);
        }
        let result = async {
            let mut store = match self.load() {
                Ok(store) => store,
                Err(e) => return ToolCallResult::error(e),
            };
            let Some(mut task) = store.tasks.get(&args.task_id).cloned() else {
                return ToolCallResult::error(format!("task not found: {}", args.task_id));
            };
            if !store.tasks.contains_key(&args.depends_on_id) {
                return ToolCallResult::error(format!(
                    "dependency task not found: {}",
                    args.depends_on_id
                ));
            }
            if task.dependencies.contains(&args.depends_on_id) {
                return ToolCallResult::error("dependency already exists");
            }
            let mut new_deps = task.dependencies.clone();
            new_deps.push(args.depends_on_id.clone());
            if has_cycle(&store.tasks, &args.task_id, &new_deps) {
                return ToolCallResult::error("adding this dependency would create a cycle");
            }
            task.dependencies = new_deps;
            task.updated_at = now();
            store.tasks.insert(args.task_id.clone(), task.clone());
            if let Err(e) = self.save(&store) {
                return ToolCallResult::error(e);
            }
            result_json(&task)
        }
        .await;
        let _ = self.file_lock.unlock().await;
        result
    }

    /// Go `(*ToolSet).removeDependency`.
    async fn remove_dependency(&self, ctx: &Context, args: RemoveDependencyArgs) -> ToolCallResult {
        let _mu = self.mu.lock().await;
        if let Err(e) = self.lock(ctx).await {
            return ToolCallResult::error(e);
        }
        let result = async {
            let mut store = match self.load() {
                Ok(store) => store,
                Err(e) => return ToolCallResult::error(e),
            };
            let Some(mut task) = store.tasks.get(&args.task_id).cloned() else {
                return ToolCallResult::error(format!("task not found: {}", args.task_id));
            };
            task.dependencies.retain(|d| d != &args.depends_on_id);
            task.updated_at = now();
            store.tasks.insert(args.task_id.clone(), task.clone());
            if let Err(e) = self.save(&store) {
                return ToolCallResult::error(e);
            }
            result_json(&task)
        }
        .await;
        let _ = self.file_lock.unlock().await;
        result
    }
}

/// Go `t.nextTask` registered as a raw `tools.ToolHandler`: no typed
/// parameters, no argument unmarshaling — the call is ignored.
struct NextTaskHandler {
    state: Arc<State>,
}

#[async_trait]
impl ToolHandler for NextTaskHandler {
    async fn call(
        &self,
        _ctx: &Context,
        _call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        Ok(self.state.next_task().await)
    }
}

/// Go `ToolSet`.
pub struct TasksToolSet {
    state: Arc<State>,
}

impl TasksToolSet {
    /// Go `New`: the lock file sits next to the store (`<path>.lock`).
    pub fn new(storage_path: impl Into<PathBuf>) -> Arc<Self> {
        let file_path = storage_path.into();
        let mut lock_path = OsString::from(file_path.as_os_str());
        lock_path.push(".lock");
        let base_path = file_path
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf();
        Arc::new(Self {
            state: Arc::new(State {
                mu: tokio::sync::Mutex::new(()),
                file_path,
                base_path,
                file_lock: FileLock::new(PathBuf::from(lock_path)),
            }),
        })
    }

    /// Go `CreateToolSet` (used by the tools registry): resolves the
    /// declaration's `path` (default `tasks.json`) through `toolsetpath` and
    /// creates the storage directory.
    pub fn create_tool_set(
        toolset: &ruagent_config::latest::Toolset,
        parent_dir: &str,
        working_dir: &str,
    ) -> std::result::Result<Arc<Self>, String> {
        let storage_path = if toolset.path.is_empty() {
            "tasks.json"
        } else {
            &toolset.path
        };
        let validated_path = crate::toolsetpath::resolve(storage_path, parent_dir, working_dir)
            .map_err(|e| format!("invalid tasks storage path: {e}"))?;
        // Go `os.MkdirAll(filepath.Dir(validatedPath), 0o700)`.
        let dir = Path::new(&validated_path)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        create_dir_0700(dir)
            .map_err(|e| format!("failed to create tasks storage directory: {e}"))?;
        Ok(Self::new(validated_path))
    }

    /// Go `(*ToolSet).createTask`.
    pub async fn create_task(&self, ctx: &Context, args: CreateTaskArgs) -> ToolCallResult {
        self.state.create_task(ctx, args).await
    }

    /// Go `(*ToolSet).getTask`.
    pub async fn get_task(&self, args: GetTaskArgs) -> ToolCallResult {
        self.state.get_task(args).await
    }

    /// Go `(*ToolSet).updateTask`.
    pub async fn update_task(&self, ctx: &Context, args: UpdateTaskArgs) -> ToolCallResult {
        self.state.update_task(ctx, args).await
    }

    /// Go `(*ToolSet).deleteTask`.
    pub async fn delete_task(&self, ctx: &Context, args: DeleteTaskArgs) -> ToolCallResult {
        self.state.delete_task(ctx, args).await
    }

    /// Go `(*ToolSet).listTasks`.
    pub async fn list_tasks(&self, args: ListTasksArgs) -> ToolCallResult {
        self.state.list_tasks(args).await
    }

    /// Go `(*ToolSet).nextTask`.
    pub async fn next_task(&self) -> ToolCallResult {
        self.state.next_task().await
    }

    /// Go `(*ToolSet).addDependency`.
    pub async fn add_dependency(&self, ctx: &Context, args: AddDependencyArgs) -> ToolCallResult {
        self.state.add_dependency(ctx, args).await
    }

    /// Go `(*ToolSet).removeDependency`.
    pub async fn remove_dependency(
        &self,
        ctx: &Context,
        args: RemoveDependencyArgs,
    ) -> ToolCallResult {
        self.state.remove_dependency(ctx, args).await
    }

    /// Go `(*ToolSet).load`, exposed for the ported tests (Go tests call the
    /// unexported method directly).
    #[cfg(test)]
    pub(crate) fn load(&self) -> std::result::Result<TaskStore, String> {
        self.state.load()
    }
}

impl Instructable for TasksToolSet {
    /// Go `Instructions`.
    fn instructions(&self) -> String {
        r#"## Task Tools

Persistent task management with priorities (critical > high > medium > low), statuses (pending, in_progress, done, blocked), and dependencies. Tasks persist across sessions.

A task is automatically blocked if any dependency is not done. Use next_task to get the highest-priority actionable task."#
            .to_string()
    }
}

#[async_trait]
impl ToolSet for TasksToolSet {
    /// Go `(*ToolSet).Tools`.
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        let create_state = self.state.clone();
        let create = {
            let state = create_state.clone();
            new_handler(
                create_task_schema(),
                move |ctx: Context, args: CreateTaskArgs| {
                    let state = state.clone();
                    async move { Ok(state.create_task(&ctx, args).await) }
                },
            )
        };
        let get_state = self.state.clone();
        let get = {
            let state = get_state.clone();
            new_handler(
                get_task_schema(),
                move |_ctx: Context, args: GetTaskArgs| {
                    let state = state.clone();
                    async move { Ok(state.get_task(args).await) }
                },
            )
        };
        let update_state = self.state.clone();
        let update = {
            let state = update_state.clone();
            new_handler(
                update_task_schema(),
                move |ctx: Context, args: UpdateTaskArgs| {
                    let state = state.clone();
                    async move { Ok(state.update_task(&ctx, args).await) }
                },
            )
        };
        let delete_state = self.state.clone();
        let delete = {
            let state = delete_state.clone();
            new_handler(
                delete_task_schema(),
                move |ctx: Context, args: DeleteTaskArgs| {
                    let state = state.clone();
                    async move { Ok(state.delete_task(&ctx, args).await) }
                },
            )
        };
        let list_state = self.state.clone();
        let list = {
            let state = list_state.clone();
            new_handler(
                list_tasks_schema(),
                move |_ctx: Context, args: ListTasksArgs| {
                    let state = state.clone();
                    async move { Ok(state.list_tasks(args).await) }
                },
            )
        };
        let add = {
            let state = self.state.clone();
            new_handler(
                add_dependency_schema(),
                move |ctx: Context, args: AddDependencyArgs| {
                    let state = state.clone();
                    async move { Ok(state.add_dependency(&ctx, args).await) }
                },
            )
        };
        let remove_state = self.state.clone();
        let remove = {
            let state = remove_state.clone();
            new_handler(
                remove_dependency_schema(),
                move |ctx: Context, args: RemoveDependencyArgs| {
                    let state = state.clone();
                    async move { Ok(state.remove_dependency(&ctx, args).await) }
                },
            )
        };

        Ok(vec![
            Tool {
                name: TOOL_NAME_CREATE_TASK.into(),
                category: CATEGORY.into(),
                description: "Create a new task. Provide a title and either a description or a path to a markdown file whose content will be used as the description. Optionally set priority and dependencies on other task IDs.".into(),
                parameters: create_task_schema(),
                handler: Some(create),
                annotations: ToolAnnotations {
                    title: "Create Task".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_GET_TASK.into(),
                category: CATEGORY.into(),
                description: "Get full details of a single task by ID, including its effective status (blocked if any dependency is not done).".into(),
                parameters: get_task_schema(),
                handler: Some(get),
                annotations: ToolAnnotations {
                    title: "Get Task".into(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_UPDATE_TASK.into(),
                category: CATEGORY.into(),
                description: "Update fields of an existing task. You can change title, description (or path to re-read from file), priority, status, and dependencies.".into(),
                parameters: update_task_schema(),
                handler: Some(update),
                annotations: ToolAnnotations {
                    title: "Update Task".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_DELETE_TASK.into(),
                category: CATEGORY.into(),
                description: "Delete a task by ID. Also removes it from other tasks' dependency lists.".into(),
                parameters: delete_task_schema(),
                handler: Some(delete),
                annotations: ToolAnnotations {
                    title: "Delete Task".into(),
                    destructive_hint: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_LIST_TASKS.into(),
                category: CATEGORY.into(),
                description: "List all tasks, sorted by priority (critical first) with blocked tasks last. Optionally filter by status or priority.".into(),
                parameters: list_tasks_schema(),
                handler: Some(list),
                annotations: ToolAnnotations {
                    title: "List Tasks".into(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_NEXT_TASK.into(),
                category: CATEGORY.into(),
                description: "Get the highest-priority actionable task — one that is not blocked and not done. Great for asking 'what should I work on next?'".into(),
                // Go registers no Parameters schema and a raw handler for
                // this tool.
                parameters: Value::Null,
                handler: Some(Arc::new(NextTaskHandler {
                    state: self.state.clone(),
                })),
                annotations: ToolAnnotations {
                    title: "Next Task".into(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_ADD_DEPENDENCY.into(),
                category: CATEGORY.into(),
                description: "Add a dependency: taskId will be blocked until dependsOnId is done.".into(),
                parameters: add_dependency_schema(),
                handler: Some(add),
                annotations: ToolAnnotations {
                    title: "Add Dependency".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_REMOVE_DEPENDENCY.into(),
                category: CATEGORY.into(),
                description: "Remove a dependency from a task.".into(),
                parameters: remove_dependency_schema(),
                handler: Some(remove),
                annotations: ToolAnnotations {
                    title: "Remove Dependency".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "tasks_tests.rs"]
mod tasks_tests;
