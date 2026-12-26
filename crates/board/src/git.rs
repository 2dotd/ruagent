//! Port of `pkg/board/git.go`: worktree lifecycle and diff helpers.

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use ruagent_core::Context;
use tokio::process::Command;

/// Removes a card's git worktree and its branch. Best-effort: the worktree
/// may never have been created if the agent failed to start.
pub async fn remove_worktree(ctx: &Context, repo_path: &str, worktree_path: &str, branch: &str) {
    let _ = run_git(ctx, repo_path, &["worktree", "remove", "--force", worktree_path]).await;
    let _ = run_git(ctx, repo_path, &["branch", "-D", branch]).await;
}

/// Reports whether path is inside a git working tree. The output is
/// checked, not just the exit code: inside a bare repo or a .git dir the
/// command succeeds but prints "false".
pub async fn is_git_repo(ctx: &Context, path: &str) -> bool {
    match run_git(ctx, path, &["rev-parse", "--is-inside-work-tree"]).await {
        Ok(out) => out.trim() == "true",
        Err(_) => false,
    }
}

/// Returns the full diff of all changes in the worktree relative to the
/// merge-base with the upstream default branch. This includes committed,
/// staged, unstaged, and untracked files. It never mutates the worktree.
pub async fn worktree_diff(ctx: &Context, worktree: &str) -> Result<String> {
    // The worktree may not exist yet while the agent is still starting up
    // and docker-agent has not created it. Report no changes rather than an
    // error; any other stat failure (permissions, corrupt path) is surfaced.
    match std::fs::metadata(worktree) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => {
            return Err(anyhow::Error::new(e))
                .with_context(|| format!("stat worktree {}", worktree));
        }
        Ok(_) => {}
    }

    let base = run_git(
        ctx,
        worktree,
        &["merge-base", "HEAD", &upstream_base(ctx, worktree).await],
    )
    .await?;

    // Mark untracked files as intent-to-add so they appear in the diff — in
    // a throwaway copy of the index, so this read never mutates the
    // worktree's real index (which would surprise git status, stash, …).
    // Holding the temp dir cleans the copy up when the diff is done.
    let (index_copy, _index_tmp) = copy_index(ctx, worktree).await?;

    run_git_env(
        ctx,
        worktree,
        &[("GIT_INDEX_FILE", index_copy.to_string_lossy().into_owned())],
        &["add", "--intent-to-add", "."],
    )
    .await?;

    run_git_env(
        ctx,
        worktree,
        &[("GIT_INDEX_FILE", index_copy.to_string_lossy().into_owned())],
        &["diff", base.trim()],
    )
    .await
}

/// Copies the worktree's git index to a temporary file and returns its path
/// plus the temp dir guard (dropping it removes the copy, Go's cleanup
/// func). A missing index (fresh repository) yields an empty temporary
/// index.
pub async fn copy_index(ctx: &Context, worktree: &str) -> Result<(PathBuf, tempfile::TempDir)> {
    let out = run_git(
        ctx,
        worktree,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )
    .await?;
    let index_path = PathBuf::from(out.trim());

    let tmp = tempfile::Builder::new()
        .prefix("board-index-")
        .tempdir()
        .context("create index temp dir")?;

    let index_copy = tmp.path().join("index");
    let result = (|| -> Result<()> {
        match std::fs::File::open(&index_path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // No index yet: start from an empty one.
                ruagent_support::atomicfile::write(&index_copy, std::io::empty(), 0o600)?;
            }
            Err(e) => {
                return Err(anyhow::Error::new(e))
                    .with_context(|| format!("open index {}", index_path.display()));
            }
            Ok(mut src) => {
                ruagent_support::atomicfile::write(&index_copy, &mut src, 0o600)
                    .with_context(|| format!("write index copy {}", index_copy.display()))?;
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        // Go's cleanup removes the temp dir; dropping the guard does.
        drop(tmp);
        return Err(e).context("copy index");
    }

    Ok((index_copy, tmp))
}

/// Returns the ref worktrees branch from and diffs compare against: the
/// default branch of the repository's upstream remote, as
/// `"<remote>/<branch>"`.
///
/// Remote names are not universal: some users keep the canonical repo as
/// "origin", others name it "upstream" and point "origin" at their fork. So
/// the remote is detected rather than assumed: a remote named "upstream"
/// wins when present, otherwise "origin". The branch is read from the
/// remote's recorded HEAD; when that is not recorded, the conventional
/// default branches are probed. Repositories without a usable remote fall
/// back to the local default branch, and finally HEAD, so diffs keep
/// working in local-only repositories.
pub async fn upstream_base(ctx: &Context, dir: &str) -> String {
    let remote = upstream_remote(ctx, dir).await;
    let head_ref = format!("refs/remotes/{remote}/HEAD");
    if let Ok(out) = run_git(ctx, dir, &["symbolic-ref", "--short", &head_ref]).await {
        let r = out.trim();
        if !r.is_empty() {
            return r.to_string();
        }
    }
    for branch in ["main", "master"] {
        let r = format!("{remote}/{branch}");
        if run_git(ctx, dir, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{r}")])
            .await
            .is_ok()
        {
            return r;
        }
    }
    for branch in ["main", "master"] {
        if run_git(
            ctx,
            dir,
            &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")],
        )
        .await
        .is_ok()
        {
            return branch.to_string();
        }
    }
    "HEAD".to_string()
}

/// Returns `"upstream"` when the repository has a remote by that name,
/// otherwise `"origin"`.
pub async fn upstream_remote(ctx: &Context, dir: &str) -> String {
    match run_git(ctx, dir, &["remote"]).await {
        Err(_) => "origin".to_string(),
        Ok(out) => {
            if out.split_whitespace().any(|r| r == "upstream") {
                "upstream".to_string()
            } else {
                "origin".to_string()
            }
        }
    }
}

/// Runs `git <args...>` in dir and returns stdout, including stderr in any
/// returned error.
async fn run_git(ctx: &Context, dir: &str, args: &[&str]) -> Result<String> {
    run_git_env(ctx, dir, &[], args).await
}

/// `run_git` with an explicit environment (an empty slice inherits the
/// process environment, mirroring Go's nil `cmd.Env`).
async fn run_git_env(
    ctx: &Context,
    dir: &str,
    env: &[(&str, String)],
    args: &[&str],
) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = tokio::select! {
        r = cmd.output() => r?,
        _ = ctx.cancelled() => bail!("git cancelled"),
    };
    if !out.status.success() {
        bail!(
            "git {}: {}: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&out.stderr).trim(),
            out.status
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Creates a git repository with no remotes.
    fn new_local_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        dir
    }

    fn git(dir: &Path, args: &[&str]) {
        let mut full = vec![
            "-c".to_string(),
            "user.email=test@test".into(),
            "-c".into(),
            "user.name=test".into(),
            "-c".into(),
            "commit.gpgsign=false".into(),
        ];
        full.extend(args.iter().map(|s| s.to_string()));
        let out = std::process::Command::new("git")
            .args(&full)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn upstream_base_falls_back_to_local_branch() {
        let ctx = Context::background();
        let dir = new_local_repo();
        // Before the first commit no branch resolves: fall back to HEAD.
        assert_eq!(upstream_base(&ctx, &dir.path().to_string_lossy()).await, "HEAD");

        std::fs::write(dir.path().join("f.txt"), "hi\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-q", "-m", "initial"]);

        // No remotes: fall back to the local default branch.
        assert_eq!(
            upstream_base(&ctx, &dir.path().to_string_lossy()).await,
            "main"
        );
    }

    #[tokio::test]
    async fn worktree_diff_in_local_only_repo() {
        let ctx = Context::background();
        let dir = new_local_repo();
        let dir_str = dir.path().to_string_lossy().into_owned();
        std::fs::write(dir.path().join("f.txt"), "hi\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-q", "-m", "initial"]);

        // Untracked and modified files show up even without any remote.
        std::fs::write(dir.path().join("new.txt"), "new\n").unwrap();
        std::fs::write(dir.path().join("f.txt"), "changed\n").unwrap();

        let diff = worktree_diff(&ctx, &dir_str).await.unwrap();
        assert!(diff.contains("new.txt"), "{diff}");
        assert!(diff.contains("changed"), "{diff}");

        // A missing worktree is still reported as an empty diff.
        let missing = format!("{}/missing", dir_str);
        let diff = worktree_diff(&ctx, &missing).await.unwrap();
        assert!(diff.is_empty(), "{diff}");
    }

    #[tokio::test]
    async fn copy_index_contents() {
        let ctx = Context::background();
        let dir = new_local_repo();
        std::fs::write(dir.path().join("f.txt"), "hi\n").unwrap();
        git(dir.path(), &["add", "."]);

        let (index_copy, tmp) = copy_index(&ctx, &dir.path().to_string_lossy())
            .await
            .unwrap();

        let want = std::fs::read(dir.path().join(".git").join("index")).unwrap();
        let got = std::fs::read(&index_copy).unwrap();
        assert_eq!(want, got);

        // Unix mode bits are not enforced on Windows.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(&index_copy).unwrap();
            assert_eq!(
                meta.permissions().mode() & 0o777,
                0o600,
                "index copy must not be group- or world-readable"
            );
        }

        drop(tmp);
        assert!(!index_copy.exists());
    }

    #[tokio::test]
    async fn copy_index_missing_source() {
        let ctx = Context::background();
        // A fresh repository has no index file until the first git add.
        let dir = new_local_repo();

        let (index_copy, _tmp) = copy_index(&ctx, &dir.path().to_string_lossy())
            .await
            .unwrap();

        let got = std::fs::read(&index_copy).unwrap();
        assert!(got.is_empty());
    }

    #[tokio::test]
    async fn upstream_remote_cases() {
        let ctx = Context::background();
        let cases: [(&str, &[&str], &str); 6] = [
            ("no remotes", &[], "origin"),
            ("origin only", &["origin"], "origin"),
            ("upstream only", &["upstream"], "upstream"),
            ("upstream after origin", &["origin", "upstream"], "upstream"),
            ("upstream before other remote", &["upstream", "zebra"], "upstream"),
            ("exact name required", &["not-upstream", "upstream-other"], "origin"),
        ];
        for (name, remotes, want) in cases {
            let dir = new_local_repo();
            for remote in remotes {
                git(dir.path(), &["remote", "add", remote, "https://example.com/repo.git"]);
            }
            assert_eq!(
                upstream_remote(&ctx, &dir.path().to_string_lossy()).await,
                want,
                "{name}"
            );
        }

        // Not a repository.
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            upstream_remote(&ctx, &dir.path().to_string_lossy()).await,
            "origin"
        );
    }
}
