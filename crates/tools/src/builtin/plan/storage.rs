//! Plan storage from `pkg/tools/builtin/plan/{plan,memory,lock}.go`:
//! the `Storage` contract, its wire types, and the memory and filesystem
//! backends.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::{Error, Result};
use serde::{Deserialize, Serialize};

/// Go `MaxPlanContentSize`: 10 MiB; content of exactly this size is accepted.
pub const MAX_PLAN_CONTENT_SIZE: usize = 10 << 20;
/// Go `MaxPlanFileSize` (deprecated alias).
pub const MAX_PLAN_FILE_SIZE: usize = MAX_PLAN_CONTENT_SIZE;
/// Go `maxEncodedPlanSize`: worst-case JSON escaping of capped content plus
/// a metadata budget.
pub(crate) const MAX_ENCODED_PLAN_SIZE: usize = 6 * MAX_PLAN_CONTENT_SIZE + (10 << 20);
/// Go `lockFileName`: persistent cross-process sentinel; never a plan (no dot in names).
pub const LOCK_FILE_NAME: &str = ".plans.lock";
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// Go `OpenContentFile`: read-only and, on Unix, `O_NONBLOCK`, so a FIFO
/// without a writer (or a blocking device) cannot hang the open. Callers
/// validate the returned descriptor (`metadata()` on the handle, not the
/// path) and reject anything non-regular; reads of regular files are
/// unaffected by the flag.
pub fn open_content_file(path: &Path) -> std::io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    opts.open(path)
}

/// Go `ErrPlanNotFound` wrapped with the name (`"%w: %q"`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("plan not found: {0:?}")]
pub struct PlanNotFound(pub String);

/// Go `VersionConflictError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("version conflict on plan {name:?}: last_known_revision {expected} does not match current revision {current}; re-read the plan and retry")]
pub struct VersionConflictError {
    pub name: String,
    pub expected: i64,
    pub current: i64,
}

/// Go `CorruptPlanError`: the plan file exists but cannot be decoded.
#[derive(Debug, thiserror::Error)]
#[error("plan file {file} is corrupt: {err}")]
pub struct CorruptPlanError {
    /// Base name of the plan file.
    pub file: String,
    pub err: String,
}

fn other(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Other(anyhow::Error::new(e))
}

fn msg(m: String) -> Error {
    Error::Other(anyhow::anyhow!(m))
}

/// Go `ValidateName`: lowercase slug, no separators, no "..".
pub fn validate_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(msg(format!(
            "invalid plan name {name:?}: use only lowercase letters, digits, '-' and '_', starting with a letter or digit"
        )))
    }
}

/// Go `Plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Plan {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default)]
    pub revision: i64,
    #[serde(default, rename = "updatedAt")]
    pub updated_at: String,
}

/// Go `Summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Summary {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    pub revision: i64,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
}

impl From<&Plan> for Summary {
    fn from(p: &Plan) -> Self {
        Self {
            name: p.name.clone(),
            title: p.title.clone(),
            author: p.author.clone(),
            status: p.status.clone(),
            revision: p.revision,
            updated_at: p.updated_at.clone(),
        }
    }
}

/// Go `StatusView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StatusView {
    pub name: String,
    pub status: String,
    pub revision: i64,
}

/// Go `ExportResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ExportResult {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    pub revision: i64,
    #[serde(rename = "bytesWritten")]
    pub bytes_written: usize,
}

/// Go `ListResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ListResult {
    pub plans: Vec<Summary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Go `UpsertRequest`: `None` preserves the previous value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpsertRequest {
    pub name: String,
    pub content: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub status: Option<String>,
    pub expected_revision: Option<i64>,
    pub must_exist: bool,
    /// Create-only by existence (revision 0 is not proof of absence).
    pub must_not_exist: bool,
}

/// Go `Storage`.
#[async_trait]
pub trait Storage: Send + Sync {
    /// `Ok(None)` means no such plan.
    async fn get(&self, ctx: &Context, name: &str) -> Result<Option<Plan>>;
    async fn upsert(&self, ctx: &Context, req: UpsertRequest) -> Result<Plan>;
    /// Plans sorted by name plus warnings for unreadable entries.
    async fn list(&self, ctx: &Context) -> Result<(Vec<Summary>, Vec<String>)>;
    /// `Ok(false)` when there was nothing to delete.
    async fn delete(&self, ctx: &Context, name: &str, expected_revision: Option<i64>) -> Result<bool>;
    /// Go `fmt.Stringer`, used by `Describe`.
    fn describe(&self) -> Option<String> {
        None
    }
}

fn check_ctx(ctx: &Context) -> Result<()> {
    if ctx.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn now_rfc3339() -> String {
    // UTC, second precision (Go time.RFC3339).
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

// Howard Hinnant's days→civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Applies `req` to `plan` (existence and revision guards first). Shared by
/// both backends so they accept and refuse exactly the same writes.
fn apply_upsert(plan: Option<Plan>, req: &UpsertRequest) -> Result<Plan> {
    let exists = plan.is_some();
    let mut plan = plan.unwrap_or_default();
    if req.must_exist && !exists {
        return Err(other(PlanNotFound(req.name.clone())));
    }
    if req.must_not_exist && exists {
        return Err(other(VersionConflictError {
            name: req.name.clone(),
            expected: 0,
            current: plan.revision,
        }));
    }
    if let Some(expected) = req.expected_revision {
        if plan.revision != expected {
            return Err(other(VersionConflictError {
                name: req.name.clone(),
                expected,
                current: plan.revision,
            }));
        }
    }
    plan.name = req.name.clone();
    if let Some(v) = &req.content {
        plan.content = v.clone();
    }
    if let Some(v) = &req.title {
        plan.title = v.clone();
    }
    if let Some(v) = &req.author {
        plan.author = v.clone();
    }
    if let Some(v) = &req.status {
        plan.status = v.clone();
    }
    plan.revision += 1;
    plan.updated_at = now_rfc3339();
    Ok(plan)
}

/// Go `save` size checks; returns the encoding that would be persisted.
fn encode_checked(p: &Plan) -> Result<Vec<u8>> {
    if p.content.len() > MAX_PLAN_CONTENT_SIZE {
        return Err(msg(format!(
            "plan {:?} content is too large to store ({} bytes; max {MAX_PLAN_CONTENT_SIZE})",
            p.name,
            p.content.len()
        )));
    }
    let data = serde_json::to_vec_pretty(p).map_err(|e| msg(format!("marshaling plan: {e}")))?;
    if data.len() > MAX_ENCODED_PLAN_SIZE {
        return Err(msg(format!(
            "plan {:?} is too large to store ({} bytes; max {MAX_ENCODED_PLAN_SIZE})",
            p.name,
            data.len()
        )));
    }
    Ok(data)
}

/// Go `MemoryStorage`: process-local, per-instance.
#[derive(Default)]
pub struct MemoryStorage {
    plans: Mutex<BTreeMap<String, Plan>>,
}

impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl Storage for MemoryStorage {
    async fn get(&self, ctx: &Context, name: &str) -> Result<Option<Plan>> {
        validate_name(name)?;
        check_ctx(ctx)?;
        Ok(self.plans.lock().unwrap().get(name).cloned())
    }

    async fn upsert(&self, ctx: &Context, req: UpsertRequest) -> Result<Plan> {
        validate_name(&req.name)?;
        check_ctx(ctx)?;
        let mut plans = self.plans.lock().unwrap();
        let plan = apply_upsert(plans.get(&req.name).cloned(), &req)?;
        encode_checked(&plan)?;
        plans.insert(req.name.clone(), plan.clone());
        Ok(plan)
    }

    async fn list(&self, ctx: &Context) -> Result<(Vec<Summary>, Vec<String>)> {
        check_ctx(ctx)?;
        let plans = self.plans.lock().unwrap();
        Ok((plans.values().map(Summary::from).collect(), Vec::new()))
    }

    async fn delete(&self, ctx: &Context, name: &str, expected_revision: Option<i64>) -> Result<bool> {
        validate_name(name)?;
        check_ctx(ctx)?;
        let mut plans = self.plans.lock().unwrap();
        let Some(plan) = plans.get(name) else {
            return Ok(false);
        };
        if let Some(expected) = expected_revision {
            if plan.revision != expected {
                return Err(other(VersionConflictError {
                    name: name.into(),
                    expected,
                    current: plan.revision,
                }));
            }
        }
        plans.remove(name);
        Ok(true)
    }

    fn describe(&self) -> Option<String> {
        Some("memory".into())
    }
}

/// Go `FilesystemStorage`: one `<name>.json` per plan, atomic writes,
/// mutations serialized across processes by an advisory lock on a sentinel
/// file and within the process by a mutex. Reads are lock-free.
pub struct FilesystemStorage {
    mu: Mutex<()>,
    dir: PathBuf,
}

impl FilesystemStorage {
    /// The directory is created lazily on the first write.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            mu: Mutex::new(()),
            dir: dir.into(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn plan_path(&self, name: &str) -> Result<PathBuf> {
        validate_name(name)?;
        Ok(self.dir.join(format!("{name}.json")))
    }

    /// Go `load`: `Ok(None)` for a missing file; typed corrupt errors for
    /// directories, non-regular files, oversized or undecodable content.
    fn load(path: &Path) -> Result<Option<Plan>> {
        let base = path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let corrupt = |err: String| other(CorruptPlanError { file: base.clone(), err });
        let f = match open_content_file(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            // Windows refuses to open a directory as a file.
            Err(_) if path.is_dir() => return Err(corrupt("is a directory, not a plan file".into())),
            Err(e) => return Err(msg(format!("reading plan: {e}"))),
        };
        let info = f.metadata().map_err(|e| msg(format!("reading plan: {e}")))?;
        if info.is_dir() {
            return Err(corrupt("is a directory, not a plan file".into()));
        }
        if !info.is_file() {
            return Err(corrupt("not a regular file (e.g. a device or named pipe)".into()));
        }
        let mut data = Vec::new();
        f.take(MAX_ENCODED_PLAN_SIZE as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|e| msg(format!("reading plan: {e}")))?;
        if data.len() > MAX_ENCODED_PLAN_SIZE {
            return Err(corrupt(format!("file exceeds {MAX_ENCODED_PLAN_SIZE} bytes")));
        }
        serde_json::from_slice(&data)
            .map(Some)
            .map_err(|e| corrupt(e.to_string()))
    }

    fn save(&self, path: &Path, p: &Plan) -> Result<()> {
        if p.content.len() > MAX_PLAN_CONTENT_SIZE {
            return Err(msg(format!(
                "plan {:?} content is too large to store ({} bytes; max {MAX_PLAN_CONTENT_SIZE})",
                p.name,
                p.content.len()
            )));
        }
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| msg(format!("creating plans directory: {e}")))?;
        let data = encode_checked(p)?;
        ruagent_support::atomicfile::write(path, data.as_slice(), 0o600)
            .map_err(|e| msg(format!("writing plan: {e}")))
    }

    /// Go `acquireFileLock`: non-blocking attempts in a loop so the wait
    /// honours cancellation.
    async fn acquire_file_lock(&self, ctx: &Context) -> Result<File> {
        check_ctx(ctx)?;
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| msg(format!("creating plans directory: {e}")))?;
        let path = self.dir.join(LOCK_FILE_NAME);
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| msg(format!("opening plans lock file {path:?}: {e}")))?;
        loop {
            match f.try_lock() {
                Ok(()) => return Ok(f),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => {
                    return Err(msg(format!("locking plans lock file {path:?}: {e}")))
                }
            }
            tokio::select! {
                _ = ctx.cancelled() => return Err(Error::Cancelled),
                _ = tokio::time::sleep(LOCK_RETRY_INTERVAL) => {}
            }
        }
    }
}

#[async_trait]
impl Storage for FilesystemStorage {
    async fn get(&self, ctx: &Context, name: &str) -> Result<Option<Plan>> {
        let path = self.plan_path(name)?;
        check_ctx(ctx)?;
        // The filename is the authoritative key.
        Ok(Self::load(&path)?.map(|mut p| {
            p.name = name.to_string();
            p
        }))
    }

    async fn upsert(&self, ctx: &Context, req: UpsertRequest) -> Result<Plan> {
        let path = self.plan_path(&req.name)?;
        // Lock order: cross-process sentinel, then the local mutex.
        let lock = self.acquire_file_lock(ctx).await?;
        let res = {
            let _g = self.mu.lock().unwrap();
            Self::load(&path)
                .and_then(|existing| apply_upsert(existing, &req))
                .and_then(|plan| self.save(&path, &plan).map(|_| plan))
        };
        let _ = lock.unlock();
        res
    }

    async fn list(&self, ctx: &Context) -> Result<(Vec<Summary>, Vec<String>)> {
        check_ctx(ctx)?;
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((vec![], vec![])),
            Err(e) => return Err(e.into()),
        };
        let mut plans = Vec::new();
        let mut warnings = Vec::new();
        let mut names: Vec<_> = entries.filter_map(|e| e.ok()).collect();
        names.sort_by_key(|e| e.file_name());
        for entry in names {
            check_ctx(ctx)?;
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let Some(name) = file_name.strip_suffix(".json") else {
                continue;
            };
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            match Self::load(&entry.path()) {
                Ok(Some(mut p)) => {
                    p.name = name.to_string();
                    plans.push(Summary::from(&p));
                }
                Ok(None) => warnings.push(format!("skipped {name:?}: unreadable")),
                Err(e) => warnings.push(format!("skipped {name:?}: {e}")),
            }
        }
        plans.sort_by(|a, b| a.name.cmp(&b.name));
        Ok((plans, warnings))
    }

    async fn delete(&self, ctx: &Context, name: &str, expected_revision: Option<i64>) -> Result<bool> {
        let path = self.plan_path(name)?;
        let lock = self.acquire_file_lock(ctx).await?;
        let res = (|| {
            let _g = self.mu.lock().unwrap();
            // A guarded delete must read the revision; recovering a corrupt
            // plan takes an unguarded delete.
            if let Some(expected) = expected_revision {
                let Some(plan) = Self::load(&path)? else {
                    return Ok(false);
                };
                if plan.revision != expected {
                    return Err(other(VersionConflictError {
                        name: name.into(),
                        expected,
                        current: plan.revision,
                    }));
                }
            }
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e.into()),
            }
        })();
        let _ = lock.unlock();
        res
    }

    fn describe(&self) -> Option<String> {
        Some(format!("dir={}", self.dir.display()))
    }
}

/// Go `DefaultDir`: `<data dir>/plans`.
pub fn default_dir() -> PathBuf {
    ruagent_support::paths::get_data_dir().join("plans")
}

static SHARED: OnceLock<Arc<dyn Storage>> = OnceLock::new();

/// Go `SharedStorage`: the storage behind the process-wide shared toolset,
/// so host code (TUI, `pkg/plans`) serializes on the same instance.
pub fn shared_storage() -> Arc<dyn Storage> {
    SHARED
        .get_or_init(|| Arc::new(FilesystemStorage::new(default_dir())))
        .clone()
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
