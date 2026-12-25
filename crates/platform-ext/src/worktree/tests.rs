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
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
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
        &["-c", "gc.auto=0", "-c", "maintenance.auto=false", "commit", "-m", "init"],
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
                let got = parse_pr_ref(input)
                    .unwrap_or_else(|e| panic!("parse_pr_ref({input:?}): {e}"));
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
    assert_eq!(base, via_alias, "symlink alias must resolve to one identity");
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
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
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

    let wt = create(&ctx(), &dir, "my-feature", CreateOptions::new().with_root(&root))
        .await
        .expect("create");

    assert_eq!(wt.name, "my-feature");
    assert_eq!(wt.branch, "worktree-my-feature");
    assert_eq!(
        wt.dir,
        clean(Path::new(root.as_str()).join("worktrees").join("my-feature"))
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
        CreateOptions::new().with_root(&root).with_base("does-not-exist"),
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

    let err = create(&ctx(), outside.path(), "", CreateOptions::new().with_root(&root))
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

    let wt = create(&ctx(), &dir, "untracked", CreateOptions::new().with_root(&root))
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

    let wt = create(&ctx(), &dir, "modified", CreateOptions::new().with_root(&root))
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

    let wt = create(&ctx(), &dir, "committed", CreateOptions::new().with_root(&root))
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
        panic!(
            "Create from a linked checkout finished while the repo lock was held: {detail}"
        );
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

    let err = create(&child, &dir, "cancelled", CreateOptions::new().with_root(&root))
        .await
        .err();
    assert!(
        matches!(err, Some(Error::Cancelled)),
        "expected context canceled, got {err:?}"
    );
}
