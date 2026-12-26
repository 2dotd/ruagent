//! Ports of `cmd/root/run_worktree_test.go` and
//! `cmd/root/run_worktree_order_test.go`, plus Rust-only edge cases for the
//! `setup_worktree` error mapping (Go covers none of it in these files).
//!
//! The git-backed tests skip when git is missing, like Go's `initTestRepo`
//! (`exec.LookPath`); Rust tests cannot skip, so they early-return like
//! platform-ext's worktree tests.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use ruagent_configload::config::RuntimeConfig as LoaderRuntimeConfig;
use ruagent_core::Context;
use ruagent_platform_ext::worktree::{create, CreateOptions, Worktree};
use ruagent_runtime::team::Team;
use tempfile::TempDir;

use super::{
    cleanup_worktree, load_team_in_worktree, print_worktree_status, setup_worktree, LoadFuture,
    WorktreeFlags,
};
use crate::error::CliError;
use crate::runner::printer::Printer;

/// Go `haveGit` (exec.LookPath gate in `initTestRepo`).
fn have_git() -> bool {
    Command::new("git").arg("--version").output().is_ok()
}

/// Go `runGit`: `git -C <dir> <args…>`, asserting success.
fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Go `gitHead`: the commit HEAD points at in dir.
fn git_head(dir: &Path) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("rev-parse")
        .arg("HEAD")
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Go `initTestRepo`: a throwaway git repository with one commit; returns
/// the tempdir guard and its symlink-resolved root.
fn init_test_repo() -> Option<(TempDir, PathBuf)> {
    if !have_git() {
        eprintln!("git not available");
        return None;
    }
    let t = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(t.path()).unwrap();
    run_git(&dir, &["init"]);
    run_git(&dir, &["config", "user.email", "test@example.com"]);
    run_git(&dir, &["config", "user.name", "Test User"]);
    run_git(&dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "A").unwrap();
    run_git(&dir, &["add", "."]);
    run_git(&dir, &["commit", "-m", "init"]);
    Some((t, dir))
}

/// Go `createTestWorktree`: `initTestRepo` + `worktree.Create(dir, "",
/// WithRoot(t.TempDir()))`. The guards must outlive the worktree.
async fn create_test_worktree() -> Option<(TempDir, TempDir, Worktree)> {
    let (repo, dir) = init_test_repo()?;
    let root = tempfile::tempdir().unwrap();
    let wt = create(
        &Context::background(),
        &dir,
        "",
        CreateOptions::new().with_root(root.path().to_str().unwrap()),
    )
    .await
    .unwrap();
    Some((repo, root, wt))
}

/// Go `paths.SetDataDir(t.TempDir())` + `t.Cleanup(paths.SetDataDir(""))`.
/// Mutates process-global state: callers hold `crate::test_lock`.
struct DataDirGuard {
    _dir: TempDir,
}

impl DataDirGuard {
    fn arm() -> Self {
        let dir = tempfile::tempdir().unwrap();
        ruagent_support::paths::set_data_dir(dir.path());
        Self { _dir: dir }
    }
}

impl Drop for DataDirGuard {
    fn drop(&mut self) {
        ruagent_support::paths::set_data_dir("");
    }
}

/// Go `discardPrinter()`: `cli.NewPrinter(io.Discard)`.
fn discard_printer<'a>(sink: &'a mut dyn Write) -> Printer<'a> {
    Printer::new(sink, false)
}

// ---------------------------------------------------------------------------
// run_worktree_test.go
// ---------------------------------------------------------------------------

/// Go `TestCleanupWorktreeAutoRemovesWhenClean`: a pristine worktree is
/// removed without prompting.
#[tokio::test]
async fn cleanup_worktree_auto_removes_when_clean() {
    let Some((repo, root, wt)) = create_test_worktree().await else {
        return;
    };
    let _guards = (repo, root);

    let ctx = Context::background();
    let mut sink = std::io::sink();
    let mut printer = discard_printer(&mut sink);
    // Go: stdin at EOF would still auto-remove a clean worktree (no prompt).
    let mut stdin = Cursor::new("");

    cleanup_worktree(&ctx, &mut printer, &wt, &mut stdin).await;

    assert!(!wt.dir.exists(), "pristine worktree must be removed");
}

/// Go `TestCleanupWorktreeKeepsDirtyWithoutConfirmation`: a worktree
/// holding uncommitted work is preserved when the user does not confirm
/// removal (here: stdin is at EOF, so the prompt reads no "yes").
#[tokio::test]
async fn cleanup_worktree_keeps_dirty_without_confirmation() {
    let Some((repo, root, wt)) = create_test_worktree().await else {
        return;
    };
    let _guards = (repo, root);
    std::fs::write(wt.dir.join("untracked.txt"), "x").unwrap();

    let ctx = Context::background();
    let mut sink = std::io::sink();
    let mut printer = discard_printer(&mut sink);
    let mut stdin = Cursor::new(""); // EOF => prompt reads no answer => keep.

    cleanup_worktree(&ctx, &mut printer, &wt, &mut stdin).await;

    assert!(wt.dir.exists(), "dirty worktree must be kept");
}

/// Go `TestCleanupWorktreeRemovesDirtyOnConfirmation`: explicit
/// confirmation discards a worktree that still holds work.
#[tokio::test]
async fn cleanup_worktree_removes_dirty_on_confirmation() {
    let Some((repo, root, wt)) = create_test_worktree().await else {
        return;
    };
    let _guards = (repo, root);
    std::fs::write(wt.dir.join("untracked.txt"), "x").unwrap();

    let ctx = Context::background();
    let mut sink = std::io::sink();
    let mut printer = discard_printer(&mut sink);
    let mut stdin = Cursor::new("y\n");

    cleanup_worktree(&ctx, &mut printer, &wt, &mut stdin).await;

    assert!(!wt.dir.exists(), "confirmed dirty worktree must be removed");
}

// ---------------------------------------------------------------------------
// run_worktree_order_test.go
// ---------------------------------------------------------------------------

/// Go `workdirRecordingBackend`: records the working directory the config
/// carries at the moment the team is loaded, plus the `local.env` content
/// seen there. Toolsets capture that directory when they are built during
/// the load, so this is exactly the value every tool would operate in.
type Seen = Arc<Mutex<Option<(String, String)>>>;

struct RecordingLoader {
    seen: Seen,
}

impl RecordingLoader {
    /// Go: the backend struct plus the shared recorder handle the
    /// assertions read after the load.
    fn new() -> (Self, Seen) {
        let seen = Arc::new(Mutex::new(None));
        (Self { seen: seen.clone() }, seen)
    }

    /// The load closure handed to [`load_team_in_worktree`]; Go's
    /// `LoadTeam` reads `b.flags.runConfig.WorkingDir` the same way.
    fn load_fn(
        &self,
    ) -> impl for<'a> FnMut(&'a Context, &'a LoaderRuntimeConfig) -> LoadFuture<'a> {
        let seen = self.seen.clone();
        move |_ctx, rc| {
            let seen = seen.clone();
            Box::pin(async move {
                let dir = rc.config.working_dir.clone();
                let included =
                    std::fs::read_to_string(Path::new(&dir).join("local.env")).unwrap_or_default();
                *seen.lock().unwrap() = Some((dir, included));
                // Go: the recording backend returns a nil LoadResult.
                Ok(None)
            })
        }
    }
}

/// Go `TestLoadTeamInWorktreeSetsWorkingDirBeforeLoad`: the regression test
/// for the ordering bug — the worktree must be created and installed as the
/// working directory BEFORE the team is loaded, otherwise the shell tool
/// ends up rooted in the user's checkout instead of the worktree.
#[tokio::test]
async fn load_team_in_worktree_sets_working_dir_before_load() {
    let _lock = crate::test_lock::lock().await;
    let Some((repo_guard, repo)) = init_test_repo() else {
        return;
    };
    std::fs::write(repo.join(".gitignore"), "*.env\n").unwrap();
    run_git(&repo, &["add", ".gitignore"]);
    run_git(&repo, &["commit", "-m", "ignore env files"]);
    std::fs::write(repo.join(".worktreeinclude"), "*.env\n").unwrap();
    std::fs::write(repo.join("local.env"), "copied").unwrap();

    let _data = DataDirGuard::arm();

    let flags = WorktreeFlags {
        worktree: true,
        ..Default::default()
    };
    let mut run_config = LoaderRuntimeConfig::default();
    let (loader, seen) = RecordingLoader::new();

    let (team, wd, wt) = load_team_in_worktree(
        &Context::background(),
        &flags,
        &repo,
        &mut run_config,
        loader.load_fn(),
    )
    .await
    .unwrap();

    // Go: require.Nil(loadResult), require.NotNil(wt).
    assert!(team.is_none());
    let wt = wt.expect("worktree must be created");
    // Go: t.Cleanup(wt.Remove) — errors ignored.
    let cleanup_ctx = Context::background();

    // The worktree lives under the data dir, not the source repo.
    assert_eq!(wt.dir, wd);
    assert_ne!(repo, wt.dir);

    // The crux: the load saw the worktree directory, so toolsets are
    // rooted there.
    let (working_dir_seen, included_seen) = seen.lock().unwrap().clone().unwrap();
    assert_eq!(wt.dir, PathBuf::from(working_dir_seen));
    assert_eq!("copied", included_seen);
    assert_eq!(wt.dir, PathBuf::from(run_config.config.working_dir));

    let _ = wt.remove(&cleanup_ctx).await;
    let _ = repo_guard;
}

/// Go `TestLoadTeamInWorktreeBranchesFromBaseDir`: `--worktree` and
/// `--working-dir` compose — the worktree is branched from the supplied
/// base directory, not from the process working directory. The worktree
/// shares the base repository's object store, so its HEAD matches.
#[tokio::test]
async fn load_team_in_worktree_branches_from_base_dir() {
    let _lock = crate::test_lock::lock().await;
    let Some((base_guard, base_repo)) = init_test_repo() else {
        return;
    };

    let _data = DataDirGuard::arm();

    let flags = WorktreeFlags {
        worktree: true,
        ..Default::default()
    };
    let mut run_config = LoaderRuntimeConfig::default();

    let (team, _wd, wt) = load_team_in_worktree(
        &Context::background(),
        &flags,
        &base_repo,
        &mut run_config,
        |_ctx, _rc| Box::pin(async { Ok(None::<Arc<Team>>) }),
    )
    .await
    .unwrap();

    assert!(team.is_none());
    let wt = wt.expect("worktree must be created");

    assert_eq!(base_repo, wt.source_dir);
    let base_head = git_head(&base_repo);
    assert_eq!(base_head, git_head(&wt.dir));

    let _ = wt.remove(&Context::background()).await;
    let _ = base_guard;
}

/// Go `TestLoadTeamInWorktreeDestinationIgnore` (kind "base"): an included
/// file that is NOT ignored in the destination is skipped with a warning,
/// leaving the worktree's status clean.
#[tokio::test]
async fn load_team_in_worktree_destination_ignore_base() {
    let _lock = crate::test_lock::lock().await;
    destination_ignore_case(false).await;
}

/// Go `TestLoadTeamInWorktreeDestinationIgnore` (kind "pr"): the same via
/// `--worktree-pr` with a fake `gh` on PATH. Go skips the PR kind on
/// Windows (shell script), mirrored by the cfg gate.
#[cfg(unix)]
#[tokio::test]
async fn load_team_in_worktree_destination_ignore_pr() {
    let _lock = crate::test_lock::lock().await;
    destination_ignore_case(true).await;
}

/// Shared body of the two `TestLoadTeamInWorktreeDestinationIgnore`
/// subtests (Go `kind` loop): a `.worktreeinclude`-listed `local.env` that
/// the destination does not ignore must not be copied, must warn, and must
/// leave `git status --porcelain` empty.
async fn destination_ignore_case(pr: bool) {
    let Some((repo_guard, repo)) = init_test_repo() else {
        return;
    };
    run_git(&repo, &["branch", "destination"]);
    std::fs::write(repo.join(".gitignore"), "*.env\n").unwrap();
    std::fs::write(repo.join(".worktreeinclude"), "*.env\n").unwrap();
    std::fs::write(repo.join("local.env"), "secret").unwrap();

    let _data = DataDirGuard::arm();

    // Go: the "pr" kind puts a fake gh on PATH that checks out the
    // destination branch. The guards must outlive the load; Go's
    // t.Setenv/t.TempDir restore at test end the same way.
    let (_path_guard, _bin_guard) = if pr {
        let bin = tempfile::tempdir().unwrap();
        let gh_path = bin.path().join("gh");
        std::fs::write(&gh_path, "#!/bin/sh\ngit checkout destination\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // Go: t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
        // (this test is cfg(unix)-gated like Go's Windows skip, so the
        // list separator is always ':').
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let new_path = format!("{}:{}", bin.path().display(), path_var.to_string_lossy());
        let guard = crate::test_support::EnvGuard::set("PATH", &new_path);
        (Some(guard), Some(bin))
    } else {
        (None, None)
    };

    let flags = if pr {
        WorktreeFlags {
            worktree_pr: "123".into(),
            ..Default::default()
        }
    } else {
        WorktreeFlags {
            worktree: true,
            worktree_base: "destination".into(),
            ..Default::default()
        }
    };
    let mut run_config = LoaderRuntimeConfig::default();
    let (loader, seen) = RecordingLoader::new();

    let (_team, _wd, wt) = load_team_in_worktree(
        &Context::background(),
        &flags,
        &repo,
        &mut run_config,
        loader.load_fn(),
    )
    .await
    .unwrap();
    let wt = wt.expect("worktree must be created");

    // Go: assert.Empty(b.includedSeen), NoFileExists(local.env), one
    // warning containing "not ignored in destination", clean porcelain.
    let (_working_dir_seen, included_seen) = seen.lock().unwrap().clone().unwrap();
    assert!(included_seen.is_empty());
    assert!(!wt.dir.join("local.env").exists());
    assert_eq!(wt.warnings.len(), 1, "warnings: {:?}", wt.warnings);
    assert!(wt.warnings[0].contains("not ignored in destination"));
    let out = Command::new("git")
        .arg("-C")
        .arg(&wt.dir)
        .arg("status")
        .arg("--porcelain")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).is_empty());

    let _ = wt.remove(&Context::background()).await;
    let _ = repo_guard;
}

/// Go `TestPrintWorktreeStatusWarnings`.
#[test]
fn print_worktree_status_warnings() {
    let mut out: Vec<u8> = Vec::new();
    let mut printer = Printer::new(&mut out, false);
    print_worktree_status(
        &mut printer,
        &Worktree {
            dir: PathBuf::from("checkout"),
            branch: "branch".into(),
            name: String::new(),
            source_dir: PathBuf::new(),
            base_commit: String::new(),
            warnings: vec!["one".into(), "two".into()],
        },
    );
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "Using git worktree: checkout (branch branch)\nWarning: one\nWarning: two\n"
    );
}

// ---------------------------------------------------------------------------
// Rust-only edge cases (Go covers none of these in the ported files)
// ---------------------------------------------------------------------------

/// Go run.go :831-872 mapping: `--worktree` outside a git repository.
#[tokio::test]
async fn setup_worktree_requires_git_repository() {
    let _lock = crate::test_lock::lock().await;
    let dir = tempfile::tempdir().unwrap();
    let flags = WorktreeFlags {
        worktree: true,
        ..Default::default()
    };
    let err = setup_worktree(&Context::background(), dir.path(), &flags)
        .await
        .unwrap_err();
    assert!(matches!(err, CliError::Runtime(_)), "got {err:?}");
    assert_eq!(
        err.to_string(),
        format!(
            "--worktree requires {} to be inside a git repository",
            dir.path().display()
        )
    );
}

/// Go run.go :429-432: `--worktree-base` without `--worktree` is a usage
/// error; with `--worktree` it passes the precondition (and then fails on
/// the non-repo base dir, proving the check did not fire).
#[tokio::test]
async fn setup_worktree_base_requires_worktree() {
    let _lock = crate::test_lock::lock().await;
    let dir = tempfile::tempdir().unwrap();
    let flags = WorktreeFlags {
        worktree_base: "main".into(),
        ..Default::default()
    };
    let err = setup_worktree(&Context::background(), dir.path(), &flags)
        .await
        .unwrap_err();
    assert!(matches!(err, CliError::Usage(_)), "got {err:?}");
    assert_eq!(err.to_string(), "--worktree-base requires --worktree");

    let flags = WorktreeFlags {
        worktree: true,
        worktree_base: "main".into(),
        ..Default::default()
    };
    let err = setup_worktree(&Context::background(), dir.path(), &flags)
        .await
        .unwrap_err();
    assert!(err.to_string().starts_with("--worktree requires"));
}

/// Go run.go :833-847 mapping: a malformed `--worktree-pr` value.
#[tokio::test]
async fn setup_worktree_pr_invalid_ref() {
    let dir = tempfile::tempdir().unwrap();
    let flags = WorktreeFlags {
        worktree_pr: "abc".into(),
        ..Default::default()
    };
    // parse_pr_ref runs before the repository probe, so no repo is needed.
    let err = setup_worktree(&Context::background(), dir.path(), &flags)
        .await
        .unwrap_err();
    assert!(err.to_string().starts_with("invalid --worktree-pr value:"));
}

/// Neither flag given: no worktree, no error (Go setupWorktree default arm).
#[tokio::test]
async fn setup_worktree_none() {
    let dir = tempfile::tempdir().unwrap();
    let flags = WorktreeFlags::default();
    let wt = setup_worktree(&Context::background(), dir.path(), &flags)
        .await
        .unwrap();
    assert!(wt.is_none());
}

/// Go run.go :850-853: the bare `--worktree` ("auto" sentinel) resolves to
/// a generated random name, and the branch is "worktree-<name>".
#[tokio::test]
async fn setup_worktree_auto_name_generates() {
    let _lock = crate::test_lock::lock().await;
    let Some((repo_guard, repo)) = init_test_repo() else {
        return;
    };
    let _data = DataDirGuard::arm();

    let flags = WorktreeFlags {
        worktree: true,
        worktree_name: "auto".into(),
        ..Default::default()
    };
    let wt = setup_worktree(&Context::background(), &repo, &flags)
        .await
        .unwrap()
        .expect("worktree must be created");
    // Generated names are two lowercase words joined by "_" (the
    // namesgenerator's shape; platform-ext pins the exact lists).
    assert_ne!(wt.name, "auto");
    assert!(!wt.name.is_empty());
    assert_eq!(wt.branch, format!("worktree-{}", wt.name));

    let _ = wt.remove(&Context::background()).await;
    let _ = repo_guard;
}
