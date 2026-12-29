//! Port of `pkg/tools/builtin/plan`: shared, named plans collaborated on by
//! agents. Tool-name constants are frozen API.

mod storage;

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

pub use storage::*;

use crate::capabilities::{Describer, Instructable};
use crate::handler::{new_handler, result_json};

/// Go `ToolNameDeletePlan`.
pub const TOOL_NAME_DELETE_PLAN: &str = "delete_plan";
/// Go `ToolNameExportPlanToFile`.
pub const TOOL_NAME_EXPORT_PLAN_TO_FILE: &str = "export_plan_to_file";
/// Go `ToolNameGetPlanStatus`.
pub const TOOL_NAME_GET_PLAN_STATUS: &str = "get_plan_status";
/// Go `ToolNameListPlans`.
pub const TOOL_NAME_LIST_PLANS: &str = "list_plans";
/// Go `ToolNameReadPlan`.
pub const TOOL_NAME_READ_PLAN: &str = "read_plan";
/// Go `ToolNameSetPlanStatus`.
pub const TOOL_NAME_SET_PLAN_STATUS: &str = "set_plan_status";
/// Go `ToolNameUpdatePlanFromFile`.
pub const TOOL_NAME_UPDATE_PLAN_FROM_FILE: &str = "update_plan_from_file";
/// Go `ToolNameWritePlan`.
pub const TOOL_NAME_WRITE_PLAN: &str = "write_plan";

/// Go `ChangeAction*`.
pub const CHANGE_ACTION_WRITE: &str = "write";
pub const CHANGE_ACTION_STATUS: &str = "status";
pub const CHANGE_ACTION_DELETE: &str = "delete";

/// Go `Change`: identity and version only, never content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub name: String,
    pub action: &'static str,
    /// Version after a write; the guard version of a delete (0 if unguarded).
    pub revision: i64,
}

pub type ChangeCallback = Arc<dyn Fn(&Change) + Send + Sync>;

/// Go `ChangeNotifier`.
pub trait ChangeNotifier: Send + Sync {
    fn subscribe_changes(&self, cb: Option<ChangeCallback>) -> crate::capabilities::Unsubscribe;
}

const INSTRUCTIONS: &str = r#"## Plan Tools

Collaborate on shared, named plans with other agents. Plans are stored in a
global shared folder, so every agent using this toolset sees the same plans.

- Use list_plans to discover existing plans.
- Use read_plan to inspect a plan before acting on or changing it.
- Use write_plan to create or update a plan by name. Writing replaces the whole
  document, so read it first and preserve any content you want to keep. Set the
  title and author (your agent name) so collaborators can see who made the
  latest change. Each write bumps the revision number.
- Use delete_plan to remove a plan once it is no longer needed.

### Editing a large plan cheaply

Relative import and export paths use your working directory; absolute paths
are used as given. Plans themselves remain in the global shared folder.

Re-sending the whole plan body on every edit is expensive. To avoid it:

1. Call export_plan_to_file to write the current plan content to a file. The
   content is written to disk and is NOT returned, so this costs no tokens.
2. Edit that file in place with your filesystem tools.
3. Call update_plan_from_file with the same path to commit the new content.

### Status

Each plan has a free-form status string (you define the vocabulary, e.g.
"idle", "in-progress", "blocked", "done"). Use set_plan_status and
get_plan_status to write and read it independently of the body, or pass status
to write_plan / update_plan_from_file.

### Concurrent edits (optimistic locking)

Reads return a revision number. When several sessions edit one plan, pass the
revision you last read as last_known_revision to write_plan, update_plan_from_file,
set_plan_status or delete_plan. If the plan changed in the meantime the write is
rejected with a version-conflict error: re-read the plan and retry.

Plan names must be lowercase and may contain only letters, digits, '-' and '_'
(for example "release-2025" or "db_migration")."#;

/// Go `ToolSet`.
pub struct PlanToolSet {
    storage: Arc<dyn Storage>,
    subs: Arc<Mutex<Subs>>,
    me: std::sync::Weak<PlanToolSet>,
}

type Subs = (HashMap<u64, ChangeCallback>, u64);

impl PlanToolSet {
    /// Go `New`: default `FilesystemStorage` at [`default_dir`].
    pub fn new() -> Arc<Self> {
        Self::with_storage(Arc::new(FilesystemStorage::new(default_dir())))
    }

    /// Go `New(WithStorage(s))`.
    pub fn with_storage(storage: Arc<dyn Storage>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            storage,
            subs: Arc::default(),
            me: me.clone(),
        })
    }

    pub fn storage(&self) -> &Arc<dyn Storage> {
        &self.storage
    }

    fn notify_change(&self, c: Change) {
        let subs: Vec<ChangeCallback> = self.subs.lock().unwrap().0.values().cloned().collect();
        for cb in subs {
            cb(&c);
        }
    }

    pub async fn write_plan(&self, ctx: &Context, a: WritePlanArgs) -> Result<ToolCallResult> {
        if a.content.is_empty() {
            return Ok(ToolCallResult::error("content must not be empty"));
        }
        self.upsert_and_notify(
            ctx,
            UpsertRequest {
                name: a.name,
                content: Some(a.content),
                title: opt_str(a.title),
                author: opt_str(a.author),
                status: opt_str(a.status),
                expected_revision: a.last_known_revision,
                ..Default::default()
            },
        )
        .await
    }

    async fn upsert_and_notify(&self, ctx: &Context, req: UpsertRequest) -> Result<ToolCallResult> {
        match self.storage.upsert(ctx, req).await {
            Ok(p) => {
                self.notify_change(Change {
                    name: p.name.clone(),
                    action: CHANGE_ACTION_WRITE,
                    revision: p.revision,
                });
                Ok(result_json(&p))
            }
            Err(e) => Ok(ToolCallResult::error(e.to_string())),
        }
    }

    pub async fn update_plan_from_file(&self, ctx: &Context, a: UpdatePlanFromFileArgs) -> Result<ToolCallResult> {
        if a.path.is_empty() {
            return Ok(ToolCallResult::error("path must not be empty"));
        }
        let content = match read_plan_file(&a.path) {
            Ok(c) => c,
            Err(e) => return Ok(ToolCallResult::error(e)),
        };
        if content.is_empty() {
            return Ok(ToolCallResult::error("file is empty; plan content must not be empty"));
        }
        self.upsert_and_notify(
            ctx,
            UpsertRequest {
                name: a.name,
                content: Some(content),
                title: opt_str(a.title),
                author: opt_str(a.author),
                status: opt_str(a.status),
                expected_revision: a.last_known_revision,
                ..Default::default()
            },
        )
        .await
    }

    pub async fn export_plan_to_file(&self, ctx: &Context, a: ExportPlanToFileArgs) -> Result<ToolCallResult> {
        if a.path.is_empty() {
            return Ok(ToolCallResult::error("path must not be empty"));
        }
        let plan = match self.storage.get(ctx, &a.name).await {
            Ok(Some(p)) => p,
            Ok(None) => return Ok(ToolCallResult::error(format!("plan {:?} not found", a.name))),
            Err(e) => return Ok(ToolCallResult::error(e.to_string())),
        };
        if let Err(e) = write_plan_file(&a.path, &plan.content) {
            return Ok(ToolCallResult::error(e));
        }
        Ok(result_json(&ExportResult {
            name: a.name,
            path: a.path,
            title: plan.title,
            status: plan.status,
            revision: plan.revision,
            bytes_written: plan.content.len(),
        }))
    }

    pub async fn set_plan_status(&self, ctx: &Context, a: SetPlanStatusArgs) -> Result<ToolCallResult> {
        if a.status.is_empty() {
            return Ok(ToolCallResult::error("status must not be empty"));
        }
        let req = UpsertRequest {
            name: a.name,
            status: Some(a.status),
            must_exist: true,
            expected_revision: a.last_known_revision,
            ..Default::default()
        };
        match self.storage.upsert(ctx, req).await {
            Ok(p) => {
                self.notify_change(Change {
                    name: p.name.clone(),
                    action: CHANGE_ACTION_STATUS,
                    revision: p.revision,
                });
                Ok(result_json(&StatusView {
                    name: p.name,
                    status: p.status,
                    revision: p.revision,
                }))
            }
            Err(e) => Ok(ToolCallResult::error(e.to_string())),
        }
    }

    pub async fn get_plan_status(&self, ctx: &Context, a: NameArgs) -> Result<ToolCallResult> {
        match self.storage.get(ctx, &a.name).await {
            Ok(Some(p)) => Ok(result_json(&StatusView {
                name: a.name,
                status: p.status,
                revision: p.revision,
            })),
            Ok(None) => Ok(ToolCallResult::error(format!("plan {:?} not found", a.name))),
            Err(e) => Ok(ToolCallResult::error(e.to_string())),
        }
    }

    pub async fn read_plan(&self, ctx: &Context, a: NameArgs) -> Result<ToolCallResult> {
        match self.storage.get(ctx, &a.name).await {
            Ok(Some(p)) => Ok(result_json(&p)),
            Ok(None) => Ok(ToolCallResult::error(format!("plan {:?} not found", a.name))),
            Err(e) => Ok(ToolCallResult::error(e.to_string())),
        }
    }

    pub async fn list_plans(&self, ctx: &Context) -> Result<ToolCallResult> {
        match self.storage.list(ctx).await {
            Ok((plans, warnings)) => Ok(result_json(&ListResult { plans, warnings })),
            Err(e) => Ok(ToolCallResult::error(e.to_string())),
        }
    }

    pub async fn delete_plan(&self, ctx: &Context, a: DeletePlanArgs) -> Result<ToolCallResult> {
        match self.storage.delete(ctx, &a.name, a.last_known_revision).await {
            Ok(true) => {
                self.notify_change(Change {
                    name: a.name.clone(),
                    action: CHANGE_ACTION_DELETE,
                    revision: a.last_known_revision.unwrap_or(0),
                });
                Ok(result_json(&json!({"deleted": a.name})))
            }
            Ok(false) => Ok(ToolCallResult::error(format!("plan {:?} not found", a.name))),
            Err(e) => Ok(ToolCallResult::error(e.to_string())),
        }
    }

    /// The tool list; `paths` rewrites file arguments (workspace binding).
    fn build_tools(self: &Arc<Self>, resolve: Option<Arc<dyn Fn(String) -> String + Send + Sync>>) -> Vec<Tool> {
        let resolve = resolve.unwrap_or_else(|| Arc::new(|p| p));
        let me = self.clone();
        let write = new_handler(write_schema(), move |ctx, a: WritePlanArgs| {
            let me = me.clone();
            async move { me.write_plan(&ctx, a).await }
        });
        let me = self.clone();
        let read = new_handler(name_schema("The name of the plan to read."), move |ctx, a: NameArgs| {
            let me = me.clone();
            async move { me.read_plan(&ctx, a).await }
        });
        let (me, r) = (self.clone(), resolve.clone());
        let update = new_handler(update_schema(), move |ctx, mut a: UpdatePlanFromFileArgs| {
            let me = me.clone();
            a.path = r(a.path);
            async move { me.update_plan_from_file(&ctx, a).await }
        });
        let (me, r) = (self.clone(), resolve);
        let export = new_handler(export_schema(), move |ctx, mut a: ExportPlanToFileArgs| {
            let me = me.clone();
            a.path = r(a.path);
            async move { me.export_plan_to_file(&ctx, a).await }
        });
        let me = self.clone();
        let set_status = new_handler(set_status_schema(), move |ctx, a: SetPlanStatusArgs| {
            let me = me.clone();
            async move { me.set_plan_status(&ctx, a).await }
        });
        let me = self.clone();
        let get_status = new_handler(
            name_schema("The name of the plan whose status to read."),
            move |ctx, a: NameArgs| {
                let me = me.clone();
                async move { me.get_plan_status(&ctx, a).await }
            },
        );
        let me = self.clone();
        let delete = new_handler(delete_schema(), move |ctx, a: DeletePlanArgs| {
            let me = me.clone();
            async move { me.delete_plan(&ctx, a).await }
        });
        let list: Arc<dyn ToolHandler> = Arc::new(ListHandler(self.clone()));

        let t = |name: &str, desc: &str, params: Value, h: Arc<dyn ToolHandler>, title: &str, ro: bool| Tool {
            name: name.into(),
            category: "plan".into(),
            description: desc.into(),
            parameters: params,
            handler: Some(h),
            annotations: ToolAnnotations {
                title: title.into(),
                read_only_hint: ro.then_some(true),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut delete_tool = t(TOOL_NAME_DELETE_PLAN, "Delete a shared plan by name.", delete_schema(), delete, "Delete Plan", false);
        delete_tool.annotations.destructive_hint = Some(true);
        vec![
            t(TOOL_NAME_WRITE_PLAN, "Create or update a shared plan by name. Replaces the entire plan content, so read it first to preserve anything you want to keep. Each write bumps the revision number.", write_schema(), write, "Write Plan", false),
            t(TOOL_NAME_READ_PLAN, "Read a shared plan by name, including its title, content, author, status, and revision number.", name_schema("The name of the plan to read."), read, "Read Plan", true),
            t(TOOL_NAME_UPDATE_PLAN_FROM_FILE, "Create or update a shared plan, taking the new content from a file on disk instead of inline. Use it together with export_plan_to_file to edit a large plan without re-sending its whole body. Each write bumps the revision number.", update_schema(), update, "Update Plan From File", false),
            t(TOOL_NAME_EXPORT_PLAN_TO_FILE, "Write a shared plan's content to a file on disk. The content is written to the file and is NOT returned, so you can materialise a plan cheaply before editing it and committing the result with update_plan_from_file.", export_schema(), export, "Export Plan To File", false),
            t(TOOL_NAME_SET_PLAN_STATUS, "Set a shared plan's free-form status (e.g. 'in-progress', 'blocked', 'done') without rewriting its body. The plan must already exist. Each call bumps the revision number.", set_status_schema(), set_status, "Set Plan Status", false),
            t(TOOL_NAME_GET_PLAN_STATUS, "Read a shared plan's free-form status and current revision without fetching its body.", name_schema("The name of the plan whose status to read."), get_status, "Get Plan Status", true),
            t(TOOL_NAME_LIST_PLANS, "List all shared plans with their name, title, author, status, and revision.", json!({"type": "object", "properties": {}}), list, "List Plans", true),
            delete_tool,
        ]
    }
}

struct ListHandler(Arc<PlanToolSet>);

#[async_trait]
impl ToolHandler for ListHandler {
    async fn call(&self, ctx: &Context, _: &ToolCall, _: &dyn ToolRuntime) -> Result<ToolCallResult> {
        self.0.list_plans(ctx).await
    }
}

fn opt_str(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WritePlanArgs {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_known_revision: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct UpdatePlanFromFileArgs {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_known_revision: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ExportPlanToFileArgs {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SetPlanStatusArgs {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_known_revision: Option<i64>,
}

/// Go `ReadPlanArgs` / `GetPlanStatusArgs`.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct NameArgs {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct DeletePlanArgs {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub last_known_revision: Option<i64>,
}

const REV_DESC: &str = "Optional optimistic-lock guard. When set, the write is rejected with a conflict error unless it matches the plan's current revision.";

fn rev() -> Value {
    json!({"type": "integer", "description": REV_DESC})
}

fn name_schema(desc: &str) -> Value {
    json!({"type": "object", "properties": {"name": {"type": "string", "description": desc}}, "required": ["name"]})
}

fn write_schema() -> Value {
    json!({"type": "object", "properties": {
        "name": {"type": "string", "description": "The plan name. Lowercase letters, digits, '-' and '_' only (e.g. 'release', 'db-migration')."},
        "content": {"type": "string", "description": "The full plan content (markdown). Replaces the existing plan."},
        "title": {"type": "string", "description": "Optional human-readable title. Preserved from the previous revision when omitted."},
        "author": {"type": "string", "description": "Optional label identifying who is writing the plan (typically the agent name). Preserved from the previous revision when omitted."},
        "status": {"type": "string", "description": "Optional free-form lifecycle status (e.g. 'in-progress', 'blocked', 'done'). Preserved from the previous revision when omitted."},
        "last_known_revision": {"type": "integer", "description": "Optional optimistic-lock guard. When set, the write is rejected with a conflict error unless it matches the plan's current revision. Obtain it by reading the plan first."}
    }, "required": ["name", "content"]})
}

fn update_schema() -> Value {
    json!({"type": "object", "properties": {
        "name": {"type": "string", "description": "The plan name. Lowercase letters, digits, '-' and '_' only."},
        "path": {"type": "string", "description": "Path to a file whose contents become the new plan content. Relative paths use your working directory. Lets you commit edits without re-sending the full plan body."},
        "title": {"type": "string", "description": "Optional human-readable title. Preserved from the previous revision when omitted."},
        "author": {"type": "string", "description": "Optional label identifying who is writing the plan. Preserved from the previous revision when omitted."},
        "status": {"type": "string", "description": "Optional free-form lifecycle status. Preserved from the previous revision when omitted."},
        "last_known_revision": rev()
    }, "required": ["name", "path"]})
}

fn export_schema() -> Value {
    json!({"type": "object", "properties": {
        "name": {"type": "string", "description": "The name of the plan to export."},
        "path": {"type": "string", "description": "Path to write the plan content to. Relative paths use your working directory. The content is written to disk and is NOT returned as tool output, so you can materialise the plan cheaply before editing it."}
    }, "required": ["name", "path"]})
}

fn set_status_schema() -> Value {
    json!({"type": "object", "properties": {
        "name": {"type": "string", "description": "The name of the plan whose status to set."},
        "status": {"type": "string", "description": "The new free-form status string (e.g. 'in-progress', 'blocked', 'done'). Defined by your own vocabulary."},
        "last_known_revision": rev()
    }, "required": ["name", "status"]})
}

fn delete_schema() -> Value {
    json!({"type": "object", "properties": {
        "name": {"type": "string", "description": "The name of the plan to delete."},
        "last_known_revision": {"type": "integer", "description": "Optional optimistic-lock guard. When set, the delete is rejected with a conflict error unless it matches the plan's current revision."}
    }, "required": ["name"]})
}

/// Go `readPlanFile`: regular files only, bounded by the content cap. The
/// checks run on the opened descriptor, so a path swapped after a stat
/// cannot slip a FIFO or device past them.
fn read_plan_file(path: &str) -> std::result::Result<String, String> {
    use std::io::Read;
    let f = match open_content_file(Path::new(path)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(format!("file {path:?} does not exist")),
        Err(e) => return Err(format!("reading plan file: {e}")),
    };
    let info = f.metadata().map_err(|e| format!("reading plan file: {e}"))?;
    if info.is_dir() {
        return Err(format!("path {path:?} is a directory, not a file"));
    }
    if !info.is_file() {
        return Err(format!("path {path:?} is not a regular file (e.g. a device or named pipe)"));
    }
    if info.len() as usize > MAX_PLAN_CONTENT_SIZE {
        return Err(format!(
            "file {path:?} is too large ({} bytes; max {MAX_PLAN_CONTENT_SIZE})",
            info.len()
        ));
    }
    let mut data = Vec::new();
    f.take(MAX_PLAN_CONTENT_SIZE as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("reading plan file: {e}"))?;
    if data.len() > MAX_PLAN_CONTENT_SIZE {
        return Err(format!("file {path:?} is too large (max {MAX_PLAN_CONTENT_SIZE} bytes)"));
    }
    String::from_utf8(data).map_err(|e| format!("reading plan file: {e}"))
}

/// Go `writePlanFile`: creates parents, writes atomically.
fn write_plan_file(path: &str, content: &str) -> std::result::Result<(), String> {
    let clean = PathBuf::from(path);
    if clean.is_dir() {
        return Err(format!("path {path:?} is a directory, not a file"));
    }
    if let Some(dir) = clean.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("creating directory for plan file: {e}"))?;
    }
    ruagent_support::atomicfile::write(&clean, content.as_bytes(), 0o600).map_err(|e| format!("writing plan file: {e}"))
}

impl Describer for PlanToolSet {
    fn describe(&self) -> String {
        match self.storage.describe() {
            Some(s) => format!("plan({s})"),
            None => "plan".into(),
        }
    }
}

impl Instructable for PlanToolSet {
    fn instructions(&self) -> String {
        INSTRUCTIONS.into()
    }
}

impl ChangeNotifier for PlanToolSet {
    fn subscribe_changes(&self, cb: Option<ChangeCallback>) -> crate::capabilities::Unsubscribe {
        let Some(cb) = cb else { return Box::new(|| {}) };
        let id = {
            let mut g = self.subs.lock().unwrap();
            let id = g.1;
            g.1 += 1;
            g.0.insert(id, cb);
            id
        };
        let subs = Arc::downgrade(&self.subs);
        // Idempotent: removing a missing id is a no-op.
        Box::new(move || {
            if let Some(s) = subs.upgrade() {
                s.lock().unwrap().0.remove(&id);
            }
        })
    }
}

#[async_trait]
impl ToolSet for PlanToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let me = self.me.upgrade().expect("PlanToolSet is always held in an Arc");
        Ok(me.build_tools(None))
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Describer, dyn Instructable, dyn ChangeNotifier, Self)
    }
}

static SHARED_TOOLSET: OnceLock<Arc<PlanToolSet>> = OnceLock::new();

/// Go `sharedToolSet`: one instance for every agent in the process.
pub fn shared_tool_set() -> Arc<PlanToolSet> {
    SHARED_TOOLSET
        .get_or_init(|| PlanToolSet::with_storage(shared_storage()))
        .clone()
}

/// Go `Creator`: binds file imports/exports to the workspace while sharing
/// plans and change notifications with every other agent.
pub fn workspace_tool_set(working_dir: &str) -> std::io::Result<Arc<dyn ToolSet>> {
    let wd = std::path::absolute(if working_dir.is_empty() { "." } else { working_dir })?;
    Ok(Arc::new(WorkspaceToolSet {
        shared: shared_tool_set(),
        working_dir: wd,
    }))
}

pub struct WorkspaceToolSet {
    shared: Arc<PlanToolSet>,
    working_dir: PathBuf,
}

impl WorkspaceToolSet {
    pub fn new(shared: Arc<PlanToolSet>, working_dir: PathBuf) -> Self {
        Self { shared, working_dir }
    }

    /// Go tests assert `workspace.workingDir`; exposed for the ported
    /// creator tests (`workspace_test.go` reads the field in-package).
    pub fn working_dir(&self) -> &std::path::Path {
        &self.working_dir
    }
}

#[async_trait]
impl ToolSet for WorkspaceToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let wd = self.working_dir.clone();
        Ok(self.shared.build_tools(Some(Arc::new(move |p: String| {
            if p.is_empty() || Path::new(&p).is_absolute() {
                p
            } else {
                wd.join(p).to_string_lossy().into_owned()
            }
        }))))
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, Self)
    }

    /// Preserves the shared notifier's identity for runtime deduplication.
    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.shared.clone())
    }
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "plan_change_tests.rs"]
mod plan_change_tests;

#[cfg(all(test, unix))]
#[path = "plan_unix_tests.rs"]
mod plan_unix_tests;
