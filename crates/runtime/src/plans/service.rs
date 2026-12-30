//! Port of docker-agent `pkg/plans/service.go`: the [`Service`] over a
//! `ruagent_tools::builtin::plan::Storage`.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_core::{Context, Error as CoreError};
use ruagent_tools::builtin::plan::{
    self as plan, CorruptPlanError, MAX_PLAN_CONTENT_SIZE, PlanNotFound, Storage, UpsertRequest,
    VersionConflictError,
};
use ruagent_tools::errors::find_in;

use super::errors::{PlansError, Result};
use super::{
    CreateRequest, DeleteRequest, ExportRequest, ExportResult, ListResult, Plan, Ref, SCOPE_SHARED,
    Scope, Service, SetStatusRequest, UpdateRequest,
};

/// Go `NewService`. Pass `plan::shared_storage()` to operate on the same
/// store, and serialize on the same mutex, as the agents' plan tools.
/// Go panics on a nil storage; an `Arc` cannot be null.
pub fn new_service(storage: Arc<dyn Storage>) -> Arc<dyn Service> {
    Arc::new(PlanService { storage })
}

struct PlanService {
    storage: Arc<dyn Storage>,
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
        let (mut summaries, warnings) =
            self.storage
                .list(ctx)
                .await
                .map_err(|err| PlansError::Storage {
                    scope: Scope::shared(),
                    op: "list".into(),
                    err,
                })?;
        // Enforce the documented order for any injected Storage.
        summaries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(ListResult {
            plans: summaries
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
        // Create-only by existence, not by revision: a stored revision of 0
        // still conflicts. Expected revision 0 guards older backends.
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
        match self
            .storage
            .delete(ctx, &req.r#ref.name, req.expected_version)
            .await
        {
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

/// Go `validateContent`: non-empty and within the content cap; exactly the
/// cap is accepted.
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

/// Go `invalidScopeError`.
fn invalid_scope_error(scope: &str) -> PlansError {
    PlansError::Validation(format!(
        "invalid plan scope {scope:?}: use {SCOPE_SHARED:?}"
    ))
}

/// Go `checkRef`.
fn check_ref(r: &Ref) -> Result<()> {
    if r.scope.0 != SCOPE_SHARED {
        return Err(invalid_scope_error(&r.scope.0));
    }
    plan::validate_name(&r.name).map_err(|e| PlansError::Validation(e.to_string()))
}

/// Go `sharedError`: maps by the storage's types, never by error text.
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

/// Go `parseUpdatedAt`: a missing or malformed timestamp degrades to
/// unknown (`None`, Go's zero time).
fn parse_updated_at(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

fn export_exists_error(path: &str) -> PlansError {
    PlansError::Validation(format!(
        "path {path:?} already exists; use force to replace it"
    ))
}

fn export_storage_error(scope: &Scope, e: std::io::Error) -> PlansError {
    PlansError::Storage {
        scope: scope.clone(),
        op: "export".into(),
        err: CoreError::Io(e),
    }
}

/// Go `writeExportFile`. The pre-check follows symlinks (Go `os.Stat`), so
/// a link to a regular file counts as an existing destination. Without
/// force the body is published by hard link, which refuses any existing
/// entry (including a dangling link); with force it replaces the entry by
/// atomic rename. Directories and non-regular files are always refused.
fn write_export_file(scope: &Scope, path: &str, content: &str, force: bool) -> Result<()> {
    let clean = ruagent_support::paths::clean(path);
    if let Ok(md) = std::fs::metadata(&clean) {
        if md.is_dir() {
            return Err(PlansError::Validation(format!(
                "path {path:?} is a directory, not a file"
            )));
        }
        if !md.is_file() {
            return Err(PlansError::Validation(format!(
                "path {path:?} exists and is not a regular file"
            )));
        }
        if !force {
            return Err(export_exists_error(path));
        }
    }
    let dir = clean.parent().unwrap_or(Path::new("."));
    if !dir.as_os_str().is_empty() {
        create_dir_all_private(dir).map_err(|e| export_storage_error(scope, e))?;
    }
    if !force {
        return match publish_export_no_replace(&clean, content) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(export_exists_error(path))
            }
            Err(e) => Err(export_storage_error(scope, e)),
            Ok(()) => Ok(()),
        };
    }
    ruagent_support::atomicfile::write(&clean, content.as_bytes(), 0o600)
        .map_err(|e| export_storage_error(scope, e))
}

/// Go `os.MkdirAll(dir, 0o700)`.
fn create_dir_all_private(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Go `publishExportNoReplace`: the body is fully written, synced and
/// closed in a temp file next to `dest`, then hard-linked into place,
/// which fails with `AlreadyExists` for any existing entry. The temp link
/// is always removed.
pub(super) fn publish_export_no_replace(dest: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = dest
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let base = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!("{base}.tmp-{}", uuid::Uuid::new_v4().simple()));
    let res = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        drop(f);
        // The create mode is subject to the umask; pin it so non-force and
        // force exports publish identical permissions.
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
