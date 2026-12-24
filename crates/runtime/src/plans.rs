//! Port of docker-agent `pkg/plans` (`plans.go`, `errors.go`, `service.go`):
//! the host-facing contract for managing shared plans, over
//! `ruagent_tools::builtin::plan::Storage`.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_core::{Context, Error as CoreError};
use ruagent_tools::builtin::plan::{
    self as plan, CorruptPlanError, PlanNotFound, Storage, UpsertRequest, VersionConflictError,
    MAX_PLAN_CONTENT_SIZE,
};
use ruagent_tools::errors::find_in;
use serde::{Deserialize, Serialize};

/// Go `Scope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct Scope(pub String);

impl Scope {
    pub fn shared() -> Self {
        Scope(SCOPE_SHARED.into())
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Go `ScopeShared`.
pub const SCOPE_SHARED: &str = "shared";

/// Go `Plan` (snake_case wire contract).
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// Go `omitzero` on `time.Time`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

/// Go `Ref`.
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

/// Go `ListResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ListResult {
    pub plans: Vec<Plan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CreateRequest {
    pub r#ref: Ref,
    pub content: String,
    pub title: String,
    pub author: String,
    pub status: String,
}

/// Nil metadata preserves; `expected_version: None` forces.
#[derive(Debug, Clone)]
pub struct UpdateRequest {
    pub r#ref: Ref,
    pub content: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub status: Option<String>,
    pub expected_version: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct SetStatusRequest {
    pub r#ref: Ref,
    pub status: String,
    pub expected_version: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct DeleteRequest {
    pub r#ref: Ref,
    pub expected_version: Option<i64>,
}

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

/// The typed errors of Go `errors.go`; messages match Go.
#[derive(Debug, thiserror::Error)]
pub enum PlansError {
    #[error("{scope} plan {name:?} not found")]
    NotFound { scope: Scope, name: String },
    #[error("{0}")]
    Validation(String),
    #[error("{scope} plan {name:?}: {err}")]
    Corrupt { scope: Scope, name: String, err: CoreError },
    #[error("{scope} plan storage failure during {op}: {err}")]
    Storage { scope: Scope, op: String, err: CoreError },
    #[error("{}", conflict_message(.name, *.expected, *.current))]
    Conflict { name: String, expected: i64, current: i64 },
}

fn conflict_message(name: &str, expected: i64, current: i64) -> String {
    if expected == 0 {
        return format!("plan {name:?} already exists (current version {current}); pick a different name, or update the existing plan");
    }
    format!("version conflict on plan {name:?}: expected version {expected} does not match current version {current}; re-read the plan and retry, or force to overwrite")
}

pub type Result<T> = std::result::Result<T, PlansError>;

/// Go `Service`.
#[async_trait]
pub trait Service: Send + Sync {
    async fn list(&self, ctx: &Context) -> Result<ListResult>;
    async fn get(&self, ctx: &Context, r: &Ref) -> Result<Plan>;
    async fn create(&self, ctx: &Context, req: CreateRequest) -> Result<Plan>;
    async fn update(&self, ctx: &Context, req: UpdateRequest) -> Result<Plan>;
    async fn set_status(&self, ctx: &Context, req: SetStatusRequest) -> Result<Plan>;
    async fn delete(&self, ctx: &Context, req: DeleteRequest) -> Result<()>;
    async fn export(&self, ctx: &Context, req: ExportRequest) -> Result<ExportResult>;
}

/// Go `NewService`. Pass `plan::shared_storage()` to share the agents' store.
pub fn new_service(storage: Arc<dyn Storage>) -> Arc<dyn Service> {
    Arc::new(PlanService { storage })
}

struct PlanService {
    storage: Arc<dyn Storage>,
}

fn validate_content(content: &str) -> Result<()> {
    if content.is_empty() {
        return Err(PlansError::Validation("content must not be empty".into()));
    }
    if content.len() > MAX_PLAN_CONTENT_SIZE {
        return Err(PlansError::Validation(format!(
            "content exceeds the maximum plan size ({} bytes; max {MAX_PLAN_CONTENT_SIZE})",
            content.len()
        )));
    }
    Ok(())
}

fn check_ref(r: &Ref) -> Result<()> {
    if r.scope.0 != SCOPE_SHARED {
        return Err(PlansError::Validation(format!(
            "invalid plan scope {:?}: use {SCOPE_SHARED:?}",
            r.scope.0
        )));
    }
    plan::validate_name(&r.name).map_err(|e| PlansError::Validation(e.to_string()))
}

/// Go `sharedError`: maps by the storage's types, never by text.
fn shared_error(op: &str, name: &str, err: CoreError) -> PlansError {
    if let Some(c) = find_in::<VersionConflictError>(&err) {
        return PlansError::Conflict {
            name: c.name.clone(),
            expected: c.expected,
            current: c.current,
        };
    }
    if find_in::<CorruptPlanError>(&err).is_some() {
        return PlansError::Corrupt {
            scope: Scope::shared(),
            name: name.into(),
            err,
        };
    }
    if find_in::<PlanNotFound>(&err).is_some() {
        return PlansError::NotFound {
            scope: Scope::shared(),
            name: name.into(),
        };
    }
    PlansError::Storage {
        scope: Scope::shared(),
        op: op.into(),
        err,
    }
}

/// Go `parseUpdatedAt`: malformed timestamps degrade to unknown.
fn parse_updated_at(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc))
}

fn shared_plan(p: plan::Plan) -> Plan {
    Plan {
        scope: Scope::shared(),
        name: p.name,
        title: p.title,
        author: p.author,
        status: p.status,
        content: p.content,
        version: Some(p.revision),
        updated_at: parse_updated_at(&p.updated_at),
    }
}

impl PlanService {
    async fn upsert(&self, ctx: &Context, op: &str, req: UpsertRequest) -> Result<Plan> {
        let name = req.name.clone();
        self.storage
            .upsert(ctx, req)
            .await
            .map(shared_plan)
            .map_err(|e| shared_error(op, &name, e))
    }
}

#[async_trait]
impl Service for PlanService {
    async fn list(&self, ctx: &Context) -> Result<ListResult> {
        let (mut sums, warnings) = self.storage.list(ctx).await.map_err(|err| PlansError::Storage {
            scope: Scope::shared(),
            op: "list".into(),
            err,
        })?;
        sums.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(ListResult {
            plans: sums
                .into_iter()
                .map(|s| Plan {
                    scope: Scope::shared(),
                    name: s.name,
                    title: s.title,
                    author: s.author,
                    status: s.status,
                    content: String::new(),
                    version: Some(s.revision),
                    updated_at: parse_updated_at(&s.updated_at),
                })
                .collect(),
            warnings,
        })
    }

    async fn get(&self, ctx: &Context, r: &Ref) -> Result<Plan> {
        check_ref(r)?;
        match self.storage.get(ctx, &r.name).await {
            Err(e) => Err(shared_error("get", &r.name, e)),
            Ok(None) => Err(PlansError::NotFound {
                scope: Scope::shared(),
                name: r.name.clone(),
            }),
            Ok(Some(p)) => Ok(shared_plan(p)),
        }
    }

    async fn create(&self, ctx: &Context, req: CreateRequest) -> Result<Plan> {
        check_ref(&req.r#ref)?;
        validate_content(&req.content)?;
        // Create-only by existence; revision 0 guards older backends too.
        self.upsert(
            ctx,
            "create",
            UpsertRequest {
                name: req.r#ref.name,
                content: Some(req.content),
                title: Some(req.title),
                author: Some(req.author),
                status: Some(req.status),
                expected_revision: Some(0),
                must_not_exist: true,
                ..Default::default()
            },
        )
        .await
    }

    async fn update(&self, ctx: &Context, req: UpdateRequest) -> Result<Plan> {
        check_ref(&req.r#ref)?;
        validate_content(&req.content)?;
        self.upsert(
            ctx,
            "update",
            UpsertRequest {
                name: req.r#ref.name,
                content: Some(req.content),
                title: req.title,
                author: req.author,
                status: req.status,
                expected_revision: req.expected_version,
                must_exist: true,
                ..Default::default()
            },
        )
        .await
    }

    async fn set_status(&self, ctx: &Context, req: SetStatusRequest) -> Result<Plan> {
        check_ref(&req.r#ref)?;
        if req.status.is_empty() {
            return Err(PlansError::Validation("status must not be empty".into()));
        }
        self.upsert(
            ctx,
            "set_status",
            UpsertRequest {
                name: req.r#ref.name,
                status: Some(req.status),
                expected_revision: req.expected_version,
                must_exist: true,
                ..Default::default()
            },
        )
        .await
    }

    async fn delete(&self, ctx: &Context, req: DeleteRequest) -> Result<()> {
        check_ref(&req.r#ref)?;
        match self.storage.delete(ctx, &req.r#ref.name, req.expected_version).await {
            Err(e) => Err(shared_error("delete", &req.r#ref.name, e)),
            Ok(false) => Err(PlansError::NotFound {
                scope: Scope::shared(),
                name: req.r#ref.name,
            }),
            Ok(true) => Ok(()),
        }
    }

    async fn export(&self, ctx: &Context, req: ExportRequest) -> Result<ExportResult> {
        if req.path.is_empty() {
            return Err(PlansError::Validation("path must not be empty".into()));
        }
        let p = self.get(ctx, &req.r#ref).await?;
        write_export_file(&p.scope, &req.path, &p.content, req.force)?;
        Ok(ExportResult {
            scope: p.scope,
            name: p.name,
            path: req.path,
            version: p.version,
            bytes_written: p.content.len(),
        })
    }
}

fn export_exists(path: &str) -> PlansError {
    PlansError::Validation(format!("path {path:?} already exists; use force to replace it"))
}

fn storage_err(scope: &Scope, e: std::io::Error) -> PlansError {
    PlansError::Storage {
        scope: scope.clone(),
        op: "export".into(),
        err: CoreError::Io(e),
    }
}

/// Go `writeExportFile`: refuses directories and non-regular files; without
/// force publishes via hard link (never replaces), with force via atomic
/// rename.
fn write_export_file(scope: &Scope, path: &str, content: &str, force: bool) -> Result<()> {
    let clean = Path::new(path);
    // Lstat: a symlink entry is "not a regular file" unless forced over.
    if let Ok(md) = std::fs::symlink_metadata(clean) {
        if md.is_dir() {
            return Err(PlansError::Validation(format!("path {path:?} is a directory, not a file")));
        }
        if !force {
            if !md.is_file() {
                return Err(PlansError::Validation(format!(
                    "path {path:?} exists and is not a regular file"
                )));
            }
            return Err(export_exists(path));
        }
        if !md.is_file() && !md.file_type().is_symlink() {
            return Err(PlansError::Validation(format!(
                "path {path:?} exists and is not a regular file"
            )));
        }
    }
    if let Some(dir) = clean.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| storage_err(scope, e))?;
    }
    if !force {
        return match publish_export_no_replace(clean, content) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(export_exists(path)),
            Err(e) => Err(storage_err(scope, e)),
            Ok(()) => Ok(()),
        };
    }
    if std::fs::symlink_metadata(clean).is_ok_and(|m| m.file_type().is_symlink()) {
        // Replace the link entry, not its target.
        std::fs::remove_file(clean).map_err(|e| storage_err(scope, e))?;
    }
    ruagent_support::atomicfile::write(clean, content.as_bytes(), 0o600).map_err(|e| storage_err(scope, e))
}

/// Go `publishExportNoReplace`: write+sync a temp file, then hard-link it
/// into place (fails with AlreadyExists for any existing entry).
pub fn publish_export_no_replace(dest: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = dest.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let base = dest.file_name().and_then(|n| n.to_str()).unwrap_or("export");
    let tmp = dir.join(format!("{base}.tmp-{}", uuid::Uuid::new_v4().simple()));
    let res = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::hard_link(&tmp, dest)
    })();
    let _ = std::fs::remove_file(&tmp);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use plan::MemoryStorage;

    fn svc() -> Arc<dyn Service> {
        new_service(Arc::new(MemoryStorage::new()))
    }
    fn ctx() -> Context {
        Context::background()
    }
    async fn create(s: &Arc<dyn Service>, name: &str, content: &str) -> Plan {
        s.create(
            &ctx(),
            CreateRequest {
                r#ref: shared_ref(name),
                content: content.into(),
                title: "T".into(),
                author: "me".into(),
                status: "draft".into(),
            },
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn list_empty_serializes_as_array_and_is_metadata_only() {
        let s = svc();
        let r = s.list(&ctx()).await.unwrap();
        assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::json!({"plans": []}));
        create(&s, "b", "body b").await;
        create(&s, "a", "body a").await;
        let r = s.list(&ctx()).await.unwrap();
        let names: Vec<_> = r.plans.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["a", "b"], "sorted by name");
        assert!(r.plans.iter().all(|p| p.content.is_empty() && p.version.is_some()));
    }

    #[tokio::test]
    async fn get_create_and_errors() {
        let s = svc();
        let p = create(&s, "p1", "hello").await;
        assert_eq!((p.scope.0.as_str(), p.title.as_str(), p.status.as_str()), ("shared", "T", "draft"));
        let g = s.get(&ctx(), &shared_ref("p1")).await.unwrap();
        assert_eq!(g.content, "hello");
        assert_eq!(g.version, p.version);

        let e = s.get(&ctx(), &shared_ref("missing")).await.unwrap_err();
        assert_eq!(e.to_string(), "shared plan \"missing\" not found");
        assert!(matches!(s.get(&ctx(), &shared_ref("Bad Name")).await, Err(PlansError::Validation(_))));
        let e = s
            .get(&ctx(), &Ref { scope: Scope("session".into()), name: "p1".into() })
            .await
            .unwrap_err();
        assert_eq!(e.to_string(), "invalid plan scope \"session\": use \"shared\"");

        // Create-only.
        let e = s
            .create(&ctx(), CreateRequest { r#ref: shared_ref("p1"), content: "x".into(), title: String::new(), author: String::new(), status: String::new() })
            .await
            .unwrap_err();
        assert!(matches!(e, PlansError::Conflict { expected: 0, .. }));
        assert!(e.to_string().contains("already exists"), "{e}");
        let e = s
            .create(&ctx(), CreateRequest { r#ref: shared_ref("p2"), content: String::new(), title: String::new(), author: String::new(), status: String::new() })
            .await
            .unwrap_err();
        assert_eq!(e.to_string(), "content must not be empty");
    }

    #[tokio::test]
    async fn content_size_cap() {
        let s = svc();
        let at_cap = "x".repeat(MAX_PLAN_CONTENT_SIZE);
        create(&s, "big", &at_cap).await;
        let e = s
            .update(&ctx(), UpdateRequest { r#ref: shared_ref("big"), content: format!("{at_cap}y"), title: None, author: None, status: None, expected_version: None })
            .await
            .unwrap_err();
        assert!(e.to_string().starts_with("content exceeds the maximum plan size"));
    }

    #[tokio::test]
    async fn update_preserves_metadata_and_conflicts() {
        let s = svc();
        let p = create(&s, "p", "v1").await;
        let u = s
            .update(&ctx(), UpdateRequest { r#ref: shared_ref("p"), content: "v2".into(), title: None, author: None, status: None, expected_version: p.version })
            .await
            .unwrap();
        assert_eq!((u.title.as_str(), u.status.as_str(), u.content.as_str()), ("T", "draft", "v2"));
        let e = s
            .update(&ctx(), UpdateRequest { r#ref: shared_ref("p"), content: "stale".into(), title: None, author: None, status: None, expected_version: p.version })
            .await
            .unwrap_err();
        assert!(matches!(e, PlansError::Conflict { .. }));
        assert!(e.to_string().contains("re-read the plan and retry, or force to overwrite"));
        assert_eq!(s.get(&ctx(), &shared_ref("p")).await.unwrap().content, "v2", "newer content kept");
        // Force.
        let f = s
            .update(&ctx(), UpdateRequest { r#ref: shared_ref("p"), content: "forced".into(), title: Some(String::new()), author: None, status: None, expected_version: None })
            .await
            .unwrap();
        assert_eq!((f.content.as_str(), f.title.as_str()), ("forced", ""));
        let e = s
            .update(&ctx(), UpdateRequest { r#ref: shared_ref("nope"), content: "x".into(), title: None, author: None, status: None, expected_version: None })
            .await
            .unwrap_err();
        assert!(matches!(e, PlansError::NotFound { .. }), "{e:?}");
    }

    #[tokio::test]
    async fn set_status_and_delete() {
        let s = svc();
        let p = create(&s, "p", "body").await;
        let u = s
            .set_status(&ctx(), SetStatusRequest { r#ref: shared_ref("p"), status: "in review!".into(), expected_version: p.version })
            .await
            .unwrap();
        assert_eq!((u.status.as_str(), u.content.as_str()), ("in review!", "body"));
        assert!(matches!(
            s.set_status(&ctx(), SetStatusRequest { r#ref: shared_ref("p"), status: String::new(), expected_version: None }).await,
            Err(PlansError::Validation(m)) if m == "status must not be empty"
        ));
        assert!(matches!(
            s.set_status(&ctx(), SetStatusRequest { r#ref: shared_ref("p"), status: "x".into(), expected_version: p.version }).await,
            Err(PlansError::Conflict { .. })
        ));
        assert!(matches!(
            s.delete(&ctx(), DeleteRequest { r#ref: shared_ref("p"), expected_version: p.version }).await,
            Err(PlansError::Conflict { .. })
        ));
        s.delete(&ctx(), DeleteRequest { r#ref: shared_ref("p"), expected_version: u.version }).await.unwrap();
        assert!(matches!(
            s.delete(&ctx(), DeleteRequest { r#ref: shared_ref("p"), expected_version: None }).await,
            Err(PlansError::NotFound { .. })
        ));
    }

    #[tokio::test]
    async fn export_refuses_existing_unless_forced() {
        let s = svc();
        create(&s, "p", "exported body").await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/out.md").to_string_lossy().to_string();
        let r = s.export(&ctx(), ExportRequest { r#ref: shared_ref("p"), path: path.clone(), force: false }).await.unwrap();
        assert_eq!(r.bytes_written, 13);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "exported body");
        let e = s.export(&ctx(), ExportRequest { r#ref: shared_ref("p"), path: path.clone(), force: false }).await.unwrap_err();
        assert!(e.to_string().contains("already exists; use force to replace it"));
        std::fs::write(&path, "old").unwrap();
        s.export(&ctx(), ExportRequest { r#ref: shared_ref("p"), path: path.clone(), force: true }).await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "exported body");
        let d = dir.path().to_string_lossy().to_string();
        let e = s.export(&ctx(), ExportRequest { r#ref: shared_ref("p"), path: d, force: true }).await.unwrap_err();
        assert!(e.to_string().contains("is a directory"));
        assert!(matches!(
            s.export(&ctx(), ExportRequest { r#ref: shared_ref("p"), path: String::new(), force: false }).await,
            Err(PlansError::Validation(_))
        ));
        assert!(matches!(
            s.export(&ctx(), ExportRequest { r#ref: shared_ref("zz"), path: "x".into(), force: false }).await,
            Err(PlansError::NotFound { .. })
        ));
        // No temp files left behind.
        let left: Vec<_> = std::fs::read_dir(dir.path().join("sub")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    #[tokio::test]
    async fn concurrent_non_force_exports_have_one_winner() {
        let s = svc();
        create(&s, "p", "body").await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.md").to_string_lossy().to_string();
        let c = ctx();
        let futs = (0..8).map(|_| s.export(&c, ExportRequest { r#ref: shared_ref("p"), path: path.clone(), force: false }));
        let ok = futures::future::join_all(futs).await.into_iter().filter(|r| r.is_ok()).count();
        assert_eq!(ok, 1);
    }

    #[test]
    fn publish_no_replace_refuses_existing() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f");
        publish_export_no_replace(&dest, "a").unwrap();
        let e = publish_export_no_replace(&dest, "b").unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "a");
    }

    #[test]
    fn json_shapes() {
        let p = Plan {
            scope: Scope::shared(),
            name: "n".into(),
            version: Some(2),
            updated_at: parse_updated_at("2026-01-02T03:04:05Z"),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"scope":"shared","name":"n","version":2,"updated_at":"2026-01-02T03:04:05Z"})
        );
        let zero = Plan { scope: Scope::shared(), name: "n".into(), ..Default::default() };
        assert_eq!(serde_json::to_value(&zero).unwrap(), serde_json::json!({"scope":"shared","name":"n"}));
        let back: Plan = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        assert!(parse_updated_at("garbage").is_none());
        let r = ExportResult { scope: Scope::shared(), name: "n".into(), path: "/p".into(), version: None, bytes_written: 0 };
        assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::json!({"scope":"shared","name":"n","path":"/p","bytes_written":0}));
    }
}
