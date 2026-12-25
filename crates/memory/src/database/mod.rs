//! Port of `pkg/memory/database`: the `Database` contract, the `UserMemory`
//! record and the cross-process write lock.

pub mod inmemory;
mod lock;
pub mod sqlite;

pub use lock::{lock_path_for_database, FileLock};

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_support::sqliteutil::{self, rusqlite};
use serde::{Deserialize, Serialize};

/// Go `UserMemory`; JSON tags are wire API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMemory {
    pub id: String,
    pub created_at: String,
    pub memory: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
}

/// Go sentinel and wrapped errors. `{0}` payloads are the memory ID that Go
/// appends with `fmt.Errorf("%w: %s", …)`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Go `ErrEmptyID`.
    #[error("memory ID cannot be empty")]
    EmptyId,
    /// Go `ErrMemoryNotFound` wrapped with the ID.
    #[error("memory not found: {0}")]
    MemoryNotFound(String),
    /// Go `inmemory.ErrDuplicateID` wrapped with the ID.
    #[error("memory ID already exists: {0}")]
    DuplicateId(String),
    /// Go `context.Canceled`.
    #[error("context canceled")]
    Cancelled,
    #[error("creating memory lock directory {dir:?}: {source}")]
    LockDir {
        dir: String,
        #[source]
        source: std::io::Error,
    },
    #[error("opening memory lock file {path:?}: {source}")]
    LockOpen {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("locking memory lock file {path:?}: {source}")]
    LockFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("unlocking memory lock file {path:?}: {source}")]
    Unlock {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("memory database migration failed: {0}")]
    Migration(#[source] rusqlite::Error),
    #[error(transparent)]
    Open(#[from] sqliteutil::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("memory database task failed: {0}")]
    Task(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<Error> for ruagent_core::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Cancelled => ruagent_core::Error::Cancelled,
            other => ruagent_core::Error::Other(other.into()),
        }
    }
}

/// Go `database.Database`. Go returns a nil slice for "no rows"; Rust returns
/// an empty `Vec`.
#[async_trait]
pub trait Database: Send + Sync {
    async fn add_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()>;
    async fn get_memories(&self, ctx: &Context) -> Result<Vec<UserMemory>>;
    async fn delete_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()>;
    async fn search_memories(
        &self,
        ctx: &Context,
        query: &str,
        category: &str,
    ) -> Result<Vec<UserMemory>>;
    async fn update_memory(&self, ctx: &Context, memory: UserMemory) -> Result<()>;
}

pub(crate) fn check_ctx(ctx: &Context) -> Result<()> {
    if ctx.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_memory_json_tags_match_go() {
        let m = UserMemory {
            id: "1".into(),
            created_at: "2024-01-01T00:00:00Z".into(),
            memory: "x".into(),
            category: String::new(),
        };
        assert_eq!(
            serde_json::to_string(&m).unwrap(),
            r#"{"id":"1","created_at":"2024-01-01T00:00:00Z","memory":"x"}"#
        );
        let with_cat = UserMemory {
            category: "pref".into(),
            ..m
        };
        let json = serde_json::to_string(&with_cat).unwrap();
        assert!(json.ends_with(r#""category":"pref"}"#), "{json}");
        let back: UserMemory = serde_json::from_str(&json).unwrap();
        assert_eq!(back, with_cat);
    }

    #[test]
    fn missing_category_deserializes_empty() {
        let m: UserMemory =
            serde_json::from_str(r#"{"id":"1","created_at":"t","memory":"m"}"#).unwrap();
        assert_eq!(m.category, "");
    }

    #[test]
    fn sentinel_messages_match_go() {
        assert_eq!(Error::EmptyId.to_string(), "memory ID cannot be empty");
        assert_eq!(
            Error::MemoryNotFound("abc".into()).to_string(),
            "memory not found: abc"
        );
        assert_eq!(
            Error::DuplicateId("abc".into()).to_string(),
            "memory ID already exists: abc"
        );
    }

    #[test]
    fn cancelled_maps_to_core_cancelled() {
        let e: ruagent_core::Error = Error::Cancelled.into();
        assert!(matches!(e, ruagent_core::Error::Cancelled));
        let e: ruagent_core::Error = Error::EmptyId.into();
        assert_eq!(e.to_string(), "memory ID cannot be empty");
    }
}
