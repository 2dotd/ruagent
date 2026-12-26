//! Port of `pkg/worktree/worktree_test.go` (+ `absolute_common_dir_test.go`,
//! `fallback_key_test.go`). Skips when git is missing, like Go's
//! `bootstrapRepo` (exec.LookPath).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use ruagent_core::context::Context;
use ruagent_support::paths::clean;
use tempfile::TempDir;

use super::*;

fn ctx() -> Context {
    Context::background()
}

fn have_git() -> bool {
    Command::new("git").arg("--version").output().is_ok()
}

/// Go `runGit`.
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

/// Go `bootstrapRepo`: a committed repo with a.txt=A. Go shares one template
/// repo via sync.Once and copies it per test (os.CopyFS); this port inits per
/// test — the same resulting repo without leaked statics. Returns the tempdir
/// guard and its canonical path (Go: filepath.EvalSymlinks(t.TempDir())).
fn bootstrap_repo() -> Option<(TempDir, PathBuf)> {
    if !have_git() {
        eprintln!("git not available");
        return None;
    }
    let t = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(t.path()).unwrap();
    run_git(&dir, &["init"]);
    for kv in [
        ["user.email", "test@example.com"],
        ["user.name", "Test User"],
        ["commit.gpgsign", "false"],
        ["gc.auto", "0"],
        ["maintenance.auto", "false"],
    ] {
        run_git(&dir, &["config", kv[0], kv[1]]);
    }
    fs::write(dir.join("a.txt"), "A").unwrap();
    run_git(&dir, &["add", "."]);
    run_git(
        &dir,
        &[
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "commit",
            "-m",
            "init",
        ],
    );
    Some((t, dir))
}

/// Go `TestParsePRRef` (all 11 table subcases).
#[test]
fn test_parse_pr_ref() {
    let cases: &[(&str, Option<i64>)] = &[
        ("123", Some(123)),
        ("#123", Some(123)),
        ("  42 ", Some(42)),
        ("https://github.com/owner/repo/pull/123", Some(123)),
        ("https://github.com/owner/repo/pull/123/files", Some(123)),
        (
            "https://github.com/owner/repo/pull/123#issuecomment-1",
            Some(123),
        ),
        ("https://github.com/owner/repo/pull/7?w=1", Some(7)),
        ("", None),
        ("abc", None),
        ("0", None),
        ("-3", None),
        ("https://github.com/owner/repo/issues/123", None),
    ];
    for (input, want) in cases {
        match want {
            Some(number) => {
                let got =
                    parse_pr_ref(input).unwrap_or_else(|e| panic!("parse_pr_ref({input:?}): {e}"));
                assert_eq!(got, *number, "input {input:?}");
            }
            None => {
                let err = parse_pr_ref(input).err();
                assert!(
                    matches!(err, Some(Error::InvalidPRRef(_))),
                    "input {input:?}: expected ErrInvalidPRRef, got {err:?}"
                );
            }
        }
    }
}

/// Go `TestAbsoluteCommonDirRejectsOlderGitEcho`: pins that the
/// --path-format=absolute probe's output is only used when it is a single
/// absolute path.
#[test]
fn test_absolute_common_dir_rejects_older_git_echo() {
    // Modern git: one absolute path.
    let tmp = TempDir::new().unwrap();
    let abs = tmp.path().to_str().expect("utf8 temp path").to_owned();
    assert_eq!(absolute_common_dir(&abs), Some(abs));

    // Older git echoes the flag and prints the relative directory.
    assert_eq!(
        absolute_common_dir("--path-format=absolute\n.git"),
        None,
        "an echoed-flag multi-line response must not be used as a lock key"
    );

    // Relative or empty outputs are not usable either.
    assert_eq!(absolute_common_dir(".git"), None);
    assert_eq!(absolute_common_dir(""), None);
}

/// Go `TestRepoCommonDirCanonicalAcrossSpellings`: one repository maps to one
/// add-lock key however its path is spelled — through a parent ".." segment,
/// and through a symlink alias.
#[tokio::test]
async fn test_repo_common_dir_canonical_across_spellings() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return; // Go: t.Skip("git not available")
    };
    let ctx = ctx();

    let base = repo_common_dir(&ctx, &dir).await.expect("base identity");

    // Through a ".." segment: <dir>/../<basename(dir)> — Go concatenates onto
    // dir (uncleaned), so dir/.. cancels and the base segment lands back on dir.
    let leaf = dir.file_name().expect("leaf");
    let via_dot_dot = dir.join("..").join(leaf);
    let got = repo_common_dir(&ctx, &via_dot_dot)
        .await
        .expect("\"..\" spelling");
    assert_eq!(base, got, "\"..\" spelling must resolve to one identity");

    // Through a symlink alias.
    let alias_tmp = TempDir::new().unwrap();
    let alias = alias_tmp.path().join("alias");
    #[cfg(unix)]
    let symlinked = std::os::unix::fs::symlink(&dir, &alias).is_ok();
    #[cfg(not(unix))]
    let symlinked = false;
    if !symlinked {
        eprintln!("symlink aliases unavailable");
        return; // Go: t.Skipf
    }
    let via_alias = repo_common_dir(&ctx, &alias).await.expect("alias spelling");
    assert_eq!(
        base, via_alias,
        "symlink alias must resolve to one identity"
    );
}

/// Go `TestRepoCommonDirFallbackTiesAliases`: when the absolute probe returns
/// older git's echoed flag response, the fallback must give an aliased main
/// checkout and a linked checkout the same lock key.
#[tokio::test]
async fn test_repo_common_dir_fallback_ties_aliases() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };

    let alias_tmp = TempDir::new().unwrap();
    let alias = alias_tmp.path().join("alias");
    #[cfg(unix)]
    let symlinked = std::os::unix::fs::symlink(&dir, &alias).is_ok();
    #[cfg(not(unix))]
    let symlinked = false;
    if !symlinked {
        eprintln!("symlinks unavailable");
        return; // Go: t.Skipf
    }

    let linked_tmp = TempDir::new().unwrap();
    let linked = linked_tmp.path().join("linked");
    let linked_arg = linked.to_string_lossy().into_owned();
    run_git(&dir, &["worktree", "add", "--detach", &linked_arg]);

    // Force older git's echoed-flag probe response for every checkout under
    // test (Go swaps the gitOutput var globally; this port scopes the
    // override to the fixture's dirs so parallel tests stay unaffected).
    let _override = super::probe_override::set(
        &[dir.clone(), alias.clone(), linked.clone()],
        "--path-format=absolute\n.git",
    );

    let ctx = ctx();
    let main_key = repo_common_dir(&ctx, &dir).await.expect("main key");
    let alias_key = repo_common_dir(&ctx, &alias).await.expect("alias key");
    let linked_key = repo_common_dir(&ctx, &linked).await.expect("linked key");

    assert_eq!(
        main_key, alias_key,
        "an aliased main checkout must share the fallback's key"
    );
    assert_eq!(
        main_key, linked_key,
        "a linked checkout must share the fallback's key"
    );
}

/// Go `gitOut` + `trimNL`: run git in dir, require success, trim trailing
/// `\n`/`\r` bytes from stdout.
fn git_out(dir: &Path, args: &[&str]) -> String {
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
    let mut s = String::from_utf8(out.stdout).unwrap();
    while s.ends_with(['\n', '\r']) {
        s.pop();
    }
    s
}

/// Go `assert.Regexp(t, "^[a-z]+_[a-z]+$", wt.Name)`: exactly two
/// lowercase-alphabetic segments joined by one underscore.
fn is_random_name_shape(name: &str) -> bool {
    let mut parts = name.split('_');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(a), Some(b), None) => {
            !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_lowercase())
                && b.bytes().all(|c| c.is_ascii_lowercase())
        }
        _ => false,
    }
}

/// Go `TestCreateWorktree`.
#[tokio::test]
async fn test_create_worktree() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return; // Go: t.Skip("git not available")
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(&ctx(), &dir, "", CreateOptions::new().with_root(&root))
        .await
        .expect("create");

    assert!(wt.dir.is_dir(), "worktree dir must exist");
    // A random name looks like "focused_turing" (adjective_surname).
    assert!(is_random_name_shape(&wt.name), "name {:?}", wt.name);
    assert_eq!(wt.branch, format!("worktree-{}", wt.name));
    assert_eq!(
        wt.dir,
        clean(Path::new(root.as_str()).join("worktrees").join(&wt.name))
    );

    // The worktree shares the repository's history: the initial commit's
    // files must be present in the new working directory.
    assert!(wt.dir.join("a.txt").is_file());

    // The checked-out branch must match the one reported by the worktree.
    let out = git_out(&wt.dir, &["rev-parse", "--abbrev-ref", "HEAD"]);
    assert_eq!(wt.branch, out);
}

/// Go `TestCreateWithName`.
#[tokio::test]
async fn test_create_with_name() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "my-feature",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    assert_eq!(wt.name, "my-feature");
    assert_eq!(wt.branch, "worktree-my-feature");
    assert_eq!(
        wt.dir,
        clean(
            Path::new(root.as_str())
                .join("worktrees")
                .join("my-feature")
        )
    );
    assert!(wt.dir.join("a.txt").is_file());
}

/// Go `TestCreateWithBaseBranchesFromRef`.
#[tokio::test]
async fn test_create_with_base_branches_from_ref() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    // Add a second commit on a side branch; the default HEAD stays at the
    // first commit.
    run_git(&dir, &["branch", "feature"]);
    run_git(&dir, &["checkout", "feature"]);
    fs::write(dir.join("b.txt"), "B").unwrap();
    run_git(&dir, &["add", "."]);
    run_git(&dir, &["commit", "-m", "feature work"]);
    let feature_head = git_out(&dir, &["rev-parse", "feature"]);
    run_git(&dir, &["checkout", "-"]);

    let wt = create(
        &ctx(),
        &dir,
        "from-feature",
        CreateOptions::new().with_root(&root).with_base("feature"),
    )
    .await
    .expect("create");

    // The worktree branched from feature, so it carries feature's commit and
    // its file.
    assert_eq!(feature_head, git_out(&wt.dir, &["rev-parse", "HEAD"]));
    assert!(wt.dir.join("b.txt").is_file());
    assert_eq!(feature_head, wt.base_commit);
}

/// Go `TestCreateWithEmptyBaseUsesHead`.
#[tokio::test]
async fn test_create_with_empty_base_uses_head() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let head = git_out(&dir, &["rev-parse", "HEAD"]);

    // An empty base is ignored: the worktree branches from the current HEAD.
    let wt = create(
        &ctx(),
        &dir,
        "default-base",
        CreateOptions::new().with_root(&root).with_base(""),
    )
    .await
    .expect("create");
    assert_eq!(head, git_out(&wt.dir, &["rev-parse", "HEAD"]));
}

/// Go `TestCreateWithInvalidBase`.
#[tokio::test]
async fn test_create_with_invalid_base() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let err = create(
        &ctx(),
        &dir,
        "bad-base",
        CreateOptions::new()
            .with_root(&root)
            .with_base("does-not-exist"),
    )
    .await
    .err();
    assert!(
        matches!(err, Some(Error::InvalidBase(_))),
        "expected ErrInvalidBase, got {err:?}"
    );
}

/// Go `TestCreateWithRemoteBaseFetches`.
#[tokio::test]
async fn test_create_with_remote_base_fetches() {
    let Some((_guard, remote)) = bootstrap_repo() else {
        return;
    };
    // A bare "remote" repo with one extra commit beyond what the clone has.
    fs::write(remote.join("remote-only.txt"), "R").unwrap();
    run_git(&remote, &["add", "."]);
    run_git(&remote, &["commit", "-m", "remote work"]);
    let remote_branch = git_out(&remote, &["rev-parse", "--abbrev-ref", "HEAD"]);

    // A clone that is behind: it lacks the remote's latest commit until
    // WithBase triggers a fetch.
    let clone_tmp = TempDir::new().unwrap();
    let clone = fs::canonicalize(clone_tmp.path()).unwrap();
    let remote_arg = remote.to_string_lossy().into_owned();
    run_git(&clone, &["clone", &remote_arg, "."]);
    run_git(&clone, &["config", "user.email", "test@example.com"]);
    run_git(&clone, &["config", "user.name", "Test User"]);
    run_git(&clone, &["config", "commit.gpgsign", "false"]);

    // Move the remote forward again so the clone's remote-tracking ref is
    // stale; only an explicit fetch (done by WithBase) brings it up to date.
    fs::write(remote.join("newer.txt"), "N").unwrap();
    run_git(&remote, &["add", "."]);
    run_git(&remote, &["commit", "-m", "newer work"]);
    let newer_head = git_out(&remote, &["rev-parse", "HEAD"]);

    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();
    let base = format!("origin/{remote_branch}");
    let wt = create(
        &ctx(),
        &clone,
        "from-remote",
        CreateOptions::new().with_root(&root).with_base(&base),
    )
    .await
    .expect("create");

    // The fetch pulled the latest remote commit, so the worktree starts there.
    assert_eq!(newer_head, git_out(&wt.dir, &["rev-parse", "HEAD"]));
    assert!(wt.dir.join("newer.txt").is_file());
}

/// Go `TestCreateWithRemoteBaseUpdatesTrackingRefWithoutFetchConfig`.
#[tokio::test]
async fn test_create_with_remote_base_updates_tracking_ref_without_fetch_config() {
    let Some((_guard, remote)) = bootstrap_repo() else {
        return;
    };
    // A remote with one extra commit beyond what the clone has.
    let remote_branch = git_out(&remote, &["rev-parse", "--abbrev-ref", "HEAD"]);

    let clone_tmp = TempDir::new().unwrap();
    let clone = fs::canonicalize(clone_tmp.path()).unwrap();
    let remote_arg = remote.to_string_lossy().into_owned();
    run_git(&clone, &["clone", &remote_arg, "."]);
    run_git(&clone, &["config", "user.email", "test@example.com"]);
    run_git(&clone, &["config", "user.name", "Test User"]);
    run_git(&clone, &["config", "commit.gpgsign", "false"]);
    // Drop the default fetch refspec so a bare "git fetch origin <branch>"
    // would only write FETCH_HEAD and leave refs/remotes/origin/<branch>
    // stale. fetch_base must use an explicit refspec to update it anyway.
    run_git(&clone, &["config", "--unset-all", "remote.origin.fetch"]);

    fs::write(remote.join("newer.txt"), "N").unwrap();
    run_git(&remote, &["add", "."]);
    run_git(&remote, &["commit", "-m", "newer work"]);
    let newer_head = git_out(&remote, &["rev-parse", "HEAD"]);

    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();
    let base = format!("origin/{remote_branch}");
    let wt = create(
        &ctx(),
        &clone,
        "from-remote-noconfig",
        CreateOptions::new().with_root(&root).with_base(&base),
    )
    .await
    .expect("create");

    // The explicit refspec updated the remote-tracking ref despite the
    // missing fetch config, so the worktree starts at the latest remote commit.
    assert_eq!(newer_head, git_out(&wt.dir, &["rev-parse", "HEAD"]));
    assert!(wt.dir.join("newer.txt").is_file());
}

/// Go `TestCreateFromSubfolder`.
#[tokio::test]
async fn test_create_from_subfolder() {
    let Some((_guard, repo_dir)) = bootstrap_repo() else {
        return;
    };
    let sub = repo_dir.join("nested");
    fs::create_dir_all(&sub).unwrap();
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(&ctx(), &sub, "", CreateOptions::new().with_root(&root))
        .await
        .expect("create");
    assert!(wt.dir.is_dir());
    assert!(wt.dir.join("a.txt").is_file());
}

/// Go `TestCreateOutsideGitRepo`.
#[tokio::test]
async fn test_create_outside_git_repo() {
    let outside = TempDir::new().unwrap();
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let err = create(
        &ctx(),
        outside.path(),
        "",
        CreateOptions::new().with_root(&root),
    )
    .await
    .err();
    assert!(
        matches!(err, Some(Error::NotGitRepository)),
        "expected ErrNotGitRepository, got {err:?}"
    );
}

/// Go `TestCreateRejectsUnsafeNames` (all 8 table subcases in one test,
/// like the other table-driven ports).
#[tokio::test]
async fn test_create_rejects_unsafe_names() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    for name in [
        "../escape",
        "../../etc/evil",
        "foo/bar",
        "foo\\bar",
        ".",
        "..",
        " leading",
        "trailing ",
    ] {
        let err = create(&ctx(), &dir, name, CreateOptions::new().with_root(&root))
            .await
            .err();
        assert!(
            matches!(err, Some(Error::InvalidName(_))),
            "name {name:?}: expected ErrInvalidName, got {err:?}"
        );
    }
}

/// Go `TestCreateRejectsDuplicateName`.
#[tokio::test]
async fn test_create_rejects_duplicate_name() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    create(&ctx(), &dir, "dup", CreateOptions::new().with_root(&root))
        .await
        .expect("first create");

    let err = create(&ctx(), &dir, "dup", CreateOptions::new().with_root(&root))
        .await
        .err();
    assert!(
        matches!(err, Some(Error::InvalidName(_))),
        "expected ErrInvalidName, got {err:?}"
    );
}

/// Go `TestStatusClean`.
#[tokio::test]
async fn test_status_clean() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(&ctx(), &dir, "clean", CreateOptions::new().with_root(&root))
        .await
        .expect("create");

    let st = wt.status(&ctx()).await.expect("status");
    assert!(!st.is_dirty());
    assert!(!st.modified);
    assert!(!st.untracked);
    assert!(!st.new_commits);
}

/// Go `TestStatusDetectsUntracked`.
#[tokio::test]
async fn test_status_detects_untracked() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "untracked",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");
    fs::write(wt.dir.join("new.txt"), "x").unwrap();

    let st = wt.status(&ctx()).await.expect("status");
    assert!(st.is_dirty());
    assert!(st.untracked);
    assert!(!st.modified);
    assert!(!st.new_commits);
}

/// Go `TestStatusDetectsModified`.
#[tokio::test]
async fn test_status_detects_modified() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "modified",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");
    fs::write(wt.dir.join("a.txt"), "changed").unwrap();

    let st = wt.status(&ctx()).await.expect("status");
    assert!(st.is_dirty());
    assert!(st.modified);
    assert!(!st.untracked);
    assert!(!st.new_commits);
}

/// Go `TestStatusDetectsNewCommits`.
#[tokio::test]
async fn test_status_detects_new_commits() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "committed",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    fs::write(wt.dir.join("a.txt"), "changed").unwrap();
    run_git(&wt.dir, &["commit", "-am", "work"]);

    let st = wt.status(&ctx()).await.expect("status");
    assert!(st.is_dirty());
    assert!(st.new_commits);
    // A committed change leaves a clean tree.
    assert!(!st.modified);
    assert!(!st.untracked);
}

/// Go `TestRemove`.
#[tokio::test]
async fn test_remove() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(&ctx(), &dir, "gone", CreateOptions::new().with_root(&root))
        .await
        .expect("create");
    assert!(wt.dir.is_dir());

    wt.remove(&ctx()).await.expect("remove");
    assert!(!wt.dir.exists());

    // The branch must be gone too.
    let branches = git_out(&dir, &["branch", "--list", &wt.branch]);
    assert!(branches.is_empty());
}

/// Go `TestRemoveDiscardsDirtyWork`.
#[tokio::test]
async fn test_remove_discards_dirty_work() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(&ctx(), &dir, "dirty", CreateOptions::new().with_root(&root))
        .await
        .expect("create");
    // Uncommitted change + untracked file + a new commit: removal must
    // still succeed and wipe everything.
    fs::write(wt.dir.join("a.txt"), "changed").unwrap();
    run_git(&wt.dir, &["commit", "-am", "work"]);
    fs::write(wt.dir.join("untracked.txt"), "x").unwrap();

    wt.remove(&ctx()).await.expect("remove");
    assert!(!wt.dir.exists());
}

/// Go `TestCreatePRValidatesRefBeforeGit`: a malformed ref fails fast with
/// ErrInvalidPRRef, before touching git or gh, even outside a repository.
#[tokio::test]
async fn test_create_pr_validates_ref_before_git() {
    let outside = TempDir::new().unwrap();
    let err = create_pr(&ctx(), outside.path(), "not-a-pr", CreateOptions::new())
        .await
        .err();
    assert!(
        matches!(err, Some(Error::InvalidPRRef(_))),
        "expected ErrInvalidPRRef, got {err:?}"
    );
}

/// Go `TestCreateWaitsForInflightAdd` pins the per-repository serialization
/// of `git worktree add` (#4922): concurrent adds in one repo race on the
/// .git/worktrees admin entries. Go uses goroutine+channel+time.After; the
/// port uses tokio::spawn + oneshot + timeout with the same timings.
#[tokio::test]
async fn test_create_waits_for_inflight_add() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let ctx = ctx();
    let common_dir = repo_common_dir(&ctx, &dir).await.expect("common dir");
    let permit = lock_adds(&ctx, &common_dir).await.expect("lock");

    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let bg_ctx = ctx.clone();
    let bg_dir = dir.clone();
    tokio::spawn(async move {
        let result = create(
            &bg_ctx,
            &bg_dir,
            "blocked",
            CreateOptions::new().with_root(&root),
        )
        .await;
        let _ = tx.send(result.err());
    });

    // Create must NOT finish while another add holds the repo lock; a
    // timeout here means it is still blocked, as Go expects.
    if let Ok(inner) = tokio::time::timeout(Duration::from_millis(200), &mut rx).await {
        let detail = match inner {
            Ok(None) => "succeeded".to_owned(),
            Ok(Some(e)) => e.to_string(),
            Err(_) => "sender dropped".to_owned(),
        };
        panic!("Create finished while another add held the repo lock: {detail}");
    }
    drop(permit);

    match tokio::time::timeout(Duration::from_secs(10), &mut rx).await {
        Ok(Ok(None)) => {}
        Ok(Ok(Some(e))) => panic!("Create failed after the lock was released: {e}"),
        Ok(Err(_)) => panic!("sender dropped"),
        Err(_) => panic!("Create did not finish after the repo lock was released"),
    }
}

/// Go `TestCreateLockSharedAcrossLinkedCheckouts` pins that the add lock is
/// keyed by the common git directory: a main checkout and its linked
/// worktrees update the same .git/worktrees, so creations through either
/// serialize.
#[tokio::test]
async fn test_create_lock_shared_across_linked_checkouts() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let ctx = ctx();

    let linked_tmp = TempDir::new().unwrap();
    let linked = linked_tmp.path().join("linked");
    let linked_arg = linked.to_string_lossy().into_owned();
    run_git(&dir, &["worktree", "add", "--detach", &linked_arg]);

    let main_common = repo_common_dir(&ctx, &dir).await.expect("main common");
    let linked_common = repo_common_dir(&ctx, &linked).await.expect("linked common");
    assert_eq!(
        main_common, linked_common,
        "both checkouts must resolve the same common git directory"
    );

    let permit = lock_adds(&ctx, &main_common).await.expect("lock");

    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let bg_ctx = ctx.clone();
    let bg_linked = linked.clone();
    tokio::spawn(async move {
        let result = create(
            &bg_ctx,
            &bg_linked,
            "blocked",
            CreateOptions::new().with_root(&root),
        )
        .await;
        let _ = tx.send(result.err());
    });

    if let Ok(inner) = tokio::time::timeout(Duration::from_millis(200), &mut rx).await {
        let detail = match inner {
            Ok(None) => "succeeded".to_owned(),
            Ok(Some(e)) => e.to_string(),
            Err(_) => "sender dropped".to_owned(),
        };
        panic!("Create from a linked checkout finished while the repo lock was held: {detail}");
    }
    drop(permit);

    match tokio::time::timeout(Duration::from_secs(10), &mut rx).await {
        Ok(Ok(None)) => {}
        Ok(Ok(Some(e))) => panic!("Create failed after the lock was released: {e}"),
        Ok(Err(_)) => panic!("sender dropped"),
        Err(_) => panic!("Create did not finish after the repo lock was released"),
    }
}

/// Go `TestLockAddsCancelsWaiter` pins the cancellable acquisition directly:
/// while one caller holds the repository's add semaphore, a second acquisition
/// with a cancelled context returns the context error instead of waiting for
/// the holder to release. No Create call is involved, so no repository-probe
/// timing can mask a regression back to an unconditional wait.
#[tokio::test]
async fn test_lock_adds_cancels_waiter() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let ctx = ctx();
    let key = repo_common_dir(&ctx, &dir).await.expect("key");
    let holder = lock_adds(&ctx, &key).await.expect("holder lock");

    let child = ctx.child();
    // Clone the token so the test can cancel after the waiter is spawned
    // (Go: context.WithCancel + cancel() after starting the goroutine).
    let cancel_token = child.cancel.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let bg_key = key.clone();
    tokio::spawn(async move {
        let _ = tx.send(lock_adds(&child, &bg_key).await);
    });
    // The semaphore is held, so the acquire branch can never complete; the
    // only way out of the acquisition select is the cancelled context.
    cancel_token.cancel();

    match tokio::time::timeout(Duration::from_secs(2), rx).await {
        Ok(Ok(Err(e))) => assert!(
            matches!(e, Error::Cancelled),
            "a cancelled waiter must return the context error, got {e:?}"
        ),
        Ok(Ok(Ok(_))) => panic!("cancelled acquisition returned a permit"),
        Ok(Err(_)) => panic!("sender dropped"),
        Err(_) => panic!("cancelled acquisition did not return while the semaphore was held"),
    }
    drop(holder);
}

/// Go `TestCreateCancelledDuringRepoProbe` keeps repository-probe cancellation
/// as its own regression: a cancellation landing before or inside the probe
/// must surface as the context error, not ErrNotGitRepository — a killed
/// probe is cancellation, not proof the directory is not a repository.
#[tokio::test]
async fn test_create_cancelled_during_repo_probe() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let child = ctx().child();
    child.cancel.cancel();
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let err = create(
        &child,
        &dir,
        "cancelled",
        CreateOptions::new().with_root(&root),
    )
    .await
    .err();
    assert!(
        matches!(err, Some(Error::Cancelled)),
        "expected context canceled, got {err:?}"
    );
}

// ===========================================================================
// Port of include_test.go (batch 4)
// ===========================================================================

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Go `includeFile`: write content at mode (unix mode bits; the parameter is
/// ignored on other platforms).
fn include_file(dir: &Path, name: &str, content: &str, mode: Option<u32>) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, content).unwrap();
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(m)).unwrap();
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
    }
}

/// Go `gitBytes` as used by the include tests: run `git -C dir <args>` with
/// raw stdin, returning raw stdout bytes on exit 0 or the stderr text as the
/// error. Deviation: no context (the callers' contexts are never cancelled
/// here).
fn git_bytes(dir: &Path, input: &[u8], args: &[&str]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

/// Go `os.Symlink` + `t.Skipf` on failure (false = skip the test).
fn make_symlink(target: &str, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = (target, link);
        false
    }
}

/// `os.Chmod` with raw mode bits (unix only; no-op elsewhere).
fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

/// `info.Mode().Perm()` of a filesystem path.
fn perm_of(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0o666
    }
}

/// Go `publicAncestors`: every ancestor of `path` (after symlink resolution)
/// up to the root carries both group and other execute bits.
fn public_ancestors(path: &Path) -> bool {
    let Ok(resolved) = std::fs::canonicalize(path) else {
        return false;
    };
    let Some(parent) = resolved.parent() else {
        return true;
    };
    let mut current = parent.to_path_buf();
    loop {
        let Ok(info) = std::fs::metadata(&current) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if info.permissions().mode() & 0o011 != 0o011 {
                return false;
            }
        }
        match current.parent() {
            Some(p) if p != current => current = p.to_path_buf(),
            _ => return true,
        }
    }
}

/// Go `t.Setenv("PATH", ...)`: prepend a directory to PATH and restore on
/// drop. t.Setenv is incompatible with t.Parallel — the two gh tests in Go
/// are likewise not parallel. The lock serialises the two PATH-mutating
/// tests against each other; no other test invokes gh, so the residual
/// PATH-lookup races are benign.
static PATH_LOCK: Mutex<()> = Mutex::new(());

struct PathGuard {
    _lock: MutexGuard<'static, ()>,
    saved: Option<std::ffi::OsString>,
}

impl Drop for PathGuard {
    fn drop(&mut self) {
        match &self.saved {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
    }
}

fn set_path_front(bin: &Path) -> PathGuard {
    let lock = PATH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let saved = std::env::var_os("PATH");
    let sep: std::ffi::OsString = {
        #[cfg(unix)]
        let s = std::ffi::OsString::from(":");
        #[cfg(not(unix))]
        let s = std::ffi::OsString::from(";");
        s
    };
    let joined = match &saved {
        Some(rest) => {
            let mut s = std::ffi::OsString::from(bin);
            s.push(&sep);
            s.push(rest);
            s
        }
        None => std::ffi::OsString::from(bin),
    };
    std::env::set_var("PATH", &joined);
    PathGuard { _lock: lock, saved }
}

/// Go-style fake for the `check` seam: counts calls, optionally cancels the
/// test context on the Nth call, and answers from `decide` with the batch's
/// NUL-separated input (Go: the `check` func value).
type DecideFn = Box<dyn Fn(&[u8]) -> Result<HashMap<String, bool>, Error> + Send + Sync>;

struct FakeCheck {
    calls: Arc<AtomicUsize>,
    cancel_at: usize,
    cancel: Option<Context>,
    decide: DecideFn,
}

impl include::IgnoreCheck for FakeCheck {
    fn check<'a>(
        &'a self,
        _ctx: &'a Context,
        _dir: &'a Path,
        paths: &'a [u8],
    ) -> include::CheckFuture<'a> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.cancel_at {
            if let Some(c) = &self.cancel {
                c.cancel.cancel();
            }
        }
        let outcome = (self.decide)(paths);
        Box::pin(async move { outcome })
    }
}

/// Go's counting wrapper around `checkIgnoredPaths` (the real git check).
struct CountingRealCheck {
    calls: Arc<AtomicUsize>,
}

impl include::IgnoreCheck for CountingRealCheck {
    fn check<'a>(
        &'a self,
        ctx: &'a Context,
        dir: &'a Path,
        paths: &'a [u8],
    ) -> include::CheckFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { include::check_ignored_paths(ctx, dir, paths).await })
    }
}

/// Go `TestWorktreeIncludeSelection`.
#[tokio::test]
async fn test_worktree_include_selection() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\ncache/\n*.key\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore local files"]);
    include_file(
        &dir,
        ".worktreeinclude",
        "# comment\n*.env\n!skip.env\n/cache/\n*.key\n",
        Some(0o644),
    );
    include_file(&dir, ".agentsignore", "private.key\n", Some(0o644));
    include_file(&dir, "local.env", "local", Some(0o600));
    include_file(&dir, "skip.env", "skip", Some(0o600));
    include_file(&dir, "ordinary.txt", "unignored", Some(0o600));
    #[cfg(unix)]
    let name = "line\nbreak";
    #[cfg(not(unix))]
    let name = "line-break";
    include_file(&dir, &format!("cache/nested/{name}"), "nested", Some(0o640));
    include_file(&dir, "private.key", "secret", Some(0o600));
    include_file(&dir, "public.key", "public", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "included",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    assert_eq!(
        wt.warnings,
        vec![".worktreeinclude: skipped a file protected by .agentsignore".to_owned()]
    );
    let expected = [
        ("local.env", "local"),
        ("cache/nested/line\nbreak", "nested"),
        ("public.key", "public"),
    ];
    for (name, content) in expected {
        let got = fs::read(wt.dir.join(name)).unwrap();
        assert_eq!(got, content.as_bytes(), "{name}");
    }
    for name in ["skip.env", "ordinary.txt", "private.key"] {
        assert!(!wt.dir.join(name).exists(), "{name} must not be copied");
    }
    #[cfg(unix)]
    assert_eq!(
        perm_of(&wt.dir.join("cache/nested/line\nbreak")),
        0o600,
        "nested copy must be private"
    );
}

/// Go `TestWorktreeIncludeDoesNotOverwriteBase`.
#[tokio::test]
async fn test_worktree_include_does_not_overwrite_base() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, "local.env", "tracked base", Some(0o600));
    run_git(&dir, &["add", "local.env"]);
    run_git(&dir, &["commit", "-m", "base file"]);
    run_git(&dir, &["branch", "with-file"]);
    run_git(&dir, &["rm", "local.env"]);
    run_git(&dir, &["commit", "-m", "remove file"]);
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, "local.env", "source", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "collision",
        CreateOptions::new().with_root(&root).with_base("with-file"),
    )
    .await
    .expect("create");

    let content = fs::read(wt.dir.join("local.env")).unwrap();
    assert_eq!(content, "tracked base".as_bytes());
    assert_eq!(wt.warnings.len(), 1, "{:?}", wt.warnings);
}

/// Go `TestWorktreeIncludeSourceAgentsIgnore`.
#[tokio::test]
async fn test_worktree_include_source_agents_ignore() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore env files"]);
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, ".agentsignore", "root.env\n", Some(0o644));
    include_file(&dir, "sub/.agentsignore", "/sub.env\n", Some(0o644));
    include_file(&dir, "root.env", "root secret", Some(0o600));
    include_file(&dir, "sub/sub.env", "sub secret", Some(0o600));
    include_file(&dir, "safe.env", "safe", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir.join("sub"),
        "protected",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    assert!(!wt.dir.join("root.env").exists());
    assert!(!wt.dir.join("sub").join("sub.env").exists());
    assert!(wt.dir.join("safe.env").exists());
    assert_eq!(
        wt.warnings,
        vec![".worktreeinclude: skipped 2 files protected by .agentsignore".to_owned()]
    );
}

/// Go `TestWorktreeIncludeDoesNotCopyAgentsIgnoreVariants`.
#[tokio::test]
async fn test_worktree_include_does_not_copy_agents_ignore_variants() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(
        &dir,
        ".gitignore",
        ".AGENTSIGNORE\nnested/\n*.env\n",
        Some(0o644),
    );
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore local files"]);
    include_file(
        &dir,
        ".worktreeinclude",
        ".AGENTSIGNORE\nnested/\n*.env\n",
        Some(0o644),
    );
    include_file(&dir, ".AGENTSIGNORE", "", Some(0o644));
    include_file(&dir, "nested/.AgEnTsIgNoRe", "", Some(0o644));
    include_file(&dir, "safe.env", "safe", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "ignore-variants",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    assert!(!wt.dir.join(".AGENTSIGNORE").exists());
    assert!(!wt.dir.join("nested").join(".AgEnTsIgNoRe").exists());
    let content = fs::read(wt.dir.join("safe.env")).unwrap();
    assert_eq!(content, "safe".as_bytes());
    assert_eq!(
        wt.warnings,
        vec![".worktreeinclude: skipped 2 files protected by .agentsignore".to_owned()]
    );
}

/// Go `TestWorktreeIncludeUppercaseActiveAgentsIgnore` (t.Skip when the
/// filesystem is case-sensitive: `.agentsignore` would not exist).
#[tokio::test]
async fn test_worktree_include_uppercase_active_agents_ignore() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", ".AGENTSIGNORE\n*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore local files"]);
    include_file(
        &dir,
        ".worktreeinclude",
        ".AGENTSIGNORE\n*.env\n",
        Some(0o644),
    );
    include_file(&dir, ".AGENTSIGNORE", "private.env\n", Some(0o644));
    if !dir.join(".agentsignore").exists() {
        return; // Go: t.Skip("filesystem is case-sensitive")
    }
    include_file(&dir, "private.env", "secret", Some(0o600));
    include_file(&dir, "safe.env", "safe", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "uppercase-policy",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    assert!(!wt.dir.join(".AGENTSIGNORE").exists());
    assert!(!wt.dir.join("private.env").exists());
    let content = fs::read(wt.dir.join("safe.env")).unwrap();
    assert_eq!(content, "safe".as_bytes());
    assert_eq!(
        wt.warnings,
        vec![".worktreeinclude: skipped 2 files protected by .agentsignore".to_owned()]
    );
}

/// Go `TestWorktreeIncludeUnsafePaths`: copyIncludedFile rejects escaping,
/// symlinked, and non-regular sources without touching the outside file.
#[tokio::test]
async fn test_worktree_include_unsafe_paths() {
    let source_tmp = TempDir::new().unwrap();
    let source = source_tmp.path().to_path_buf();
    let dest_tmp = TempDir::new().unwrap();
    let dest = dest_tmp.path().to_path_buf();
    let outside_tmp = TempDir::new().unwrap();
    let outside = outside_tmp.path().to_path_buf();
    include_file(&source, "file", "source", Some(0o600));
    include_file(&outside, "file", "outside", Some(0o600));
    fs::create_dir(source.join("directory")).unwrap();
    if !make_symlink(outside.to_str().unwrap(), &source.join("link")) {
        return; // Go: t.Skipf("symlink: %v")
    }
    // Go: require.NoError on these two symlinks; a failure here only means
    // the platform cannot do what the test needs, so skip like the first.
    if !make_symlink(
        outside.join("file").to_str().unwrap(),
        &source.join("linked-file"),
    ) || !make_symlink(outside.to_str().unwrap(), &dest.join("directory"))
    {
        return;
    }
    let src = cap_std::fs::Dir::open_ambient_dir(&source, cap_std::ambient_authority()).unwrap();
    let dst = cap_std::fs::Dir::open_ambient_dir(&dest, cap_std::ambient_authority()).unwrap();
    for path in ["../file", "link/file", "linked-file", "directory/file"] {
        let err = include::copy_included_file(&ctx(), &src, &source, &dst, path)
            .await
            .err();
        assert!(err.is_some(), "{path:?} must fail");
    }
    let content = fs::read(outside.join("file")).unwrap();
    assert_eq!(content, "outside".as_bytes());
}

/// Go `TestWorktreeIncludeWarningsDoNotLoseWorktree`.
#[tokio::test]
async fn test_worktree_include_warnings_do_not_lose_worktree() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    fs::create_dir(dir.join(".worktreeinclude")).unwrap();
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "bad-config",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    assert!(wt.dir.is_dir());
    assert_eq!(wt.warnings.len(), 1, "{:?}", wt.warnings);
    assert!(
        wt.warnings[0].contains("regular file"),
        "{}",
        wt.warnings[0]
    );
}

/// Go `TestWorktreeIncludePR`: a fake `gh` on PATH checks out a branch, and
/// the include copy still runs.
#[tokio::test]
async fn test_worktree_include_pr() {
    if !cfg!(unix) {
        return; // Go: t.Skip("shell script")
    }
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore env files"]);
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, "local.env", "present", Some(0o600));
    let bin_tmp = TempDir::new().unwrap();
    let bin = bin_tmp.path().to_path_buf();
    include_file(
        &bin,
        "gh",
        "#!/bin/sh\ngit checkout -b pr-test\n",
        Some(0o755),
    );
    let _path_guard = set_path_front(&bin);
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create_pr(&ctx(), &dir, "123", CreateOptions::new().with_root(&root))
        .await
        .expect("create_pr");

    assert!(wt.warnings.is_empty(), "{:?}", wt.warnings);
    let content = fs::read(wt.dir.join("local.env")).unwrap();
    assert_eq!(content, "present".as_bytes());
}

/// Go `TestWorktreeIncludeDestinationIgnore` (subtests "base" and "pr"):
/// only files ignored under BOTH the source's working rules and the
/// destination's checked-out rules are copied, and the shared git config /
/// info/exclude stay untouched.
#[tokio::test]
async fn test_worktree_include_destination_ignore() {
    for kind in ["base", "pr"] {
        if kind == "pr" && !cfg!(unix) {
            continue; // Go: t.Skip("shell script")
        }
        let Some((_guard, dir)) = bootstrap_repo() else {
            return;
        };
        include_file(
            &dir,
            ".gitignore",
            "*.env\n!exposed*.env\n!:/*.env\n",
            Some(0o644),
        );
        run_git(&dir, &["add", ".gitignore"]);
        run_git(&dir, &["commit", "-m", "destination ignore rules"]);
        run_git(&dir, &["branch", "destination"]);
        let sibling_tmp = TempDir::new().unwrap();
        let sibling = sibling_tmp.path().join("sibling");
        run_git(
            &dir,
            &["worktree", "add", "--detach", &sibling.to_string_lossy()],
        );
        include_file(&dir, ".gitignore", "*.env\n*.key\n", Some(0o644));
        include_file(&dir, ".worktreeinclude", "*.env\n*.key\n", Some(0o644));
        let mut copied: Vec<&str> = vec!["safe.env", "nested/safe.env"];
        let mut skipped: Vec<&str> = vec!["exposed.env", "local.key"];
        if cfg!(unix) {
            copied.extend_from_slice(&["[safe]*?.env", "line\nbreak.env", "# ! trailing .env"]);
            skipped.extend_from_slice(&[
                "exposed[abc]*?.env",
                "[unsafe]*?.key",
                "line\nbreak.key",
                ":/safe.env",
            ]);
        }
        for name in copied.iter().chain(skipped.iter()) {
            include_file(&dir, name, "secret", Some(0o600));
        }
        let config_path = git_out(&dir, &["rev-parse", "--git-path", "config"]);
        let exclude_path = git_out(&dir, &["rev-parse", "--git-path", "info/exclude"]);
        let config_path = if Path::new(&config_path).is_absolute() {
            PathBuf::from(config_path)
        } else {
            dir.join(&config_path)
        };
        let exclude_path = if Path::new(&exclude_path).is_absolute() {
            PathBuf::from(exclude_path)
        } else {
            dir.join(&exclude_path)
        };
        let config_before = fs::read(&config_path).unwrap();
        let exclude_before = fs::read(&exclude_path).unwrap();
        let root_tmp = TempDir::new().unwrap();
        let root = root_tmp.path().to_string_lossy().into_owned();
        let wt = if kind == "base" {
            create(
                &ctx(),
                &dir,
                "destination-test",
                CreateOptions::new()
                    .with_root(&root)
                    .with_base("destination"),
            )
            .await
            .expect("create")
        } else {
            let bin_tmp = TempDir::new().unwrap();
            let bin = bin_tmp.path().to_path_buf();
            include_file(
                &bin,
                "gh",
                "#!/bin/sh\ngit checkout destination\n",
                Some(0o755),
            );
            let _path_guard = set_path_front(&bin);
            create_pr(&ctx(), &dir, "123", CreateOptions::new().with_root(&root))
                .await
                .expect("create_pr")
        };
        assert_eq!(wt.warnings.len(), skipped.len(), "{:?}", wt.warnings);
        for warning in &wt.warnings {
            assert!(
                warning.contains("not ignored in destination; skipped"),
                "{warning}"
            );
        }
        for name in &copied {
            assert!(wt.dir.join(name).exists(), "{name}");
            let input = format!("./{name}\u{0}");
            let out = git_bytes(
                &wt.dir,
                input.as_bytes(),
                &["check-ignore", "-z", "--stdin"],
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(out, input.as_bytes(), "{name}");
        }
        for name in &skipped {
            assert!(!wt.dir.join(name).exists(), "{name}");
            let input = format!("./{name}\u{0}");
            assert!(
                git_bytes(
                    &wt.dir,
                    input.as_bytes(),
                    &["check-ignore", "-z", "--stdin"]
                )
                .is_err(),
                "{name} must not be ignored in the worktree"
            );
            assert!(
                git_bytes(
                    &sibling,
                    input.as_bytes(),
                    &["check-ignore", "-z", "--stdin"]
                )
                .is_err(),
                "{name} must not be ignored in the sibling"
            );
            assert!(
                git_bytes(&dir, input.as_bytes(), &["check-ignore", "-z", "--stdin"]).is_ok(),
                "{name} must be ignored in the source"
            );
        }
        assert!(git_out(&wt.dir, &["status", "--porcelain"]).is_empty());
        run_git(&wt.dir, &["add", "-A"]);
        assert!(git_out(&wt.dir, &["diff", "--cached", "--name-only"]).is_empty());
        assert_eq!(fs::read(&config_path).unwrap(), config_before);
        assert_eq!(fs::read(&exclude_path).unwrap(), exclude_before);
    }
}

/// Go `TestWorktreeIncludeSourcePathspecMagic`: a source file literally named
/// ":/safe.env" must not pick up pathspec-magic semantics.
#[tokio::test]
async fn test_worktree_include_source_pathspec_magic() {
    if !cfg!(unix) {
        return; // Go: t.Skip("colon in filename")
    }
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "destination ignore rules"]);
    run_git(&dir, &["branch", "destination"]);
    include_file(&dir, ".gitignore", "*.env\n!:/*.env\n", Some(0o644));
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, ":/safe.env", "not ignored in source", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "source-magic",
        CreateOptions::new()
            .with_root(&root)
            .with_base("destination"),
    )
    .await
    .expect("create");

    assert!(wt.warnings.is_empty(), "{:?}", wt.warnings);
    assert!(!wt.dir.join(":").join("safe.env").exists());
}

/// Go `TestWorktreeIncludeDoesNotCopyIgnoreFiles`: nested .gitignore and
/// .gitattributes are reported and skipped; the secret still copies and
/// stays ignored in the worktree.
#[tokio::test]
async fn test_worktree_include_does_not_copy_ignore_files() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "nested/\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore nested files"]);
    include_file(&dir, ".worktreeinclude", "nested/\n", Some(0o644));
    include_file(&dir, "nested/.gitignore", "!secret.env\n", Some(0o644));
    include_file(
        &dir,
        "nested/.gitattributes",
        "secret.env !export-ignore\n",
        Some(0o644),
    );
    include_file(&dir, "nested/secret.env", "secret", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "ignore-file",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    assert_eq!(wt.warnings.len(), 2, "{:?}", wt.warnings);
    for warning in &wt.warnings {
        assert!(
            warning.contains("Git control files are not copied"),
            "{warning}"
        );
    }
    assert!(!wt.dir.join("nested").join(".gitignore").exists());
    assert!(!wt.dir.join("nested").join(".gitattributes").exists());
    assert!(wt.dir.join("nested").join("secret.env").exists());
    run_git(&wt.dir, &["check-ignore", "nested/secret.env"]);
    assert!(git_out(&wt.dir, &["status", "--porcelain"]).is_empty());
    run_git(&wt.dir, &["add", "-A"]);
    assert!(git_out(&wt.dir, &["diff", "--cached", "--name-only"]).is_empty());
}

/// Go `TestWorktreeIncludeDestinationSymlinkDoesNotBlockOtherFiles`.
#[tokio::test]
async fn test_worktree_include_destination_symlink_does_not_block_other_files() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    include_file(&dir, "link-target", "target", Some(0o600));
    if !make_symlink("link-target", &dir.join("link")) {
        return; // Go: t.Skipf("symlink: %v")
    }
    run_git(&dir, &["add", ".gitignore", "link", "link-target"]);
    run_git(&dir, &["commit", "-m", "destination symlink"]);
    run_git(&dir, &["branch", "destination-symlink"]);
    fs::remove_file(dir.join("link")).unwrap();
    include_file(&dir, "link/local.env", "secret", Some(0o600));
    include_file(&dir, "safe.env", "safe", Some(0o600));
    for i in 0..64 {
        include_file(
            &dir,
            &format!("cache/file-{i:03}.env"),
            "cached",
            Some(0o600),
        );
    }
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "symlink-dest",
        CreateOptions::new()
            .with_root(&root)
            .with_base("destination-symlink"),
    )
    .await
    .expect("create");

    assert_eq!(wt.warnings.len(), 1, "{:?}", wt.warnings);
    assert!(
        wt.warnings[0].contains("checking destination ignore rules"),
        "{}",
        wt.warnings[0]
    );
    assert!(wt.dir.join("safe.env").exists());
    for i in 0..64 {
        let content = fs::read(wt.dir.join(format!("cache/file-{i:03}.env"))).unwrap();
        assert_eq!(content, "cached".as_bytes());
    }
    assert!(git_out(&wt.dir, &["status", "--porcelain"]).is_empty());
    run_git(&wt.dir, &["add", "-A"]);
    assert!(git_out(&wt.dir, &["diff", "--cached", "--name-only"]).is_empty());
}

/// Go `TestCheckDestinationPathsGitBatchSplitting`: one failing batch is
/// bisected / ancestor-inspected instead of re-checking every name.
#[tokio::test]
async fn test_check_destination_paths_git_batch_splitting() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n!exposed.env\n", Some(0o644));
    include_file(&dir, "target", "target", Some(0o600));
    if !make_symlink("target", &dir.join("link")) {
        return; // Go: t.Skipf("symlink: %v")
    }
    let mut paths: Vec<u8> = Vec::new();
    for i in 0..512 {
        paths.extend_from_slice(format!("file-{i:03}.env\0").as_bytes());
    }
    paths.extend_from_slice(b"link/bad.env\0exposed.env\0");
    let calls = Arc::new(AtomicUsize::new(0));
    let check = CountingRealCheck {
        calls: calls.clone(),
    };
    let mut warnings = include::IncludeWarnings::new();

    let (ignored, failed) =
        include::check_destination_paths(&ctx(), &dir, &paths, &check, &mut warnings).await;

    assert!(
        calls.load(Ordering::SeqCst) <= 21,
        "{} calls",
        calls.load(Ordering::SeqCst)
    );
    assert_eq!(ignored.len(), 512);
    for i in 0..512 {
        assert!(ignored.contains(&format!("file-{i:03}.env")));
    }
    assert!(!ignored.contains("exposed.env"));
    assert_eq!(failed.len(), 1);
    assert!(failed.contains("link/bad.env"));
    assert_eq!(warnings.entries.len(), 1, "{:?}", warnings.entries);
    assert!(
        warnings.entries[0].contains("\"link/bad.env\": checking destination ignore rules"),
        "{}",
        warnings.entries[0]
    );
}

/// Go `TestCheckDestinationPathsFailures`: a batch that fails is bisected
/// down to single names; only the offending names end up in `failed`.
#[tokio::test]
async fn test_check_destination_paths_failures() {
    let paths: Vec<u8> = b"good\0bad-one\0line\nbreak\0bad-two\0unignored\0".to_vec();
    let calls = Arc::new(AtomicUsize::new(0));
    let check = FakeCheck {
        calls: calls.clone(),
        cancel_at: 0,
        cancel: None,
        decide: Box::new(|input| {
            for name in input.split(|b| *b == 0) {
                if name.starts_with(b"bad-") {
                    return Err(Error::Git("collision".into()));
                }
            }
            let mut ignored = HashMap::new();
            for name in input.split(|b| *b == 0) {
                if !name.is_empty() && name != b"unignored" {
                    ignored.insert(String::from_utf8_lossy(name).into_owned(), true);
                }
            }
            Ok(ignored)
        }),
    };
    let mut warnings = include::IncludeWarnings::new();

    let (ignored, failed) =
        include::check_destination_paths(&ctx(), Path::new(""), &paths, &check, &mut warnings)
            .await;

    assert!(
        calls.load(Ordering::SeqCst) < 10,
        "{} calls",
        calls.load(Ordering::SeqCst)
    );
    let expected_ignored: HashSet<String> = ["good".to_owned(), "line\nbreak".to_owned()]
        .into_iter()
        .collect();
    assert_eq!(ignored, expected_ignored);
    let expected_failed: HashSet<String> = ["bad-one".to_owned(), "bad-two".to_owned()]
        .into_iter()
        .collect();
    assert_eq!(failed, expected_failed);
    assert_eq!(
        warnings.entries,
        vec![
            ".worktreeinclude: \"bad-one\": checking destination ignore rules: collision"
                .to_owned(),
            ".worktreeinclude: \"bad-two\": checking destination ignore rules: collision"
                .to_owned(),
        ]
    );
}

/// Go `TestCheckDestinationPathsGlobalError`: every batch fails, so bisection
/// walks down to each name and each one is reported.
#[tokio::test]
async fn test_check_destination_paths_global_error() {
    let calls = Arc::new(AtomicUsize::new(0));
    let check = FakeCheck {
        calls: calls.clone(),
        cancel_at: 0,
        cancel: None,
        decide: Box::new(|_| Err(Error::Git("global failure".into()))),
    };
    let mut warnings = include::IncludeWarnings::new();

    let (ignored, failed) = include::check_destination_paths(
        &ctx(),
        Path::new(""),
        b"a\0b\0c\0",
        &check,
        &mut warnings,
    )
    .await;

    assert_eq!(calls.load(Ordering::SeqCst), 5);
    assert!(ignored.is_empty());
    let expected_failed: HashSet<String> = ["a".to_owned(), "b".to_owned(), "c".to_owned()]
        .into_iter()
        .collect();
    assert_eq!(failed, expected_failed);
    assert_eq!(
        warnings.entries,
        vec![
            ".worktreeinclude: \"a\": checking destination ignore rules: global failure".to_owned(),
            ".worktreeinclude: \"b\": checking destination ignore rules: global failure".to_owned(),
            ".worktreeinclude: \"c\": checking destination ignore rules: global failure".to_owned(),
        ]
    );
}

/// Go `TestCheckDestinationPathsBoundedFailures`: pre-seeded warnings stay
/// within budget, and the check limit reports the unverified remainder.
#[tokio::test]
async fn test_check_destination_paths_bounded_failures() {
    for scenario in ["shared conflict", "global error"] {
        let count = 4096usize;
        let mut paths: Vec<u8> = Vec::new();
        for i in 0..count {
            paths.extend_from_slice(format!("link/file-{i:04}.env\0").as_bytes());
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let mut warnings = include::IncludeWarnings::new();
        for _ in 0..include::MAX_INCLUDE_WARNINGS {
            warnings.add("earlier warning".to_owned());
        }
        warnings.protected = 1;
        warnings.cancelled = "cancellation warning".to_owned();
        let (ignored, failed);
        if scenario == "shared conflict" {
            let Some((_guard, dir)) = bootstrap_repo() else {
                continue; // Go: t.Skip via bootstrapRepo
            };
            include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
            include_file(&dir, "target", "target", Some(0o600));
            if !make_symlink("target", &dir.join("link")) {
                continue; // Go: t.Skipf("symlink: %v")
            }
            let check = CountingRealCheck {
                calls: calls.clone(),
            };
            let result =
                include::check_destination_paths(&ctx(), &dir, &paths, &check, &mut warnings).await;
            ignored = result.0;
            failed = result.1;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        } else {
            let dir_tmp = TempDir::new().unwrap();
            let check = FakeCheck {
                calls: calls.clone(),
                cancel_at: 0,
                cancel: None,
                decide: Box::new(|_| Err(Error::Git("global failure".into()))),
            };
            let result = include::check_destination_paths(
                &ctx(),
                dir_tmp.path(),
                &paths,
                &check,
                &mut warnings,
            )
            .await;
            ignored = result.0;
            failed = result.1;
            assert_eq!(
                calls.load(Ordering::SeqCst),
                include::MAX_DESTINATION_CHECKS
            );
        }
        assert!(ignored.is_empty());
        assert_eq!(failed.len(), count);
        for i in 0..count {
            assert!(failed.contains(&format!("link/file-{i:04}.env")));
        }
        let result = warnings.result();
        assert!(result.len() <= include::MAX_INCLUDE_WARNINGS);
        let joined = result.join("\n");
        assert!(joined.contains("additional warnings omitted"), "{joined}");
        assert!(joined.contains("protected by .agentsignore"), "{joined}");
        assert!(joined.contains("cancellation warning"), "{joined}");
        if scenario == "global error" {
            assert!(
                joined.contains("destination ignore check limit reached; 4096 files skipped without verification"),
                "{joined}"
            );
            assert!(joined.contains("global failure"), "{joined}");
        } else {
            assert!(warnings.check_limit.is_empty());
        }
    }
}

/// Go `TestCheckDestinationPathsBoundedMixedFailures`: the failing `link/`
/// half exhausts the check budget; the succeeding `safe/` half is recorded
/// before the limit hits.
#[tokio::test]
async fn test_check_destination_paths_bounded_mixed_failures() {
    let mut paths: Vec<u8> = Vec::new();
    for i in 0..4096 {
        paths.extend_from_slice(format!("link/file-{i:04}.env\0").as_bytes());
    }
    for i in 0..4096 {
        paths.extend_from_slice(format!("safe/file-{i:04}.env\0").as_bytes());
    }
    paths.extend_from_slice(b"exposed.env\0");
    let calls = Arc::new(AtomicUsize::new(0));
    let check = FakeCheck {
        calls: calls.clone(),
        cancel_at: 0,
        cancel: None,
        decide: Box::new(|input| {
            if String::from_utf8_lossy(input).contains("link/") {
                return Err(Error::Git("collision".into()));
            }
            let mut ignored = HashMap::new();
            for name in input.split(|b| *b == 0) {
                if name.starts_with(b"safe/") {
                    ignored.insert(String::from_utf8_lossy(name).into_owned(), true);
                }
            }
            Ok(ignored)
        }),
    };
    let mut warnings = include::IncludeWarnings::new();

    let (ignored, failed) =
        include::check_destination_paths(&ctx(), Path::new(""), &paths, &check, &mut warnings)
            .await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        include::MAX_DESTINATION_CHECKS
    );
    assert_eq!(ignored.len(), 4096);
    for i in 0..4096 {
        assert!(ignored.contains(&format!("safe/file-{i:04}.env")));
        assert!(failed.contains(&format!("link/file-{i:04}.env")));
    }
    assert!(!failed.contains("exposed.env"));
    assert!(!ignored.contains("exposed.env"));
    assert!(
        warnings
            .check_limit
            .contains("without verification: collision"),
        "{}",
        warnings.check_limit
    );
}

/// Go `TestCheckDestinationPathsUnevenAndSparseGitConflicts`: one ancestor
/// inspection separates the symlinked `link/` names from the rest in two
/// calls.
#[tokio::test]
async fn test_check_destination_paths_uneven_and_sparse_git_conflicts() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n!exposed.env\n", Some(0o644));
    include_file(&dir, "target", "target", Some(0o600));
    if !make_symlink("target", &dir.join("link")) {
        return; // Go: t.Skipf("symlink: %v")
    }
    let mut paths: Vec<u8> = Vec::new();
    for i in 0..100 {
        paths.extend_from_slice(format!("a/{i:04}.env\0").as_bytes());
    }
    for i in 0..4096 {
        paths.extend_from_slice(format!("link/{i:04}.env\0").as_bytes());
    }
    for i in 0..100 {
        paths.extend_from_slice(format!("z/{i:04}.env\0").as_bytes());
    }
    for i in 0..64 {
        paths.extend_from_slice(format!("sparse-{i:04}.env\0link/sparse-{i:04}.env\0").as_bytes());
    }
    paths.extend_from_slice(b"exposed.env\0");
    let calls = Arc::new(AtomicUsize::new(0));
    let check = CountingRealCheck {
        calls: calls.clone(),
    };
    let mut warnings = include::IncludeWarnings::new();

    let (ignored, failed) =
        include::check_destination_paths(&ctx(), &dir, &paths, &check, &mut warnings).await;

    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(ignored.len(), 264);
    assert_eq!(failed.len(), 4160);
    for i in 0..100 {
        assert!(ignored.contains(&format!("a/{i:04}.env")));
        assert!(ignored.contains(&format!("z/{i:04}.env")));
    }
    for i in 0..64 {
        assert!(ignored.contains(&format!("sparse-{i:04}.env")));
        assert!(failed.contains(&format!("link/sparse-{i:04}.env")));
    }
    assert!(!ignored.contains("exposed.env"));
    assert!(!failed.contains("exposed.env"));
    assert!(warnings.check_limit.is_empty());
}

/// Go `TestCheckDestinationPathsCancellationAtLimit`: cancelling inside the
/// final allowed call stops the walk without recording failures.
#[tokio::test]
async fn test_check_destination_paths_cancellation_at_limit() {
    let ctx = ctx();
    let mut paths: Vec<u8> = Vec::new();
    for i in 0..4096 {
        paths.extend_from_slice(format!("file-{i:04}\0").as_bytes());
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let check = FakeCheck {
        calls: calls.clone(),
        cancel_at: include::MAX_DESTINATION_CHECKS,
        cancel: Some(ctx.clone()),
        decide: Box::new(|_| Err(Error::Git("failure".into()))),
    };
    let mut warnings = include::IncludeWarnings::new();

    let (ignored, failed) =
        include::check_destination_paths(&ctx, Path::new(""), &paths, &check, &mut warnings).await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        include::MAX_DESTINATION_CHECKS
    );
    assert!(ignored.is_empty());
    assert!(failed.is_empty());
    assert!(warnings.check_limit.is_empty());
    assert!(ctx.is_cancelled());
}

/// Go `TestCheckDestinationPathsCancellation` (subtests 0, 1, 2): the loop
/// notices cancellation before the next call and records nothing.
#[tokio::test]
async fn test_check_destination_paths_cancellation() {
    for cancel_at in [0usize, 1, 2] {
        let ctx = ctx();
        if cancel_at == 0 {
            ctx.cancel.cancel();
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let check = FakeCheck {
            calls: calls.clone(),
            cancel_at,
            cancel: Some(ctx.clone()),
            decide: Box::new(|_| Err(Error::Git("failure".into()))),
        };
        let mut warnings = include::IncludeWarnings::new();

        let (ignored, failed) = include::check_destination_paths(
            &ctx,
            Path::new(""),
            b"a\0b\0c\0d\0",
            &check,
            &mut warnings,
        )
        .await;

        assert_eq!(calls.load(Ordering::SeqCst), cancel_at);
        assert!(ignored.is_empty());
        assert!(failed.is_empty());
        assert!(warnings.entries.is_empty());
        assert!(ctx.is_cancelled());
    }
}

/// Go `TestWorktreeIncludeDestinationCheckFailure`: a destination that is
/// not a git repository fails the ignore check, and the file is not copied.
#[tokio::test]
async fn test_worktree_include_destination_check_failure() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, "local.env", "secret", Some(0o600));
    let dest_tmp = TempDir::new().unwrap();

    let warnings = include::copy_included_files(&ctx(), &dir, &dir, dest_tmp.path()).await;

    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("checking destination ignore rules"),
        "{}",
        warnings[0]
    );
    assert!(!dest_tmp.path().join("local.env").exists());
}

/// Go `TestWorktreeIncludePrivateDirectories` (subtests existing=false/true):
/// a 0700 source directory keeps the copy private without warnings.
#[tokio::test]
async fn test_worktree_include_private_directories() {
    if !cfg!(unix) {
        return; // Go: t.Skip("POSIX mode bits")
    }
    for existing in [false, true] {
        let Some((_guard, dir)) = bootstrap_repo() else {
            return;
        };
        set_mode(&dir, 0o755);
        include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
        if existing {
            include_file(&dir, "private/tracked", "tracked", Some(0o644));
        }
        run_git(&dir, &["add", ".gitignore"]);
        if existing {
            run_git(&dir, &["add", "private/tracked"]);
        }
        run_git(&dir, &["commit", "-m", "ignore local files"]);
        include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
        include_file(&dir, "private/secret.env", "secret", Some(0o644));
        set_mode(&dir.join("private"), 0o700);
        let root_tmp = TempDir::new().unwrap();
        let root = root_tmp.path().to_string_lossy().into_owned();

        let wt = create(
            &ctx(),
            &dir,
            "private",
            CreateOptions::new().with_root(&root),
        )
        .await
        .expect("create");

        set_mode(&wt.dir, 0o755);
        assert!(wt.warnings.is_empty(), "{:?}", wt.warnings);
        if existing {
            // The checkout already created private/ with default perms; the
            // copied file inside must still be private.
            assert_eq!(
                perm_of(&wt.dir.join("private").join("secret.env")) & 0o077,
                0
            );
        } else {
            // The copy created private/ itself: 0700.
            assert_eq!(perm_of(&wt.dir.join("private")) & 0o077, 0);
        }
    }
}

/// Go `TestWorktreeIncludeProtectedDestinationSymlink`: the protected name
/// is summarized without leaking its path, and the destination symlink only
/// blocks its own subtree.
#[tokio::test]
async fn test_worktree_include_protected_destination_symlink() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    include_file(&dir, "target", "target", Some(0o600));
    if !make_symlink("target", &dir.join("link")) {
        return; // Go: t.Skipf("symlink: %v")
    }
    run_git(&dir, &["add", ".gitignore", "link", "target"]);
    run_git(&dir, &["commit", "-m", "destination symlink"]);
    run_git(&dir, &["branch", "symlink-base"]);
    fs::remove_file(dir.join("link")).unwrap();
    include_file(&dir, "link/hidden-name.env", "hidden-content", Some(0o600));
    include_file(&dir, "link/unprotected.env", "other", Some(0o600));
    include_file(&dir, "safe.env", "safe", Some(0o600));
    include_file(&dir, ".agentsignore", "link/hidden-name.env\n", Some(0o600));
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "protected-symlink",
        CreateOptions::new()
            .with_root(&root)
            .with_base("symlink-base"),
    )
    .await
    .expect("create");

    assert_eq!(wt.warnings.len(), 2, "{:?}", wt.warnings);
    let joined = wt.warnings.join("\n");
    assert!(
        joined.contains("checking destination ignore rules"),
        "{joined}"
    );
    assert!(joined.contains("protected by .agentsignore"), "{joined}");
    assert!(!joined.contains("hidden-name"), "{joined}");
    assert!(!joined.contains("hidden-content"), "{joined}");
    assert!(wt.dir.join("safe.env").exists());
}

/// Go `TestWorktreeIncludeWarningBudget`: 150 protected files summarize, the
/// 150 "not ignored" warnings fit the 17-entry budget plus the 133-omitted
/// line, and no protected name leaks.
#[tokio::test]
async fn test_worktree_include_warning_budget() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "protected/\n*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore local files"]);
    run_git(&dir, &["branch", "base"]);
    include_file(
        &dir,
        ".gitignore",
        "protected/\n*.env\n*.key\n",
        Some(0o644),
    );
    include_file(&dir, ".worktreeinclude", "protected/\n*.key\n", Some(0o644));
    include_file(&dir, ".agentsignore", "protected/\n", Some(0o644));
    for i in 0..150 {
        include_file(
            &dir,
            &format!("protected/hidden-{i:03}.env"),
            "secret",
            Some(0o600),
        );
        include_file(&dir, &format!("exposed-{i:03}.key"), "secret", Some(0o600));
    }
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();

    let wt = create(
        &ctx(),
        &dir,
        "warnings",
        CreateOptions::new().with_root(&root).with_base("base"),
    )
    .await
    .expect("create");

    assert!(
        wt.warnings.len() <= include::MAX_INCLUDE_WARNINGS,
        "{:?}",
        wt.warnings
    );
    let joined = wt.warnings.join("\n");
    assert!(
        joined.len() <= include::MAX_INCLUDE_WARNINGS * (include::MAX_INCLUDE_WARNING_BYTES + 1)
    );
    assert!(
        joined.contains("skipped 150 files protected by .agentsignore"),
        "{joined}"
    );
    assert!(
        joined.contains("133 additional warnings omitted"),
        "{joined}"
    );
    assert!(!joined.contains("hidden-"), "{joined}");
}

/// Go `TestWorktreeIncludeCancellationRemovesPartialFile`: Go instruments
/// the copy through a contextReader that stats the destination between
/// reads; the port arms [`include::copy_trigger`] instead (same firing
/// position: between chunks). Cancelling mid-copy removes the partial file
/// and reports exactly the cancellation warning.
#[tokio::test]
async fn test_worktree_include_cancellation_removes_partial_file() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore env files"]);
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, "a.env", &"x".repeat(512 * 1024), Some(0o600));
    include_file(&dir, "b.env", "later", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();
    let ctx = ctx();
    // Fire after the first 32KB chunk of a.env (Go: size > 0 on first stat).
    let _trigger = include::copy_trigger::arm("a.env", 1);

    let wt = create(
        &ctx,
        &dir,
        "cancelled",
        CreateOptions::new().with_root(&root),
    )
    .await
    .expect("create");

    assert!(ctx.is_cancelled());
    let observed = include::copy_trigger::observed();
    assert!(observed > 0, "trigger never fired");
    assert!(observed < 512 * 1024, "observed {observed}");
    assert!(wt.dir.is_dir());
    assert!(
        !wt.dir.join("a.env").exists(),
        "partial copy must be removed"
    );
    assert!(!wt.dir.join("b.env").exists());
    assert_eq!(
        wt.warnings,
        vec![".worktreeinclude: copying cancelled: context canceled".to_owned()]
    );
}

/// Go `TestIncludeWarningsTruncateUTF8`: the 512-byte cap cuts back to a
/// UTF-8 boundary. (Rust strings are UTF-8 by construction, so the Go
/// `utf8.ValidString` assertion is inherent here.)
#[tokio::test]
async fn test_include_warnings_truncate_utf8() {
    let mut warnings = include::IncludeWarnings::new();
    warnings.add("界".repeat(300));
    let result = warnings.result();
    assert_eq!(result.len(), 1);
    assert!(warnings.entries[0].len() <= include::MAX_INCLUDE_WARNING_BYTES);
}

/// Go `TestWorktreeIncludePrivateSourceAncestor`: a private source ancestor
/// forces the copied file private even when the destination root is public.
#[tokio::test]
async fn test_worktree_include_private_source_ancestor() {
    if !cfg!(unix) {
        return; // Go: t.Skip("POSIX mode bits")
    }
    let base_tmp = TempDir::new().unwrap();
    let base = base_tmp.path().to_path_buf();
    set_mode(&base, 0o755);
    let private = base.join("private");
    let public = base.join("public");
    fs::create_dir(&private).unwrap();
    fs::create_dir(&public).unwrap();
    set_mode(&private, 0o700);
    let dir = private.join("repo");
    fs::create_dir(&dir).unwrap();
    set_mode(&dir, 0o755);
    run_git(&dir, &["init"]);
    run_git(&dir, &["config", "user.name", "Test"]);
    run_git(&dir, &["config", "user.email", "test@example.com"]);
    run_git(&dir, &["config", "commit.gpgsign", "false"]);
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "base"]);
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, "secret.env", "secret", Some(0o644));
    let wt = create(
        &ctx(),
        &dir,
        "ancestor",
        CreateOptions::new().with_root(&public.to_string_lossy()),
    )
    .await
    .expect("create");

    assert_eq!(perm_of(&wt.dir.join("secret.env")) & 0o077, 0);
}

/// Go `TestWorktreeIncludeCancellationBetweenFiles`: cancelling after a
/// completed copy stops the loop before the next file — the completed copy
/// stays, the next file is never started, and only the cancellation warning
/// is reported. The port arms the trigger on the first file's completion
/// hook. Deviation: the fixture files are named `first.env`/`second.key`
/// instead of Go's `a.env`/`z.key` — the trigger store is a global rel-keyed
/// static, and the other cancellation test arms `a.env` concurrently
/// (Rust tests share a process; Go's seam is per-test).
#[tokio::test]
async fn test_worktree_include_cancellation_between_files() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "ignore env files"]);
    include_file(&dir, ".gitignore", "*.env\n*.key\n", Some(0o644));
    include_file(&dir, ".worktreeinclude", "*.env\n*.key\n", Some(0o644));
    include_file(&dir, "first.env", "first", Some(0o600));
    include_file(&dir, "second.key", "second", Some(0o600));
    let root_tmp = TempDir::new().unwrap();
    let root = root_tmp.path().to_string_lossy().into_owned();
    let ctx = ctx();
    // usize::MAX disables the between-chunk hook; only the completion hook
    // of first.env fires (Go: cancel on the third stat of the completed
    // a.env).
    let _trigger = include::copy_trigger::arm("first.env", usize::MAX);

    let wt = create(&ctx, &dir, "between", CreateOptions::new().with_root(&root))
        .await
        .expect("create");

    assert!(ctx.is_cancelled());
    assert!(
        wt.dir.join("first.env").exists(),
        "completed copy must stay"
    );
    assert!(!wt.dir.join("second.key").exists());
    assert_eq!(
        wt.warnings,
        vec![".worktreeinclude: copying cancelled: context canceled".to_owned()]
    );
}

/// Go `TestWorktreeIncludeCancelledWithoutConfig`: a pre-cancelled context
/// with no .worktreeinclude present returns no warnings at all (the missing
/// config short-circuits before the cancellation check).
#[tokio::test]
async fn test_worktree_include_cancelled_without_config() {
    let Some((_guard, dir)) = bootstrap_repo() else {
        return;
    };
    let ctx = ctx();
    ctx.cancel.cancel();
    let dest_tmp = TempDir::new().unwrap();

    let warnings = include::copy_included_files(&ctx, &dir, &dir, dest_tmp.path()).await;

    assert!(warnings.is_empty(), "{warnings:?}");
}

/// Go `TestWorktreeIncludePrivateDirectoryWithPublicAncestors`: MkdirTemp in
/// /tmp keeps the ancestors public so the in-repository 0700 directory is
/// what forces the private copy (t.TempDir's private ancestors would mask
/// the regression).
#[tokio::test]
async fn test_worktree_include_private_directory_with_public_ancestors() {
    if !cfg!(unix) {
        return; // Go: t.Skip("POSIX mode bits")
    }
    let base_tmp = tempfile::Builder::new()
        .prefix("worktree-include-public-")
        .tempdir_in("/tmp")
        .unwrap();
    let base = base_tmp.path().to_path_buf();
    set_mode(&base, 0o755);
    let dir = base.join("repo");
    fs::create_dir(&dir).unwrap();
    run_git(&dir, &["init"]);
    run_git(&dir, &["config", "user.name", "Test"]);
    run_git(&dir, &["config", "user.email", "test@example.com"]);
    run_git(&dir, &["config", "commit.gpgsign", "false"]);
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    include_file(&dir, "private/tracked", "tracked", Some(0o644));
    run_git(&dir, &["add", ".gitignore", "private/tracked"]);
    run_git(&dir, &["commit", "-m", "base"]);
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, "private/secret.env", "secret", Some(0o644));
    set_mode(&dir.join("private"), 0o700);

    let wt = create(
        &ctx(),
        &dir,
        "inside",
        CreateOptions::new().with_root(&base.to_string_lossy()),
    )
    .await
    .expect("create");

    assert_eq!(
        perm_of(&wt.dir.join("private").join("secret.env")) & 0o077,
        0
    );
}

/// Go `TestWorktreeIncludePrivateRepositoryRootWithPublicAncestors`: a 0700
/// repository root (with public ancestors, else skip) still produces a
/// private 0600 copy; the test then re-publicises the destination ancestors
/// to prove the decision came from the source side.
#[tokio::test]
async fn test_worktree_include_private_repository_root_with_public_ancestors() {
    if !cfg!(unix) {
        return; // Go: t.Skip("POSIX mode bits")
    }
    let base_tmp = tempfile::Builder::new()
        .prefix("worktree-include-root-")
        .tempdir_in("/tmp")
        .unwrap();
    let base = base_tmp.path().to_path_buf();
    set_mode(&base, 0o755);
    let dir = base.join("repo");
    fs::create_dir(&dir).unwrap();
    set_mode(&dir, 0o700);
    if !public_ancestors(&dir) {
        return; // Go: t.Skip("repository ancestors must be traversable...")
    }
    assert_eq!(perm_of(&dir), 0o700);
    run_git(&dir, &["init"]);
    run_git(&dir, &["config", "user.name", "Test"]);
    run_git(&dir, &["config", "user.email", "test@example.com"]);
    run_git(&dir, &["config", "commit.gpgsign", "false"]);
    include_file(&dir, ".gitignore", "*.env\n", Some(0o644));
    run_git(&dir, &["add", ".gitignore"]);
    run_git(&dir, &["commit", "-m", "base"]);
    include_file(&dir, ".worktreeinclude", "*.env\n", Some(0o644));
    include_file(&dir, "secret.env", "secret", Some(0o644));
    set_mode(&dir.join("secret.env"), 0o644);

    let wt = create(
        &ctx(),
        &dir,
        "private-root",
        CreateOptions::new().with_root(&base.to_string_lossy()),
    )
    .await
    .expect("create");

    assert!(wt.warnings.is_empty(), "{:?}", wt.warnings);
    set_mode(&base.join("worktrees"), 0o755);
    set_mode(&wt.dir, 0o755);
    let dest = wt.dir.join("secret.env");
    assert!(
        public_ancestors(&dest),
        "destination ancestors must be traversable by group and others"
    );
    assert_eq!(perm_of(&dest), 0o600);
    let contents = fs::read(&dest).unwrap();
    assert_eq!(contents, "secret".as_bytes());
}
