//! Port of docker-agent `pkg/plans` (`plans.go`): the host-facing contract
//! for managing shared plans from a frontend such as a CLI or TUI, over
//! `ruagent_tools::builtin::plan::Storage`. Errors live in `errors.rs`
//! (`errors.go`), the service in `service.rs` (`service.go`).

mod errors;
mod service;

#[cfg(test)]
mod json_test;
#[cfg(test)]
mod service_test;

pub use errors::{PlansError, Result};
pub use service::new_service;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_core::Context;
use serde::{Deserialize, Serialize};

/// Go `Scope`: which plan system a plan belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct Scope(pub String);

impl Scope {
    /// Go `ScopeShared`.
    pub fn shared() -> Self {
        Scope(SCOPE_SHARED.into())
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Go `ScopeShared`: the cross-session store of named plans.
pub const SCOPE_SHARED: &str = "shared";

/// Go `Plan`: the snake_case wire contract for host consumers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Plan {
    pub scope: Scope,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// Empty in a listing; `get` populates it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    /// The optimistic-lock revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// Go `omitzero` on `time.Time`: `None` when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

/// Go `Ref`: a plan by name within a scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    pub scope: Scope,
    pub name: String,
}

/// Go `SharedRef`.
pub fn shared_ref(name: impl Into<String>) -> Ref {
    Ref {
        scope: Scope::shared(),
        name: name.into(),
    }
}

/// Go `ListResult`: warnings carry plans that exist but could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ListResult {
    pub plans: Vec<Plan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Go `CreateRequest`: create-only.
#[derive(Debug, Clone)]
pub struct CreateRequest {
    pub r#ref: Ref,
    pub content: String,
    pub title: String,
    pub author: String,
    pub status: String,
}

/// Go `UpdateRequest`: `None` metadata preserves the previous value;
/// `expected_version: None` forces.
#[derive(Debug, Clone)]
pub struct UpdateRequest {
    pub r#ref: Ref,
    pub content: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub status: Option<String>,
    pub expected_version: Option<i64>,
}

/// Go `SetStatusRequest`.
#[derive(Debug, Clone)]
pub struct SetStatusRequest {
    pub r#ref: Ref,
    pub status: String,
    pub expected_version: Option<i64>,
}

/// Go `DeleteRequest`: `expected_version: None` deletes unconditionally.
#[derive(Debug, Clone)]
pub struct DeleteRequest {
    pub r#ref: Ref,
    pub expected_version: Option<i64>,
}

/// Go `ExportRequest`: `force` replaces an existing regular file.
#[derive(Debug, Clone)]
pub struct ExportRequest {
    pub r#ref: Ref,
    pub path: String,
    pub force: bool,
}

/// Go `ExportResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportResult {
    pub scope: Scope,
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    pub bytes_written: usize,
}

/// Go `Service`: failures are [`PlansError`]s, so frontends never classify
/// by error text.
#[async_trait]
pub trait Service: Send + Sync {
    /// Plan metadata for every shared plan, sorted by name.
    async fn list(&self, ctx: &Context) -> Result<ListResult>;
    /// The full plan; a missing plan is [`PlansError::NotFound`].
    async fn get(&self, ctx: &Context, r: &Ref) -> Result<Plan>;
    /// A new shared plan; an existing name is [`PlansError::Conflict`].
    async fn create(&self, ctx: &Context, req: CreateRequest) -> Result<Plan>;
    async fn update(&self, ctx: &Context, req: UpdateRequest) -> Result<Plan>;
    async fn set_status(&self, ctx: &Context, req: SetStatusRequest) -> Result<Plan>;
    async fn delete(&self, ctx: &Context, req: DeleteRequest) -> Result<()>;
    /// Writes the content to `req.path`, creating parent directories.
    async fn export(&self, ctx: &Context, req: ExportRequest) -> Result<ExportResult>;
}
