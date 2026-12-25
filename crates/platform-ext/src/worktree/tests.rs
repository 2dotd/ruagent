//! Port of `pkg/worktree/worktree_test.go` (+ `absolute_common_dir_test.go`,
//! `fallback_key_test.go`). Skips when git is missing, like Go's
//! `bootstrapRepo` (exec.LookPath).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ruagent_core::context::Context;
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
