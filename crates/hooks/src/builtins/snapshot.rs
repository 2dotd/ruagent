//! Port of `builtins/snapshot.go`: per-session shadow-git checkpoints that
//! back /undo, /snapshots and /reset, over `platform_ext::snapshot`. The
//! [`SnapshotManager`] trait lets tests swap the shadow repository.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_platform_ext::snapshot;

use super::{AutoInjector, BuiltinResult};
use crate::config::{builtin_hook, Config};
use crate::handler::{builtin_fn, Registry};
use crate::types::{EventType, Input};

pub const SNAPSHOT: &str = "snapshot";

/// Go `snapshot.Patch`.
pub use ruagent_platform_ext::snapshot::Patch as SnapshotPatch;

/// The `snapshot.Repo` operations the builtin uses.
#[async_trait]
pub trait SnapshotRepo: Send + Sync {
    async fn track(&self, ctx: &Context) -> anyhow::Result<String>;
    async fn patch(&self, ctx: &Context, hash: &str) -> anyhow::Result<SnapshotPatch>;
    async fn revert(&self, ctx: &Context, patches: &[SnapshotPatch]) -> anyhow::Result<()>;
    async fn cleanup(&self, ctx: &Context) -> anyhow::Result<()>;
}

/// The `snapshot.Manager` operation the builtin uses. `Ok(None)` is Go's
/// `ErrNotGitRepository`.
#[async_trait]
pub trait SnapshotManager: Send + Sync {
    async fn open(&self, ctx: &Context, dir: &str)
        -> anyhow::Result<Option<Arc<dyn SnapshotRepo>>>;
}

/// Go `SnapshotInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SnapshotInfo {
    pub files: usize,
}

/// Go `SnapshotController`: drives /undo, /snapshots, /reset.
#[async_trait]
pub trait SnapshotController: AutoInjector {
    fn enabled(&self) -> bool;
    /// `(files restored, something to undo)`.
    async fn undo_last(
        &self,
        ctx: &Context,
        session_id: &str,
        cwd: &str,
    ) -> anyhow::Result<(usize, bool)>;
    fn list(&self, session_id: &str) -> Vec<SnapshotInfo>;
    async fn reset(
        &self,
        ctx: &Context,
        session_id: &str,
        cwd: &str,
        keep: usize,
    ) -> anyhow::Result<(usize, bool)>;
}

#[derive(Clone)]
struct Checkpoint {
    hash: String,
    files: Vec<String>,
}

#[derive(Default)]
struct Session {
    turn: String,
    tools: HashMap<String, String>,
    history: Vec<Checkpoint>,
}

pub(crate) struct SnapshotBuiltin {
    manager: Arc<dyn SnapshotManager>,
    sessions: Mutex<HashMap<String, Session>>,
    enabled: bool,
}

impl SnapshotBuiltin {
    fn with<R>(&self, id: &str, f: impl FnOnce(&mut Session) -> R) -> R {
        let mut s = self.sessions.lock().unwrap();
        f(s.entry(id.to_string()).or_default())
    }

    fn push_checkpoint(&self, id: &str, c: Checkpoint) {
        if !c.files.is_empty() {
            self.with(id, |s| s.history.push(c));
        }
    }

    pub(crate) async fn hook(&self, ctx: &Context, input: &Input) -> BuiltinResult {
        if input.cwd.is_empty() || input.session_id.is_empty() {
            return Ok(None);
        }
        let repo = match self.manager.open(ctx, &input.cwd).await {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(None),
            Err(e) => {
                tracing::debug!(cwd = %input.cwd, error = %e, "snapshot hook: open repository failed; skipping");
                return Ok(None);
            }
        };
        let repo = repo.as_ref();
        let cwd = input.cwd.as_str();
        let id = input.session_id.as_str();
        let e = &input.hook_event_name;
        if *e == EventType::SESSION_START {
            track(ctx, repo, cwd).await;
        } else if *e == EventType::TURN_START {
            if let Some(h) = track(ctx, repo, cwd).await {
                self.with(id, |s| s.turn = h);
            }
        } else if *e == EventType::PRE_TOOL_USE {
            if !input.tool_use_id.is_empty() {
                if let Some(h) = track(ctx, repo, cwd).await {
                    self.with(id, |s| s.tools.insert(input.tool_use_id.clone(), h));
                }
            }
        } else if *e == EventType::POST_TOOL_USE || *e == EventType::TURN_END {
            let hash = if *e == EventType::TURN_END {
                self.with(id, |s| std::mem::take(&mut s.turn))
            } else if input.tool_use_id.is_empty() {
                String::new()
            } else {
                self.with(id, |s| s.tools.remove(&input.tool_use_id))
                    .unwrap_or_default()
            };
            if hash.is_empty() {
                return Ok(None);
            }
            if let Some((hash, patch, after)) = patch_from(ctx, repo, cwd, hash).await {
                if !patch.files.is_empty() {
                    // Go `logPatch`.
                    let (scope, label) = if *e == EventType::TURN_END {
                        ("turn", input.reason.as_str())
                    } else {
                        ("tool", input.tool_name.as_str())
                    };
                    tracing::debug!(scope, session_id = id, label, hash = %patch.hash, after = %after, files = patch.files.len(), "snapshot captured changes");
                }
                self.push_checkpoint(
                    id,
                    Checkpoint {
                        hash,
                        files: patch.files,
                    },
                );
            }
        } else if *e == EventType::SESSION_END {
            if let Err(err) = repo.cleanup(ctx).await {
                tracing::debug!(cwd = %input.cwd, error = %err, "snapshot hook: cleanup failed");
            }
        } else {
            tracing::debug!(event = %e, "snapshot hook configured on unsupported event; skipping");
        }
        Ok(None)
    }
}

async fn track(ctx: &Context, repo: &dyn SnapshotRepo, cwd: &str) -> Option<String> {
    repo.track(ctx)
        .await
        .map_err(|e| tracing::debug!(cwd, error = %e, "snapshot hook: track failed"))
        .ok()
}

async fn patch_from(
    ctx: &Context,
    repo: &dyn SnapshotRepo,
    cwd: &str,
    hash: String,
) -> Option<(String, SnapshotPatch, String)> {
    let after = track(ctx, repo, cwd).await?;
    let patch = repo
        .patch(ctx, &hash)
        .await
        .map_err(|e| tracing::debug!(cwd, hash = %hash, error = %e, "snapshot hook: patch failed"))
        .ok()?;
    Some((hash, patch, after))
}

impl AutoInjector for SnapshotBuiltin {
    /// Brackets sessions and turns; per-tool capture is opt-in via YAML.
    fn auto_inject(&self, cfg: &mut Config) {
        if !self.enabled {
            return;
        }
        let hook = builtin_hook(SNAPSHOT, &[]);
        cfg.session_start.push(hook.clone());
        cfg.turn_start.push(hook.clone());
        cfg.turn_end.push(hook.clone());
        cfg.session_end.push(hook);
    }
}

#[async_trait]
impl SnapshotController for SnapshotBuiltin {
    fn enabled(&self) -> bool {
        self.enabled
    }

    async fn undo_last(
        &self,
        ctx: &Context,
        session_id: &str,
        cwd: &str,
    ) -> anyhow::Result<(usize, bool)> {
        if session_id.is_empty() || cwd.is_empty() {
            return Ok((0, false));
        }
        let Some(c) = self
            .sessions
            .lock()
            .unwrap()
            .get_mut(session_id)
            .and_then(|s| s.history.pop())
        else {
            return Ok((0, false));
        };
        if c.files.is_empty() {
            return Ok((0, true));
        }
        let Some(repo) = self.manager.open(ctx, cwd).await? else {
            return Err(anyhow::anyhow!("not a git repository"));
        };
        let n = c.files.len();
        repo.revert(
            ctx,
            &[SnapshotPatch {
                hash: c.hash,
                files: c.files,
            }],
        )
        .await?;
        Ok((n, true))
    }

    fn list(&self, session_id: &str) -> Vec<SnapshotInfo> {
        self.sessions
            .lock()
            .unwrap()
            .get(session_id)
            .map(|s| {
                s.history
                    .iter()
                    .map(|c| SnapshotInfo {
                        files: c.files.len(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Reverts every checkpoint with index >= keep; keep >= len is a no-op.
    async fn reset(
        &self,
        ctx: &Context,
        session_id: &str,
        cwd: &str,
        keep: usize,
    ) -> anyhow::Result<(usize, bool)> {
        if session_id.is_empty() || cwd.is_empty() {
            return Ok((0, false));
        }
        let tail: Vec<Checkpoint> = {
            let mut s = self.sessions.lock().unwrap();
            match s.get_mut(session_id) {
                Some(s) if keep < s.history.len() => s.history.split_off(keep),
                _ => Vec::new(),
            }
        };
        if tail.is_empty() {
            return Ok((0, false));
        }
        let Some(repo) = self.manager.open(ctx, cwd).await? else {
            return Err(anyhow::anyhow!("not a git repository"));
        };
        let seen: HashSet<&String> = tail.iter().flat_map(|c| &c.files).collect();
        let n = seen.len();
        let patches: Vec<SnapshotPatch> = tail
            .iter()
            .map(|c| SnapshotPatch {
                hash: c.hash.clone(),
                files: c.files.clone(),
            })
            .collect();
        repo.revert(ctx, &patches).await?;
        Ok((n, true))
    }
}

struct ShadowGit(snapshot::Manager);
struct ShadowRepo(snapshot::Repo);

#[async_trait]
impl SnapshotManager for ShadowGit {
    async fn open(
        &self,
        ctx: &Context,
        dir: &str,
    ) -> anyhow::Result<Option<Arc<dyn SnapshotRepo>>> {
        match self.0.open(ctx, dir).await {
            Ok(r) => Ok(Some(Arc::new(ShadowRepo(r)))),
            Err(snapshot::Error::NotGitRepository) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

#[async_trait]
impl SnapshotRepo for ShadowRepo {
    async fn track(&self, ctx: &Context) -> anyhow::Result<String> {
        Ok(self.0.track(ctx).await?)
    }
    async fn patch(&self, ctx: &Context, hash: &str) -> anyhow::Result<SnapshotPatch> {
        Ok(self.0.patch(ctx, hash).await?)
    }
    async fn revert(&self, ctx: &Context, patches: &[SnapshotPatch]) -> anyhow::Result<()> {
        Ok(self.0.revert(ctx, patches).await?)
    }
    async fn cleanup(&self, ctx: &Context) -> anyhow::Result<()> {
        Ok(self.0.cleanup(ctx).await?)
    }
}

/// Go `RegisterSnapshot`: installs the builtin over the shadow-git manager
/// in the data directory and returns its controller. `enabled` only
/// controls auto-injection; YAML entries always resolve.
pub fn register_snapshot(
    r: &Registry,
    enabled: bool,
) -> anyhow::Result<Arc<dyn SnapshotController>> {
    register_snapshot_with(r, enabled, shadow_git_manager(""))
}

/// The shadow-git manager rooted at `data_dir` (`paths::get_data_dir()` when empty).
pub fn shadow_git_manager(data_dir: &str) -> Arc<dyn SnapshotManager> {
    Arc::new(ShadowGit(snapshot::Manager::new(data_dir)))
}

/// [`register_snapshot`] over a caller-supplied manager.
pub fn register_snapshot_with(
    r: &Registry,
    enabled: bool,
    manager: Arc<dyn SnapshotManager>,
) -> anyhow::Result<Arc<dyn SnapshotController>> {
    let b = Arc::new(SnapshotBuiltin {
        manager,
        sessions: Mutex::new(HashMap::new()),
        enabled,
    });
    let hb = b.clone();
    r.register_builtin(
        SNAPSHOT,
        builtin_fn(move |ctx, input, _| {
            let b = hb.clone();
            async move { b.hook(&ctx, &input).await }
        }),
    )?;
    Ok(b)
}
