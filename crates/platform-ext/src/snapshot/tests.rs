//! Port of `pkg/snapshot/snapshot_test.go`. Skips when git is missing.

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

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// Go `bootstrapRepo`: a committed repo with a.txt=A, b.txt=B. Returns the
/// tempdir guard and its canonical path.
fn bootstrap_repo() -> Option<(TempDir, PathBuf)> {
    if !have_git() {
        eprintln!("git not available");
        return None;
    }
    let t = tempfile::tempdir().unwrap();
    let dir = resolve(t.path());
    run_git(&dir, &["init", "--quiet"]);
    for kv in [
        ["user.email", "test@example.com"],
        ["user.name", "Test User"],
        ["commit.gpgsign", "false"],
        ["gc.auto", "0"],
        ["maintenance.auto", "false"],
        ["core.autocrlf", "false"],
    ] {
        run_git(&dir, &["config", kv[0], kv[1]]);
    }
    fs::write(dir.join("a.txt"), "A").unwrap();
    fs::write(dir.join("b.txt"), "B").unwrap();
    run_git(&dir, &["add", "."]);
    run_git(&dir, &["commit", "--quiet", "-m", "init"]);
    Some((t, dir))
}

async fn open_repo(data: &TempDir, dir: &Path) -> Repo {
    Manager::new(data.path())
        .open(&ctx(), &dir.to_string_lossy())
        .await
        .unwrap()
}

fn wt_file(repo: &Repo, parts: &[&str]) -> String {
    let mut p = repo.worktree().to_path_buf();
    for part in parts {
        p.push(part);
    }
    p.to_string_lossy().replace('\\', "/")
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn assert_file(path: &Path, want: &str) {
    assert_eq!(fs::read_to_string(path).unwrap(), want, "{}", path.display());
}

#[tokio::test]
async fn track_patch_and_revert() {
    let Some((_t, dir)) = bootstrap_repo() else { return };
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &dir).await;
    let before = repo.track(&ctx()).await.unwrap();
    assert!(!before.is_empty());

    fs::write(dir.join("a.txt"), "modified").unwrap();
    fs::write(dir.join("new.txt"), "new").unwrap();
    fs::remove_file(dir.join("b.txt")).unwrap();

    let patch = repo.patch(&ctx(), &before).await.unwrap();
    assert_eq!(
        sorted(patch.files.clone()),
        sorted(vec![wt_file(&repo, &["a.txt"]), wt_file(&repo, &["b.txt"]), wt_file(&repo, &["new.txt"])])
    );
    repo.revert(&ctx(), &[patch]).await.unwrap();
    assert_file(&dir.join("a.txt"), "A");
    assert_file(&dir.join("b.txt"), "B");
    assert!(!dir.join("new.txt").exists());
}

#[tokio::test]
async fn gitignore_and_large_files_are_not_snapshotted() {
    let Some((_t, dir)) = bootstrap_repo() else { return };
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &dir).await;
    let before = repo.track(&ctx()).await.unwrap();

    fs::write(dir.join(".gitignore"), "*.ignored\n").unwrap();
    fs::write(dir.join("skip.ignored"), "ignored").unwrap();
    fs::write(dir.join("huge.bin"), vec![0u8; LARGE_FILE_LIMIT as usize + 1]).unwrap();

    let patch = repo.patch(&ctx(), &before).await.unwrap();
    assert!(patch.files.contains(&wt_file(&repo, &[".gitignore"])), "{:?}", patch.files);
    assert!(!patch.files.contains(&wt_file(&repo, &["skip.ignored"])));
    assert!(!patch.files.contains(&wt_file(&repo, &["huge.bin"])));

    let after = repo.track(&ctx()).await.unwrap();
    for d in repo.diff_full(&ctx(), &before, &after).await.unwrap() {
        assert_ne!(d.file, "skip.ignored");
        assert_ne!(d.file, "huge.bin");
    }
}

#[tokio::test]
async fn diff_full_reports_file_metadata() {
    let Some((_t, dir)) = bootstrap_repo() else { return };
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &dir).await;
    let before = repo.track(&ctx()).await.unwrap();

    fs::write(dir.join("a.txt"), "A\nchanged\n").unwrap();
    fs::write(dir.join("new.txt"), "new\n").unwrap();
    fs::remove_file(dir.join("b.txt")).unwrap();
    let after = repo.track(&ctx()).await.unwrap();

    let diffs = repo.diff_full(&ctx(), &before, &after).await.unwrap();
    let by = |f: &str| diffs.iter().find(|d| d.file == f).cloned().unwrap_or_default();
    assert_eq!(
        sorted(diffs.iter().map(|d| d.file.clone()).collect()),
        vec!["a.txt", "b.txt", "new.txt"]
    );
    assert_eq!(by("a.txt").status, "modified");
    assert_eq!(by("b.txt").status, "deleted");
    assert_eq!(by("new.txt").status, "added");
    assert!(by("a.txt").patch.contains("changed"));
}

#[tokio::test]
async fn invalid_hash_patch_is_empty() {
    let Some((_t, dir)) = bootstrap_repo() else { return };
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &dir).await;
    repo.track(&ctx()).await.unwrap();
    fs::write(dir.join("changed.txt"), "changed").unwrap();
    let patch = repo.patch(&ctx(), "not-a-real-hash").await.unwrap();
    assert_eq!(patch.hash, "not-a-real-hash");
    assert!(patch.files.is_empty());
}

#[tokio::test]
async fn open_outside_git_repo() {
    if !have_git() {
        return;
    }
    let (data, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = Manager::new(data.path())
        .open(&ctx(), &dir.path().to_string_lossy())
        .await;
    assert!(matches!(r, Err(Error::NotGitRepository)));
    assert!(matches!(
        Manager::new(data.path()).open(&ctx(), "").await,
        Err(Error::NotGitRepository)
    ));
}

fn add_subfolder(root: &Path) -> PathBuf {
    let sub = root.join("assistant");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("gogo.yaml"), "hello").unwrap();
    run_git(root, &["add", "."]);
    run_git(root, &["commit", "--quiet", "-m", "add subfolder"]);
    sub
}

#[tokio::test]
async fn track_patch_from_subfolder() {
    let Some((_t, root)) = bootstrap_repo() else { return };
    let sub = add_subfolder(&root);
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &sub).await;
    assert_eq!(repo.worktree(), root.as_path());

    let before = repo.track(&ctx()).await.unwrap();
    fs::write(sub.join("gogo.yaml"), "hello\nworld").unwrap();
    fs::write(sub.join("new.yaml"), "new").unwrap();

    let patch = repo.patch(&ctx(), &before).await.unwrap();
    assert_eq!(
        sorted(patch.files.clone()),
        sorted(vec![wt_file(&repo, &["assistant", "gogo.yaml"]), wt_file(&repo, &["assistant", "new.yaml"])])
    );
    let after = repo.track(&ctx()).await.unwrap();
    let diffs = repo.diff_full(&ctx(), &before, &after).await.unwrap();
    assert_eq!(
        sorted(diffs.iter().map(|d| d.file.clone()).collect()),
        vec!["assistant/gogo.yaml", "assistant/new.yaml"]
    );
    repo.revert(&ctx(), &[patch]).await.unwrap();
    assert_file(&sub.join("gogo.yaml"), "hello");
    assert!(!sub.join("new.yaml").exists());
}

#[tokio::test]
async fn subfolder_scope_ignores_sibling_changes() {
    let Some((_t, root)) = bootstrap_repo() else { return };
    let sub = add_subfolder(&root);
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &sub).await;
    let before = repo.track(&ctx()).await.unwrap();
    fs::write(sub.join("gogo.yaml"), "changed").unwrap();
    fs::write(root.join("a.txt"), "sibling change").unwrap();
    let patch = repo.patch(&ctx(), &before).await.unwrap();
    assert_eq!(patch.files, vec![wt_file(&repo, &["assistant", "gogo.yaml"])]);
}

#[tokio::test]
async fn open_canonicalizes_symlinked_directory() {
    let Some((_t, root)) = bootstrap_repo() else { return };
    let sub = add_subfolder(&root);
    let lt = tempfile::tempdir().unwrap();
    let link = lt.path().join("link");
    #[cfg(unix)]
    let ok = std::os::unix::fs::symlink(&sub, &link).is_ok();
    #[cfg(windows)]
    let ok = std::os::windows::fs::symlink_dir(&sub, &link).is_ok();
    if !ok {
        eprintln!("cannot create symlink; skipping");
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &link).await;
    assert_eq!(repo.directory(), sub.as_path());
    let before = repo.track(&ctx()).await.unwrap();
    fs::write(root.join("a.txt"), "sibling change").unwrap();
    fs::write(sub.join("new.yaml"), "new").unwrap();
    let patch = repo.patch(&ctx(), &before).await.unwrap();
    assert_eq!(patch.files, vec![wt_file(&repo, &["assistant", "new.yaml"])]);
}

#[tokio::test]
async fn cleanup_without_gitdir_is_noop_and_gc_runs() {
    let Some((_t, dir)) = bootstrap_repo() else { return };
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &dir).await;
    repo.cleanup(&ctx()).await.unwrap();
    repo.track(&ctx()).await.unwrap();
    repo.cleanup(&ctx()).await.unwrap();
    assert!(repo.git_dir().join("HEAD").exists());
}

#[tokio::test]
async fn cancelled_context_stops_git() {
    let Some((_t, dir)) = bootstrap_repo() else { return };
    let data = tempfile::tempdir().unwrap();
    let repo = open_repo(&data, &dir).await;
    let c = ctx();
    c.cancel.cancel();
    assert!(repo.track(&c).await.is_err());
}

#[test]
fn hash_path_is_stable_hex() {
    let h = hash_path(Path::new("/a/b/../b"));
    assert_eq!(h, hash_path(Path::new("/a/b")));
    assert_eq!(h.len(), 32);
}
