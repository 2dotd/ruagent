//! Port of `pkg/memory/database/inmemory`: a process-local [`Database`] for
//! hosts without sqlite. It follows the sqlite store: insertion order, AND
//! keyword search and the same errors. Contents are lost on exit.
//!
//! Case folding differs: sqlite's `LOWER()` folds only ASCII, this store
//! folds Unicode, so non-ASCII queries may match here and not in sqlite.

use std::sync::RwLock;

use async_trait::async_trait;
use ruagent_core::Context;

use super::{check_ctx, Error, Result, UserMemory};

#[derive(Default)]
pub struct Database {
    memories: RwLock<Vec<UserMemory>>,
}

impl Database {
    pub fn new() -> Self {
        Self::default()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Vec<UserMemory>> {
        self.memories.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Vec<UserMemory>> {
        self.memories.write().unwrap_or_else(|e| e.into_inner())
    }
}

fn matches(m: &UserMemory, words: &[String], category: &str) -> bool {
    if !category.is_empty() && m.category.to_lowercase() != category.to_lowercase() {
        return false;
    }
    let text = m.memory.to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

#[async_trait]
impl super::Database for Database {
    async fn add_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()> {
        if memory.id.is_empty() {
            return Err(Error::EmptyId);
        }
        check_ctx(ctx)?;
        let mut mems = self.write();
        if mems.iter().any(|m| m.id == memory.id) {
            return Err(Error::DuplicateId(memory.id));
        }
        mems.push(memory);
        Ok(())
    }

    async fn get_memories(&self, ctx: &Context) -> Result<Vec<UserMemory>> {
        self.search_memories(ctx, "", "").await
    }

    async fn delete_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()> {
        check_ctx(ctx)?;
        self.write().retain(|m| m.id != memory.id);
        Ok(())
    }

    /// Memories whose content contains every whitespace-separated word of
    /// `query` and whose category equals `category`, case-insensitively.
    /// An empty query or category disables that filter.
    async fn search_memories(
        &self,
        ctx: &Context,
        query: &str,
        category: &str,
    ) -> Result<Vec<UserMemory>> {
        check_ctx(ctx)?;
        let lowered = query.to_lowercase();
        let words: Vec<String> = lowered.split_whitespace().map(str::to_owned).collect();
        Ok(self
            .read()
            .iter()
            .filter(|m| matches(m, &words, category))
            .cloned()
            .collect())
    }

    async fn update_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()> {
        if memory.id.is_empty() {
            return Err(Error::EmptyId);
        }
        check_ctx(ctx)?;
        let mut mems = self.write();
        // Go `indexOf`.
        let Some(m) = mems.iter_mut().find(|m| m.id == memory.id) else {
            return Err(Error::MemoryNotFound(memory.id));
        };
        m.memory = memory.memory;
        m.category = memory.category;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::Database as _;
    use super::*;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;

    fn new_memory(id: &str, content: &str, category: &str) -> UserMemory {
        UserMemory {
            id: id.into(),
            created_at: "2024-05-01T10:00:00Z".into(),
            memory: content.into(),
            category: category.into(),
        }
    }

    fn ctx() -> Context {
        Context::background()
    }

    #[tokio::test]
    async fn test_add_memory() {
        let db = Database::new();
        let memory = new_memory("test-id-1", "Test memory content", "");
        db.add_memory(&ctx(), memory.clone()).await.unwrap();

        let err = db.add_memory(&ctx(), memory.clone()).await.unwrap_err();
        assert!(
            matches!(err, Error::DuplicateId(ref id) if id == "test-id-1"),
            "{err}"
        );

        let err = db
            .add_memory(&ctx(), new_memory("", "Empty ID memory", ""))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::EmptyId));

        let memories = db.get_memories(&ctx()).await.unwrap();
        assert_eq!(memories, vec![memory]);
    }

    #[tokio::test]
    async fn test_get_memories() {
        let db = Database::new();
        assert!(db.get_memories(&ctx()).await.unwrap().is_empty());

        let first = new_memory("test-id-1", "First test memory", "");
        let second = new_memory("test-id-2", "Second test memory", "preference");
        db.add_memory(&ctx(), first.clone()).await.unwrap();
        db.add_memory(&ctx(), second.clone()).await.unwrap();

        let mut memories = db.get_memories(&ctx()).await.unwrap();
        assert_eq!(
            memories,
            vec![first, second],
            "insertion order is preserved"
        );

        memories[0].memory = "mutated".into();
        let memories = db.get_memories(&ctx()).await.unwrap();
        assert_eq!(
            memories[0].memory, "First test memory",
            "callers get a copy"
        );
    }

    #[tokio::test]
    async fn test_delete_memory() {
        let db = Database::new();
        let memory = new_memory("test-id-1", "Test memory to delete", "");
        db.add_memory(&ctx(), memory.clone()).await.unwrap();
        db.delete_memory(&ctx(), memory).await.unwrap();
        assert!(db.get_memories(&ctx()).await.unwrap().is_empty());

        db.delete_memory(&ctx(), new_memory("non-existent-id", "", ""))
            .await
            .expect("deleting a non-existent memory is not an error");
    }

    pub(crate) fn search_cases(
    ) -> Vec<(&'static str, &'static str, &'static str, Vec<&'static str>)> {
        vec![
            ("single keyword", "Go", "", vec!["2", "3"]),
            ("multi-word AND", "Go backend", "", vec!["3"]),
            ("category filter only", "", "preference", vec!["1", "3"]),
            ("keyword plus category", "Go", "project", vec!["2"]),
            (
                "empty query returns all",
                "",
                "",
                vec!["1", "2", "3", "4", "5"],
            ),
            (
                "whitespace query returns all",
                "  \t ",
                "",
                vec!["1", "2", "3", "4", "5"],
            ),
            ("no matches", "nonexistent", "", vec![]),
            ("case insensitive", "go", "", vec!["2", "3"]),
            (
                "case insensitive category",
                "",
                "PREFERENCE",
                vec!["1", "3"],
            ),
            ("unknown category", "", "nope", vec![]),
            ("LIKE wildcards are literal", "100%", "", vec!["5"]),
            ("underscore is literal", "done_now", "", vec!["5"]),
            ("underscore does not match any char", "donexnow", "", vec![]),
        ]
    }

    pub(crate) fn search_fixture() -> Vec<UserMemory> {
        vec![
            new_memory("1", "User prefers dark mode", "preference"),
            new_memory("2", "Project uses Go and React", "project"),
            new_memory("3", "User likes Go for backend", "preference"),
            new_memory("4", "Deploy to AWS us-east-1", "project"),
            new_memory("5", "Progress is 100% done_now", "project"),
        ]
    }

    #[tokio::test]
    async fn test_search_memories() {
        let db = Database::new();
        for m in search_fixture() {
            db.add_memory(&ctx(), m).await.unwrap();
        }
        for (name, query, category, want) in search_cases() {
            let got: Vec<String> = db
                .search_memories(&ctx(), query, category)
                .await
                .unwrap()
                .into_iter()
                .map(|m| m.id)
                .collect();
            assert_eq!(got, want, "{name}");
        }
    }

    #[tokio::test]
    async fn unicode_search_folds_case() {
        let db = Database::new();
        db.add_memory(&ctx(), new_memory("u", "Ünïcode Straße", "Kategorie"))
            .await
            .unwrap();
        let got = db
            .search_memories(&ctx(), "üNÏCODE", "kategorie")
            .await
            .unwrap();
        assert_eq!(got.len(), 1);
    }

    #[tokio::test]
    async fn test_update_memory() {
        let db = Database::new();
        let memory = new_memory("upd-1", "Original content", "fact");
        db.add_memory(&ctx(), memory.clone()).await.unwrap();

        // update content and category
        db.update_memory(
            &ctx(),
            UserMemory {
                id: "upd-1".into(),
                memory: "Updated content".into(),
                category: "decision".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let memories = db.get_memories(&ctx()).await.unwrap();
        assert_eq!(memories.len(), 1);
        assert_eq!(memories[0].memory, "Updated content");
        assert_eq!(memories[0].category, "decision");
        assert_eq!(
            memories[0].created_at, memory.created_at,
            "CreatedAt is preserved"
        );

        // not found
        let err = db
            .update_memory(&ctx(), new_memory("nonexistent", "something", ""))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::MemoryNotFound(_)));
        assert!(err.to_string().contains("nonexistent"));

        // empty ID
        let err = db
            .update_memory(&ctx(), new_memory("", "something", ""))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::EmptyId));
    }

    #[tokio::test]
    async fn test_database_operations_with_canceled_context() {
        let db = Database::new();
        let c = Context::background();
        c.cancel.cancel();
        let memory = new_memory("test-id", "Test memory", "");

        assert!(matches!(
            db.add_memory(&c, memory.clone()).await,
            Err(Error::Cancelled)
        ));
        assert!(matches!(db.get_memories(&c).await, Err(Error::Cancelled)));
        assert!(matches!(
            db.delete_memory(&c, memory.clone()).await,
            Err(Error::Cancelled)
        ));
        assert!(matches!(
            db.search_memories(&c, "test", "").await,
            Err(Error::Cancelled)
        ));
        assert!(matches!(
            db.update_memory(&c, memory).await,
            Err(Error::Cancelled)
        ));

        assert!(
            db.get_memories(&ctx()).await.unwrap().is_empty(),
            "canceled operations must not mutate the store"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_concurrent_adds_preserve_all_rows() {
        let db = Arc::new(Database::new());
        const WORKERS: usize = 8;
        const PER_WORKER: usize = 25;
        let mut handles = Vec::new();
        for w in 0..WORKERS {
            let db = db.clone();
            handles.push(tokio::spawn(async move {
                for i in 0..PER_WORKER {
                    db.add_memory(
                        &ctx(),
                        new_memory(&format!("worker-{w}-{i}"), "concurrent add", ""),
                    )
                    .await
                    .unwrap();
                }
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        let memories = db.get_memories(&ctx()).await.unwrap();
        assert_eq!(memories.len(), WORKERS * PER_WORKER);
        let seen: std::collections::HashSet<_> = memories.into_iter().map(|m| m.id).collect();
        for w in 0..WORKERS {
            for i in 0..PER_WORKER {
                assert!(seen.contains(&format!("worker-{w}-{i}")));
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_concurrent_reads_during_writes() {
        let db = Arc::new(Database::new());
        let done = new_flag();
        let reader = {
            let db = db.clone();
            let done = done.clone();
            tokio::spawn(async move {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    for m in db.get_memories(&ctx()).await? {
                        if m.id.is_empty() {
                            return Err(Error::Task(format!("read malformed memory: {m:?}")));
                        }
                    }
                    tokio::task::yield_now().await;
                }
                Ok(())
            })
        };
        for i in 0..100 {
            let id = format!("rw-{i}");
            db.add_memory(&ctx(), new_memory(&id, "initial", ""))
                .await
                .unwrap();
            db.update_memory(&ctx(), new_memory(&id, "updated", ""))
                .await
                .unwrap();
            if i % 3 == 0 {
                db.delete_memory(&ctx(), new_memory(&id, "", ""))
                    .await
                    .unwrap();
            }
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        reader.await.unwrap().unwrap();
    }

    fn new_flag() -> Arc<std::sync::atomic::AtomicBool> {
        Arc::new(std::sync::atomic::AtomicBool::new(false))
    }
}
