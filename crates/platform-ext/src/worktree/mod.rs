//! Port of `pkg/worktree` — throwaway git worktrees so an agent can work in
//! isolation from the user's checkout. The worktree shares the repository's
//! object store but has its own working directory and branch, letting the
//! user keep using the original checkout while the agent makes changes.
//!
//! Source: `../docker-agent/pkg/worktree/` (worktree.go, include.go,
//! namesgenerator/). Slices land in dependency order: namesgenerator, then
//! this file's core, then include.rs, then the remaining test ports.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use ruagent_core::context::Context;
use ruagent_support::paths::clean;
use tokio::io::AsyncWriteExt;

mod include;
mod namesgenerator;

pub use namesgenerator::get_random_name;

#[cfg(test)]
mod tests;

/// Go `worktree` sentinels (ErrNotGitRepository … ErrGHNotFound) plus the
/// runner failures those functions wrap.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Go `ErrNotGitRepository`: the requested directory is not inside a git
    /// worktree.
    #[error("not a git repository")]
    NotGitRepository,
    /// Go `ErrInvalidName`: the requested worktree name cannot be safely used
    /// as a directory and branch component. Carries the detail Go appends
    /// after the sentinel.
    #[error("invalid worktree name: {0}")]
    InvalidName(String),
    /// Go `ErrInvalidBase`: the --worktree-base ref could not be resolved or
    /// fetched. Carries "<base>: <cause>".
    #[error("invalid worktree base: {0}")]
    InvalidBase(String),
    /// Go `ErrInvalidPRRef`: a --worktree-pr value is not a PR number or URL.
    /// Carries the quoted ref (or "empty reference").
    #[error("invalid pull request reference: {0}")]
    InvalidPRRef(String),
    /// Go `ErrGHNotFound`: the GitHub CLI (gh) is required but not installed.
    #[error("the GitHub CLI (gh) is required to check out a pull request")]
    GHNotFound,
    /// Go's `ctx.Err()` (context.Canceled) as surfaced by the git runners.
    #[error("context canceled")]
    Cancelled,
    /// A git/gh command failed. The string is Go's wrapped
    /// `fmt.Errorf("%w: %s", err, stderr)` message.
    #[error("{0}")]
    Git(String),
    /// Command spawn failures (e.g. git not on PATH) — Go's raw exec errors.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Go `Worktree`: describes a git worktree created for an agent session.
#[derive(Debug, Clone)]
pub struct Worktree {
    /// Go `Dir`: the absolute path of the worktree's working directory.
    pub dir: PathBuf,
    /// Go `Branch`: the branch checked out in the worktree.
    pub branch: String,
    /// Go `Name`: the worktree's name (the part after the "worktree-" branch
    /// prefix).
    pub name: String,
    /// Go `SourceDir`: the root of the repository the worktree was branched
    /// from. The worktree lives under the data directory, far from the
    /// original checkout, so setup hooks need this to copy untracked files
    /// (.env, local config) git won't carry over.
    pub source_dir: PathBuf,
    /// Go `BaseCommit`: the commit the worktree's branch was created at. It is
    /// used to detect commits added during the session (Go `Status.NewCommits`).
    pub base_commit: String,
    /// Go `Warnings`: files that could not be copied into the worktree.
    pub warnings: Vec<String>,
}

/// Go `Status`: describes whether a worktree holds work that would be lost if
/// it were removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Go `Modified`: tracked files have uncommitted changes.
    pub modified: bool,
    /// Go `Untracked`: the worktree contains untracked files.
    pub untracked: bool,
    /// Go `NewCommits`: commits were added since the worktree was created
    /// (HEAD moved away from [`Worktree::base_commit`]).
    pub new_commits: bool,
}

impl Status {
    /// Go `IsDirty`: whether the worktree holds any work (uncommitted changes,
    /// untracked files, or new commits) that removing it would discard.
    pub fn is_dirty(&self) -> bool {
        self.modified || self.untracked || self.new_commits
    }
}

/// Result of one git invocation: exit code (None when signalled), the signal
/// number when signalled, raw stdout, and stderr text. Mirrors what Go
/// callers pull out of `*exec.ExitError` (which covers signals too).
struct GitRun {
    code: Option<i32>,
    signal: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
}

/// Port of the shared exec shell behind Go `git`/`gitOutput`:
/// `git -C <dir> <args…>` with optional stdin, killed when ctx cancels
/// (Go: `exec.CommandContext` + `kill_on_drop`).
async fn git_run(
    ctx: &Context,
    dir: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
) -> Result<GitRun, Error> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true);
    // Go: exec.CommandContext refuses to start an already-cancelled command.
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut child = cmd.spawn()?;
    if let (Some(data), Some(mut child_stdin)) = (stdin, child.stdin.take()) {
        // tokio::spawn needs 'static, so own the bytes (Go's exec copies
        // stdin in a goroutine from a *strings.Reader the same way).
        let data = data.to_vec();
        tokio::spawn(async move {
            let _ = child_stdin.write_all(&data).await;
        });
    }
    let out = tokio::select! {
        o = child.wait_with_output() => o?,
        _ = ctx.cancelled() => return Err(Error::Cancelled),
    };
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        out.status.signal()
    };
    #[cfg(not(unix))]
    let signal: Option<i32> = None;
    Ok(GitRun {
        code: out.status.code(),
        signal,
        stdout: out.stdout,
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Port of Go `gitOutput`: trimmed stdout on success; on a non-zero exit,
/// Go's `fmt.Errorf("%w: %s", err, stderr)` message ([`Error::Git`]) — which
/// covers signalled processes too (`*exec.ExitError` renders them as
/// "signal: …"; this port prints the signal number, an untested edge). A
/// cancelled run yields [`Error::Cancelled`].
async fn git_output(ctx: &Context, dir: &Path, args: &[&str]) -> Result<String, Error> {
    #[cfg(test)]
    if let Some(canned) = probe_override::response(dir, args) {
        return Ok(canned);
    }
    let run = git_run(ctx, dir, args, None).await?;
    match run.code {
        Some(0) => {}
        Some(code) => return Err(Error::Git(exit_error_message(code, &run.stderr))),
        None => {
            let msg = match run.signal {
                Some(sig) => format!("signal: {sig}"),
                None => "exit status unknown".to_owned(),
            };
            let stderr = run.stderr.trim();
            let msg = if stderr.is_empty() {
                msg
            } else {
                format!("{msg}: {stderr}")
            };
            return Err(Error::Git(msg));
        }
    }
    Ok(String::from_utf8_lossy(&run.stdout).trim().to_owned())
}

/// Go's `exit status N` / `exit status N: <stderr>` rendering.
fn exit_error_message(code: i32, stderr: &str) -> String {
    let msg = stderr.trim();
    if msg.is_empty() {
        format!("exit status {code}")
    } else {
        format!("exit status {code}: {msg}")
    }
}

/// Port of Go `parsePRRef`: extracts a PR number from a bare number ("123",
/// "#123") or a GitHub pull request URL (".../pull/123").
///
/// Go's `int` is 64-bit on supported platforms, so the number is i64.
#[allow(dead_code)] // `create_pr` (slice 2) is the production caller.
pub(crate) fn parse_pr_ref(reference: &str) -> Result<i64, Error> {
    let r = reference.trim();
    if r.is_empty() {
        return Err(Error::InvalidPRRef("empty reference".to_owned()));
    }

    // Go: strings.TrimPrefix(ref, "#") — a single leading '#', not a match-all.
    let mut candidate = r.strip_prefix('#').unwrap_or(r);
    if r.contains("://") || r.contains("/pull/") {
        // Pull the segment after "/pull/" from a URL like
        // https://github.com/owner/repo/pull/123(/files|#discussion…).
        let Some(rest) = r.split_once("/pull/").map(|(_, rest)| rest) else {
            return Err(Error::InvalidPRRef(format!("{r:?}")));
        };
        // Go: strings.Cut at "/", then "#", then "?".
        candidate = rest.split('/').next().unwrap_or("");
        candidate = candidate.split('#').next().unwrap_or("");
        candidate = candidate.split('?').next().unwrap_or("");
    }

    let number: i64 = candidate
        .parse()
        .map_err(|_| Error::InvalidPRRef(format!("{r:?}")))?;
    if number <= 0 {
        return Err(Error::InvalidPRRef(format!("{r:?}")));
    }
    Ok(number)
}

/// Port of Go `validateName`: rejects names that would escape the worktrees
/// directory or produce an invalid git branch. Names must be a single path
/// segment made of safe characters, which also keeps the derived
/// "worktree-<name>" branch valid.
#[allow(dead_code)] // `create` (slice 2) is the production caller.
pub(crate) fn validate_name(name: &str) -> Result<(), Error> {
    if name != name.trim() {
        return Err(Error::InvalidName(format!(
            "{name:?} has surrounding whitespace"
        )));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(Error::InvalidName(format!(
            "{name:?} must not contain path separators"
        )));
    }
    if name == "." || name == ".." {
        return Err(Error::InvalidName(format!("{name:?} is not allowed")));
    }
    // filepath.Base collapses separators and ".."; if the cleaned segment
    // differs, the input was not a plain single path component.
    if base(name) != name {
        return Err(Error::InvalidName(format!(
            "{name:?} must be a single path segment"
        )));
    }
    Ok(())
}

/// Port of Go `filepath.Base` (unix semantics): the last element of path,
/// trailing slashes removed; "" → "."; all slashes → "/".
fn base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_owned();
    }
    match trimmed.rfind('/') {
        Some(i) => trimmed[i + 1..].to_owned(),
        None => trimmed.to_owned(),
    }
}

/// Port of Go `repoRoot`: the worktree root of the git repository containing
/// dir, or [`Error::NotGitRepository`] when dir is not inside one.
#[allow(dead_code)] // `create` / `create_pr` (slice 2) are the production callers.
pub(crate) async fn repo_root(ctx: &Context, dir: &Path) -> Result<PathBuf, Error> {
    match git_output(ctx, dir, &["rev-parse", "--show-toplevel"]).await {
        Ok(out) => Ok(clean(Path::new(&out))),
        Err(e) => {
            // A cancelled call surfaces as a killed process, not as "not a repo".
            if ctx.is_cancelled() {
                Err(Error::Cancelled)
            } else if matches!(e, Error::Git(_)) {
                // Go: errors.AsType[*exec.ExitError] — the probe ran and exited.
                Err(Error::NotGitRepository)
            } else {
                Err(e)
            }
        }
    }
}

/// Port of Go `repoCommonDir`: the identity of the repository's common git
/// directory, which holds .git/worktrees and is shared by the main checkout
/// and every linked worktree. The result doubles as the add-lock key, so
/// every spelling of one checkout — relative segments, symlink aliases, or a
/// platform alias such as macOS' /System/Volumes/Data — must resolve to one
/// identity: git reports the absolute form, and the key is derived from the
/// directory's filesystem identity where the platform provides one.
#[allow(dead_code)] // `create` / `create_pr` (slice 2) are the production callers.
pub(crate) async fn repo_common_dir(ctx: &Context, dir: &Path) -> Result<String, Error> {
    // Modern git: one absolute path. Older git (2.30) echoes the unknown flag
    // and exits 0 — absolute_common_dir rejects that, falling through.
    if let Ok(out) =
        git_output(ctx, dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await
    {
        if let Some(abs) = absolute_common_dir(&out) {
            return Ok(common_dir_key(&abs));
        }
        // The probe output was unusable; resolve the relative form ourselves.
    }
    match git_output(ctx, dir, &["rev-parse", "--git-common-dir"]).await {
        Ok(out) => {
            let out_path = Path::new(&out);
            let joined = if out_path.is_absolute() {
                out_path.to_path_buf()
            } else {
                clean(dir.join(out_path))
            };
            Ok(common_dir_key(joined.to_string_lossy().as_ref()))
        }
        Err(e) => {
            if ctx.is_cancelled() {
                Err(Error::Cancelled)
            } else if matches!(e, Error::Git(_)) {
                Err(Error::NotGitRepository)
            } else {
                Err(e)
            }
        }
    }
}

/// Port of Go `absoluteCommonDir`: the --path-format=absolute probe's output
/// when it is usable as a lock key — a single absolute path. Older git (2.30)
/// echoes the unknown flag and exits 0, leaving a flag line followed by the
/// relative directory — using that would give a main checkout and a linked
/// checkout different identities, so the caller must fall back instead.
pub(crate) fn absolute_common_dir(out: &str) -> Option<String> {
    let out = out.trim();
    if out.is_empty() || out.contains(['\r', '\n']) || !Path::new(out).is_absolute() {
        return None;
    }
    Some(out.to_owned())
}

/// Port of Go `commonDirKey`: the add-lock key for a resolved common git
/// directory — its filesystem identity where the platform provides one, so
/// aliases of one directory (symlinks, macOS firmlinks) cannot acquire
/// separate locks; the cleaned canonical path otherwise.
fn common_dir_key(path: &str) -> String {
    if let Some(id) = lock_identity(Path::new(path)) {
        return id;
    }
    canonical_path(path)
}

/// Port of Go `canonicalPath`: the fallback lock key — symlinks are followed,
/// and the result is case-folded on Windows where the file system is
/// case-insensitive.
fn canonical_path(p: &str) -> String {
    let path = Path::new(p);
    // Go: filepath.EvalSymlinks; on failure the original path is kept.
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cleaned = clean(&resolved).to_string_lossy().into_owned();
    // Go: on Windows the lock key is case-folded (case-insensitive fs).
    #[cfg(windows)]
    let cleaned = cleaned.to_lowercase();
    cleaned
}

/// Port of Go `lockIdentity` (unix): a stable identity for path from the file
/// system's device and inode numbers, so aliases of one directory — symlinks,
/// macOS firmlinks such as /System/Volumes/Data — resolve to one lock key even
/// when path canonicalisation cannot unify their spelling. None when the stat
/// does not expose the identity.
#[cfg(unix)]
fn lock_identity(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some(format!("{}:{}", meta.dev(), meta.ino()))
}

/// Port of Go `lockIdentity` (!unix): no filesystem identity on this platform;
/// the lock key falls back to the canonical path.
#[cfg(not(unix))]
fn lock_identity(_path: &Path) -> Option<String> {
    None
}

/// Test seam port of Go's `gitOutput` variable swap
/// (fallback_key_test.go): Git tests run in parallel here (unlike Go's
/// sequential phases), so the override is fixture-scoped — it only
/// intercepts the absolute-common-dir probe for the dirs a fixture
/// registered, and a guard clears it on drop (Go: `t.Cleanup`).
#[cfg(test)]
mod probe_override {
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

    type Slot = Mutex<Option<(Vec<PathBuf>, String)>>;
    type Data = Option<(Vec<PathBuf>, String)>;

    fn slot() -> &'static Slot {
        static SLOT: OnceLock<Slot> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(None))
    }

    fn lock() -> MutexGuard<'static, Data> {
        slot().lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Arms the override for `dirs`; the guard clears it on drop.
    pub(crate) fn set(dirs: &[PathBuf], response: &str) -> Guard {
        *lock() = Some((dirs.to_vec(), response.to_owned()));
        Guard
    }

    pub(crate) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            *lock() = None;
        }
    }

    /// Canned response for the absolute-common-dir probe on a registered dir,
    /// or None when the override is disarmed or the dir/args don't match.
    /// Mirrors the Go test's condition: `len(args) > 1 && args[0] ==
    /// "rev-parse" && args[1] == "--path-format=absolute"`.
    pub(crate) fn response(dir: &Path, args: &[&str]) -> Option<String> {
        let guard = lock();
        // `?` keeps the guard alive until the end of the function (Go's
        // swapped var is alive for the whole call too).
        let (dirs, response) = guard.as_ref()?;
        if !dirs.iter().any(|d| d == dir) {
            return None;
        }
        if args.len() > 1 && args[0] == "rev-parse" && args[1] == "--path-format=absolute" {
            Some(response.clone())
        } else {
            None
        }
    }
}
