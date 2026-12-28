//! Port of `pkg/tools/builtin/memory` (`memory.go`, `create.go`,
//! `creator.go`). Tool-name constants are frozen API.
//!
//! Deviations from Go:
//! - Go's `DB` interface becomes the ported `ruagent_memory::database::Database`
//!   trait (same five operations, `&Context` + async).
//! - Go's `closeDB func() error` becomes an async closer closure, because the
//!   Rust `MemoryDatabase::close` is async (it checkpoints the WAL under a
//!   tokio mutex).
//! - Go's `io.Closer` type-assertion in `CreateToolSet` is structural here:
//!   the creator owns the concrete `MemoryDatabase` and attaches its closer.

use std::any::{Any, TypeId};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::{Error, Result};
use ruagent_memory::database::sqlite::MemoryDatabase;
use ruagent_memory::database::{Database, UserMemory};
use ruagent_support::paths;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::{Describer, Instructable, Startable};
use crate::handler::new_handler;
use crate::toolsetpath;

/// Go `ToolNameAddMemory`.
pub const TOOL_NAME_ADD_MEMORY: &str = "add_memory";
/// Go `ToolNameDeleteMemory`.
pub const TOOL_NAME_DELETE_MEMORY: &str = "delete_memory";
/// Go `ToolNameGetMemories`.
pub const TOOL_NAME_GET_MEMORIES: &str = "get_memories";
/// Go `ToolNameSearchMemories`.
pub const TOOL_NAME_SEARCH_MEMORIES: &str = "search_memories";
/// Go `ToolNameUpdateMemory`.
pub const TOOL_NAME_UPDATE_MEMORY: &str = "update_memory";

/// Go `category`.
const CATEGORY: &str = "memory";

/// Go `AddMemoryArgs`.
#[derive(Deserialize)]
pub struct AddMemoryArgs {
    /// Go jsonschema: `The memory content to store`.
    pub memory: String,
    /// Go jsonschema: `Optional category to organize the memory (e.g.
    /// preference, fact, project)`; `omitempty` → defaults to empty.
    #[serde(default)]
    pub category: String,
}

/// Go `DeleteMemoryArgs`.
#[derive(Deserialize)]
pub struct DeleteMemoryArgs {
    /// Go jsonschema: `The ID of the memory to delete`.
    pub id: String,
}

/// Go `SearchMemoriesArgs`.
#[derive(Deserialize)]
pub struct SearchMemoriesArgs {
    /// Go jsonschema: `Keywords to search for in memory content
    /// (space-separated, all must match)`; `omitempty` → defaults to empty.
    #[serde(default)]
    pub query: String,
    /// Go jsonschema: `Optional category to filter by`.
    #[serde(default)]
    pub category: String,
}

/// Go `UpdateMemoryArgs`.
#[derive(Deserialize)]
pub struct UpdateMemoryArgs {
    /// Go jsonschema: `The ID of the memory to update`.
    pub id: String,
    /// Go jsonschema: `The new memory content`.
    pub memory: String,
    /// Go jsonschema: `Optional new category for the memory`.
    #[serde(default)]
    pub category: String,
}

/// Go `MustSchemaFor[AddMemoryArgs]()`.
pub fn add_memory_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "memory": {"type": "string", "description": "The memory content to store"},
            "category": {"type": "string", "description": "Optional category to organize the memory (e.g. preference, fact, project)"}
        },
        "required": ["memory"],
        "additionalProperties": false
    })
}

/// Go `MustSchemaFor[DeleteMemoryArgs]()`.
pub fn delete_memory_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {"type": "string", "description": "The ID of the memory to delete"}
        },
        "required": ["id"],
        "additionalProperties": false
    })
}

/// Go `MustSchemaFor[SearchMemoriesArgs]()`: no required fields.
pub fn search_memories_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {"type": "string", "description": "Keywords to search for in memory content (space-separated, all must match)"},
            "category": {"type": "string", "description": "Optional category to filter by"}
        },
        "additionalProperties": false
    })
}

/// Go `MustSchemaFor[UpdateMemoryArgs]()`.
pub fn update_memory_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {"type": "string", "description": "The ID of the memory to update"},
            "memory": {"type": "string", "description": "The new memory content"},
            "category": {"type": "string", "description": "Optional new category for the memory"}
        },
        "required": ["id", "memory"],
        "additionalProperties": false
    })
}

/// Go `MustSchemaFor[string]()`.
pub fn string_schema() -> Value {
    json!({"type": "string"})
}

/// Go `MustSchemaFor[[]database.UserMemory]()`: a nullable array (Go slices
/// marshal nil as `null`), items are the `UserMemory` object with `category`
/// optional.
pub fn user_memory_slice_schema() -> Value {
    json!({
        "type": ["null", "array"],
        "items": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "created_at": {"type": "string"},
                "memory": {"type": "string"},
                "category": {"type": "string"}
            },
            "required": ["id", "created_at", "memory"],
            "additionalProperties": false
        }
    })
}

/// Per-tool schema for `get_memories`, which Go registers with a nil
/// `Parameters` (the handler ignores its `map[string]any` argument). The
/// handler still needs a repair schema; an empty object schema admits the
/// `{}` the model sends.
fn no_args_schema() -> Value {
    json!({"type": "object"})
}

/// Go `closeDB func() error`, async-ified (see module docs).
type CloseDb = Arc<dyn Fn() -> BoxFuture<'static, Result<()>> + Send + Sync>;

/// Go `ToolSet`.
pub struct MemoryToolSet {
    db: Arc<dyn Database>,
    path: String,
    close_db: Option<CloseDb>,
}

impl MemoryToolSet {
    /// Go `New`: a caller-owned database, no closer attached.
    pub fn new(db: Arc<dyn Database>) -> Arc<Self> {
        Arc::new(Self {
            db,
            path: String::new(),
            close_db: None,
        })
    }

    /// Go `NewWithPath`: records the database path for user-visible
    /// identification in warnings and error messages.
    pub fn new_with_path(db: Arc<dyn Database>, db_path: String) -> Arc<Self> {
        Arc::new(Self {
            db,
            path: db_path,
            close_db: None,
        })
    }
}

impl Describer for MemoryToolSet {
    /// Go `Describe`: user-visible, secret-free description.
    fn describe(&self) -> String {
        if !self.path.is_empty() {
            format!("memory(path={})", self.path)
        } else {
            "memory".to_string()
        }
    }
}

impl Instructable for MemoryToolSet {
    fn instructions(&self) -> String {
        r#"## Memory Tools

You have persistent memory that survives across sessions. Use it silently: never mention memory operations in your replies (no "I'll remember that", "stored", "saved", "noted", "I searched my memory"). Just act on what you recall or store.

RECALL: Before acting on a request or answering a question that depends on prior context — preferences, past decisions, or personal facts like "what's my name?" — call search_memories first. Skip this only for simple greetings and self-contained informational questions.

STORE: Scan each user message for durable facts worth keeping — preferences, corrections, project conventions, tech stack, environment, constraints, and decisions — including details mentioned in passing. Corrections ("use alpine instead") are preferences; store them. Capture every distinct fact. Never store secrets, tokens, or transient debugging details.

- Use search_memories with keywords/category for targeted lookup; use get_memories only for a full dump
- Use update_memory to revise existing entries instead of adding duplicates; use add_memory only for genuinely new information
- Organize with categories: "preference", "fact", "project", "decision", "environment", "correction""#
            .to_string()
    }
}

/// Go `Start`: database initialization stays lazy until the first memory
/// operation.
#[async_trait]
impl Startable for MemoryToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        Ok(())
    }

    /// Go `Stop`: closes the database when this toolset owns it.
    async fn stop(&self, _: &Context) -> Result<()> {
        if let Some(close) = &self.close_db {
            close().await?;
        }
        Ok(())
    }
}

#[async_trait]
impl ToolSet for MemoryToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        // Each handler closure owns its own `Arc` clone of the database (the
        // `move` closures each capture by value).
        let add_handler = {
            let db = self.db.clone();
            new_handler(add_memory_schema(), move |ctx, a: AddMemoryArgs| {
                let db = db.clone();
                async move { handle_add_memory(db.as_ref(), ctx, a).await }
            })
        };
        let get_handler = {
            let db = self.db.clone();
            new_handler(no_args_schema(), move |ctx, _a: Value| {
                let db = db.clone();
                async move { handle_get_memories(db.as_ref(), ctx).await }
            })
        };
        let delete_handler = {
            let db = self.db.clone();
            new_handler(delete_memory_schema(), move |ctx, a: DeleteMemoryArgs| {
                let db = db.clone();
                async move { handle_delete_memory(db.as_ref(), ctx, a).await }
            })
        };
        let search_handler = {
            let db = self.db.clone();
            new_handler(
                search_memories_schema(),
                move |ctx, a: SearchMemoriesArgs| {
                    let db = db.clone();
                    async move { handle_search_memories(db.as_ref(), ctx, a).await }
                },
            )
        };
        let update_handler = {
            let db = self.db.clone();
            new_handler(update_memory_schema(), move |ctx, a: UpdateMemoryArgs| {
                let db = db.clone();
                async move { handle_update_memory(db.as_ref(), ctx, a).await }
            })
        };

        Ok(vec![
            Tool {
                name: TOOL_NAME_ADD_MEMORY.into(),
                category: CATEGORY.into(),
                description: "Add a new memory to the database".into(),
                parameters: add_memory_schema(),
                output_schema: string_schema(),
                handler: Some(add_handler),
                annotations: ToolAnnotations {
                    title: "Add Memory".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_GET_MEMORIES.into(),
                category: CATEGORY.into(),
                description: "Retrieve all stored memories".into(),
                // Go leaves Parameters nil for this tool.
                parameters: Value::Null,
                output_schema: user_memory_slice_schema(),
                handler: Some(get_handler),
                annotations: ToolAnnotations {
                    read_only_hint: Some(true),
                    title: "Get Memories".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_DELETE_MEMORY.into(),
                category: CATEGORY.into(),
                description: "Delete a specific memory by ID".into(),
                parameters: delete_memory_schema(),
                output_schema: string_schema(),
                handler: Some(delete_handler),
                annotations: ToolAnnotations {
                    title: "Delete Memory".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_SEARCH_MEMORIES.into(),
                category: CATEGORY.into(),
                description: "Search memories by keywords and/or category. More efficient than retrieving all memories.".into(),
                parameters: search_memories_schema(),
                output_schema: user_memory_slice_schema(),
                handler: Some(search_handler),
                annotations: ToolAnnotations {
                    read_only_hint: Some(true),
                    title: "Search Memories".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_UPDATE_MEMORY.into(),
                category: CATEGORY.into(),
                description: "Update an existing memory's content and/or category by ID".into(),
                parameters: update_memory_schema(),
                output_schema: string_schema(),
                handler: Some(update_handler),
                annotations: ToolAnnotations {
                    title: "Update Memory".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(
            self,
            cap,
            dyn Describer,
            dyn Instructable,
            dyn Startable,
            Self
        )
    }
}

/// Go `handleAddMemory`: the ID is the current Unix-nano timestamp and
/// `CreatedAt` is RFC3339 in the local zone (Go `time.RFC3339`).
async fn handle_add_memory(
    db: &dyn Database,
    ctx: Context,
    args: AddMemoryArgs,
) -> Result<ToolCallResult> {
    let (id, created_at) = now_parts();
    let memory = UserMemory {
        id,
        created_at,
        memory: args.memory,
        category: args.category,
    };
    let added_id = memory.id.clone();

    db.add_memory(&ctx, memory)
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("failed to add memory: {e}")))?;

    Ok(ToolCallResult::success(format!(
        "Memory added successfully with ID: {added_id}"
    )))
}

/// Go `handleGetMemories`.
async fn handle_get_memories(db: &dyn Database, ctx: Context) -> Result<ToolCallResult> {
    let memories = db
        .get_memories(&ctx)
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("failed to get memories: {e}")))?;

    let result = serde_json::to_string(&memories)
        .map_err(|e| Error::Other(anyhow::anyhow!("failed to marshal memories: {e}")))?;

    Ok(ToolCallResult::success(result))
}

/// Go `handleDeleteMemory`.
async fn handle_delete_memory(
    db: &dyn Database,
    ctx: Context,
    args: DeleteMemoryArgs,
) -> Result<ToolCallResult> {
    let memory = UserMemory {
        id: args.id.clone(),
        ..Default::default()
    };

    db.delete_memory(&ctx, memory)
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("failed to delete memory: {e}")))?;

    Ok(ToolCallResult::success(format!(
        "Memory with ID {} deleted successfully",
        args.id
    )))
}

/// Go `handleSearchMemories`.
async fn handle_search_memories(
    db: &dyn Database,
    ctx: Context,
    args: SearchMemoriesArgs,
) -> Result<ToolCallResult> {
    let memories = db
        .search_memories(&ctx, &args.query, &args.category)
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("failed to search memories: {e}")))?;

    let result = serde_json::to_string(&memories)
        .map_err(|e| Error::Other(anyhow::anyhow!("failed to marshal memories: {e}")))?;

    Ok(ToolCallResult::success(result))
}

/// Go `handleUpdateMemory`.
async fn handle_update_memory(
    db: &dyn Database,
    ctx: Context,
    args: UpdateMemoryArgs,
) -> Result<ToolCallResult> {
    let memory = UserMemory {
        id: args.id.clone(),
        memory: args.memory,
        category: args.category,
        ..Default::default()
    };

    db.update_memory(&ctx, memory)
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("failed to update memory: {e}")))?;

    Ok(ToolCallResult::success(format!(
        "Memory with ID {} updated successfully",
        args.id
    )))
}

/// Go `time.Now().UnixNano()` (ID) + `time.Now().Format(time.RFC3339)`
/// (CreatedAt). The two `time.Now` calls in Go land on slightly different
/// instants; the port does the same.
fn now_parts() -> (String, String) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = nanos.to_string();
    // Go `time.RFC3339` = "2006-01-02T15:04:05Z07:00" (no fractional seconds,
    // local offset).
    let created_at = chrono::Local::now()
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string();
    (id, created_at)
}

// ---- create.go ----

/// Go `CreateToolSet` (create.go:21): resolves the database path, ensures the
/// parent directory exists, and opens the (lazy) SQLite database. The owned
/// database is attached as the closer so it closes with the toolset.
pub fn create_tool_set(
    toolset: &ruagent_config::latest::Toolset,
    parent_dir: &str,
    working_dir: &str,
    config_name: &str,
) -> std::result::Result<Arc<MemoryToolSet>, String> {
    let db_path = database_path(toolset, parent_dir, working_dir, config_name)?;

    // Go os.MkdirAll(filepath.Dir(dbPath), 0o700).
    if let Some(dir) = Path::new(&db_path).parent() {
        create_db_dir(dir)
            .map_err(|e| format!("failed to create memory database directory: {e}"))?;
    }

    let db = Arc::new(MemoryDatabase::new(&db_path));
    let closer_db = db.clone();
    let close_db: CloseDb = Arc::new(move || {
        let db = closer_db.clone();
        Box::pin(async move {
            db.close()
                .await
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    });

    Ok(Arc::new(MemoryToolSet {
        db: db.clone(),
        path: db_path,
        close_db: Some(close_db),
    }))
}

/// Go `databasePath` (create.go:45): resolves the memory database path from
/// the toolset declaration, defaulting to a per-config file under the data
/// directory.
pub fn database_path(
    toolset: &ruagent_config::latest::Toolset,
    parent_dir: &str,
    working_dir: &str,
    config_name: &str,
) -> std::result::Result<String, String> {
    if !toolset.path.is_empty() {
        return toolsetpath::resolve(&toolset.path, parent_dir, working_dir)
            .map_err(|e| format!("invalid memory database path: {e}"));
    }

    let name = if config_name.is_empty() {
        "default"
    } else {
        config_name
    };
    Ok(paths::get_data_dir()
        .join("memory")
        .join(sanitize_path_segment(name))
        .join("memory.db")
        .to_string_lossy()
        .into_owned())
}

/// Go `sanitizePathSegment` (create.go:67): replaces characters illegal in a
/// single Windows path component (and control chars) with `_`. Lossy but
/// safe — the hash suffix in the config name preserves uniqueness.
fn sanitize_path_segment(s: &str) -> String {
    s.chars()
        .map(|r| match r {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect()
}

/// Go `os.MkdirAll(..., 0o700)`: private directory on Unix; the mode is a
/// no-op elsewhere.
#[cfg(unix)]
fn create_db_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700).recursive(true);
    builder.create(dir)
}

#[cfg(not(unix))]
fn create_db_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
#[path = "create_tests.rs"]
mod create_tests;
#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
