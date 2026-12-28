//! Ports of `memory_test.go`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::schema::schema_to_map;
use ruagent_core::tools::ToolSet;
use ruagent_memory::database::{Database, UserMemory};

use crate::capabilities::Startable;
use crate::startable::{StartableOpts, StartableToolSet};

use super::*;

/// A recording stand-in for Go's testify `MockDB`: each method records its
/// arguments and returns `Ok`; `stored` is what get/search return.
struct MockDb {
    added: Mutex<Vec<UserMemory>>,
    deleted: Mutex<Vec<UserMemory>>,
    updated: Mutex<Vec<UserMemory>>,
    searched: Mutex<Vec<(String, String)>>,
    stored: Mutex<Vec<UserMemory>>,
}

impl MockDb {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            added: Mutex::new(Vec::new()),
            deleted: Mutex::new(Vec::new()),
            updated: Mutex::new(Vec::new()),
            searched: Mutex::new(Vec::new()),
            stored: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl Database for MockDb {
    async fn add_memory(
        &self,
        _ctx: &Context,
        memory: UserMemory,
    ) -> ruagent_memory::database::Result<()> {
        self.added.lock().unwrap().push(memory);
        Ok(())
    }

    async fn get_memories(
        &self,
        _ctx: &Context,
    ) -> ruagent_memory::database::Result<Vec<UserMemory>> {
        Ok(self.stored.lock().unwrap().clone())
    }

    async fn delete_memory(
        &self,
        _ctx: &Context,
        memory: UserMemory,
    ) -> ruagent_memory::database::Result<()> {
        self.deleted.lock().unwrap().push(memory);
        Ok(())
    }

    async fn search_memories(
        &self,
        _ctx: &Context,
        query: &str,
        category: &str,
    ) -> ruagent_memory::database::Result<Vec<UserMemory>> {
        self.searched
            .lock()
            .unwrap()
            .push((query.to_string(), category.to_string()));
        Ok(self.stored.lock().unwrap().clone())
    }

    async fn update_memory(
        &self,
        _ctx: &Context,
        memory: UserMemory,
    ) -> ruagent_memory::database::Result<()> {
        self.updated.lock().unwrap().push(memory);
        Ok(())
    }
}

fn ctx() -> Context {
    Context::background()
}

/// Go `TestMemoryTool_Instructions`.
#[test]
fn test_instructions() {
    let ts = MemoryToolSet::new(MockDb::new());
    let instructions = ts.instructions();
    assert!(instructions.contains("Memory Tools"));
    assert!(instructions.contains("search_memories"));
    assert!(instructions.contains("update_memory"));
    assert!(instructions.contains("preference"));
}

/// Go `TestMemoryTool_DisplayNames`.
#[tokio::test]
async fn test_display_names() {
    let ts = MemoryToolSet::new(MockDb::new());
    let all = ts.tools(&ctx()).await.unwrap();
    for tool in &all {
        assert!(!tool.display_name().is_empty());
        assert_ne!(tool.name, tool.display_name());
    }
}

/// Go `TestMemoryTool_HandleAddMemory`.
#[tokio::test]
async fn test_handle_add_memory() {
    let db = MockDb::new();
    let result = handle_add_memory(
        db.as_ref(),
        ctx(),
        AddMemoryArgs {
            memory: "test memory".into(),
            category: String::new(),
        },
    )
    .await
    .unwrap();
    assert!(result.output.contains("Memory added successfully"));
    let added = db.added.lock().unwrap();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].memory, "test memory");
}

/// Go `TestMemoryTool_HandleAddMemoryWithCategory`.
#[tokio::test]
async fn test_handle_add_memory_with_category() {
    let db = MockDb::new();
    let result = handle_add_memory(
        db.as_ref(),
        ctx(),
        AddMemoryArgs {
            memory: "prefers dark mode".into(),
            category: "preference".into(),
        },
    )
    .await
    .unwrap();
    assert!(result.output.contains("Memory added successfully"));
    let added = db.added.lock().unwrap();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].memory, "prefers dark mode");
    assert_eq!(added[0].category, "preference");
}

/// Go `TestMemoryTool_HandleGetMemories`.
#[tokio::test]
async fn test_handle_get_memories() {
    let db = MockDb::new();
    let created = now_parts().1;
    let memories = vec![
        UserMemory {
            id: "1".into(),
            created_at: created.clone(),
            memory: "memory 1".into(),
            category: String::new(),
        },
        UserMemory {
            id: "2".into(),
            created_at: created,
            memory: "memory 2".into(),
            category: String::new(),
        },
    ];
    *db.stored.lock().unwrap() = memories.clone();

    let result = handle_get_memories(db.as_ref(), ctx()).await.unwrap();
    let returned: Vec<UserMemory> = serde_json::from_str(&result.output).unwrap();
    assert_eq!(returned.len(), 2);
    assert_eq!(returned, memories);
}

/// Go `TestMemoryTool_HandleDeleteMemory`.
#[tokio::test]
async fn test_handle_delete_memory() {
    let db = MockDb::new();
    let result = handle_delete_memory(db.as_ref(), ctx(), DeleteMemoryArgs { id: "1".into() })
        .await
        .unwrap();
    assert!(result
        .output
        .contains("Memory with ID 1 deleted successfully"));
    let deleted = db.deleted.lock().unwrap();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].id, "1");
}

/// Go `TestMemoryTool_HandleSearchMemories`.
#[tokio::test]
async fn test_handle_search_memories() {
    let db = MockDb::new();
    let memories = vec![UserMemory {
        id: "1".into(),
        created_at: now_parts().1,
        memory: "User prefers dark mode".into(),
        category: "preference".into(),
    }];
    *db.stored.lock().unwrap() = memories.clone();

    let result = handle_search_memories(
        db.as_ref(),
        ctx(),
        SearchMemoriesArgs {
            query: "dark mode".into(),
            category: "preference".into(),
        },
    )
    .await
    .unwrap();
    let returned: Vec<UserMemory> = serde_json::from_str(&result.output).unwrap();
    assert_eq!(returned.len(), 1);
    assert_eq!(returned[0].memory, "User prefers dark mode");

    let searched = db.searched.lock().unwrap();
    assert_eq!(
        searched[0],
        ("dark mode".to_string(), "preference".to_string())
    );
}

/// Go `TestMemoryTool_HandleUpdateMemory`.
#[tokio::test]
async fn test_handle_update_memory() {
    let db = MockDb::new();
    let result = handle_update_memory(
        db.as_ref(),
        ctx(),
        UpdateMemoryArgs {
            id: "42".into(),
            memory: "updated content".into(),
            category: "fact".into(),
        },
    )
    .await
    .unwrap();
    assert!(result
        .output
        .contains("Memory with ID 42 updated successfully"));
    let updated = db.updated.lock().unwrap();
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].id, "42");
    assert_eq!(updated[0].memory, "updated content");
    assert_eq!(updated[0].category, "fact");
}

/// Go `TestMemoryTool_ToolCount`.
#[tokio::test]
async fn test_tool_count() {
    let ts = MemoryToolSet::new(MockDb::new());
    let all = ts.tools(&ctx()).await.unwrap();
    assert_eq!(
        all.len(),
        5,
        "Should have 5 tools: add, get, delete, search, update"
    );
}

/// Go `TestMemoryTool_OutputSchema`.
#[tokio::test]
async fn test_output_schema() {
    let ts = MemoryToolSet::new(MockDb::new());
    let all = ts.tools(&ctx()).await.unwrap();
    assert!(!all.is_empty());
    for tool in &all {
        assert!(
            !tool.output_schema.is_null(),
            "{} output schema must be set",
            tool.name
        );
    }
}

/// Go `TestMemoryTool_ParametersAreObjects`.
#[tokio::test]
async fn test_parameters_are_objects() {
    let ts = MemoryToolSet::new(MockDb::new());
    let all = ts.tools(&ctx()).await.unwrap();
    assert!(!all.is_empty());
    for tool in &all {
        let m = schema_to_map(&tool.parameters).unwrap();
        assert_eq!(m["type"], json!("object"), "{}", tool.name);
    }
}

/// Go `TestOwnedDatabaseClosesWithToolset`.
#[tokio::test]
async fn test_owned_database_closes_with_toolset() {
    let closed = Arc::new(AtomicBool::new(false));
    let mut ts = MemoryToolSet::new(MockDb::new());
    let flag = closed.clone();
    let close: CloseDb = Arc::new(move || {
        flag.store(true, Ordering::SeqCst);
        Box::pin(async { Ok::<(), Error>(()) })
    });
    Arc::get_mut(&mut ts).unwrap().close_db = Some(close);

    let managed = StartableToolSet::new(ts, StartableOpts::default());
    managed.start(&ctx()).await.unwrap();
    managed.stop_if_started(&ctx()).await.unwrap();
    assert!(closed.load(Ordering::SeqCst));

    // Caller-owned databases have no closer attached.
    let caller_owned = MemoryToolSet::new(MockDb::new());
    caller_owned.stop(&ctx()).await.unwrap();
}
