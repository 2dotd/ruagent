//! Port of `pkg/snapshot`: workspace states recorded in a shadow git
//! repository under the data directory (backs /undo, /snapshots, /reset).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_support::concurrent::Map;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

#[cfg(test)]
mod tests;

const PRUNE_AFTER: &str = "7.days";
pub(crate) const LARGE_FILE_LIMIT: u64 = 2 * 1024 * 1024;

/// Go `snapshot` errors; `NotGitRepository` is Go's `ErrNotGitRepository`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a git repository")]
    NotGitRepository,
    #[error("{0}")]
    Git(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Go `Patch`: files changed since a snapshot tree hash.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Patch {
    pub hash: String,
    pub files: Vec<String>,
}

/// Go `FileDiff`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub file: String,
    pub patch: String,
    pub additions: i64,
    pub deletions: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
}

/// Go `Manager`: opens per-worktree shadow repositories.
pub struct Manager {
    data_dir: PathBuf,
    locks: Map<PathBuf, Arc<Mutex<()>>>,
}

impl Manager {
    /// Go `NewManager`; an empty `data_dir` uses `paths::get_data_dir()`.
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        let d = data_dir.as_ref();
        Manager {
            data_dir: if d.as_os_str().is_empty() {
                ruagent_support::paths::get_data_dir()
            } else {
                d.to_path_buf()
            },
            locks: Map::new(),
        }
    }

    /// Go `Open`: the shadow repository for the worktree containing `dir`.
    pub async fn open(&self, ctx: &Context, dir: &str) -> Result<Repo> {
        if dir.is_empty() {
            return Err(Error::NotGitRepository);
        }
        // Canonical like `git rev-parse --show-toplevel`, so scope() stays relative.
        let abs = resolve(&std::path::absolute(dir)?);
        let worktree = git_worktree(ctx, &abs).await?;
        let gitdir = self.data_dir.join("snapshot").join(hash_path(&worktree));
        let (lock, _) = self
            .locks
            .load_or_store(gitdir.clone(), Arc::new(Mutex::new(())));
        Ok(Repo {
            directory: abs,
            worktree,
            gitdir,
            lock,
        })
    }

    /// Go `Cleanup`.
    pub async fn cleanup(&self, ctx: &Context, dir: &str) -> Result<()> {
        self.open(ctx, dir).await?.cleanup(ctx).await
    }
}

/// Go `Repo`: a shadow git repository paired with a source worktree.
pub struct Repo {
    directory: PathBuf,
    worktree: PathBuf,
    gitdir: PathBuf,
    lock: Arc<Mutex<()>>,
}

#[derive(Default)]
struct GitOpts<'a> {
    cwd: Option<&'a Path>,
    env: &'a [(&'a str, &'a Path)],
    stdin: Option<Vec<u8>>,
}

struct GitResult {
    code: i32,
    stdout: String,
    stderr: String,
}

fn fail(what: &str, r: &GitResult) -> Error {
    Error::Git(format!("{what}: {}", r.stderr.trim()))
}

impl Repo {
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn worktree(&self) -> &Path {
        &self.worktree
    }
    pub fn git_dir(&self) -> &Path {
        &self.gitdir
    }

    fn args(&self, cmd: &[&str]) -> Vec<String> {
        let mut out = vec![
            "--git-dir".to_string(),
            self.gitdir.to_string_lossy().into_owned(),
            "--work-tree".to_string(),
            self.worktree.to_string_lossy().into_owned(),
        ];
        out.extend(cmd.iter().map(|s| s.to_string()));
        out
    }

    /// Prefix flags + repo args + command + trailing pathspecs.
    fn cmd(&self, prefix: &[&str], cmd: &[&str], tail: &[String]) -> Vec<String> {
        let mut v: Vec<String> = prefix.iter().map(|s| s.to_string()).collect();
        v.extend(self.args(cmd));
        v.extend(tail.iter().cloned());
        v
    }

    async fn git(&self, ctx: &Context, args: Vec<String>, stdin: Option<Vec<u8>>) -> Result<GitResult> {
        command(
            ctx,
            &args,
            GitOpts {
                cwd: Some(&self.worktree),
                stdin,
                ..Default::default()
            },
        )
        .await
    }

    /// Go `scope`: the agent's directory relative to the worktree root.
    fn scope(&self) -> Vec<String> {
        match self.directory.strip_prefix(&self.worktree) {
            Ok(rel) if !rel.as_os_str().is_empty() => vec![to_slash(rel)],
            _ => vec![".".into()],
        }
    }

    /// Go `Track`: stages the current state and returns its tree hash.
    pub async fn track(&self, ctx: &Context) -> Result<String> {
        let _g = self.lock.lock().await;
        self.ensure(ctx).await?;
        self.add(ctx).await?;
        let r = self.git(ctx, self.args(&["write-tree"]), None).await?;
        if r.code != 0 {
            return Err(fail("git write-tree failed", &r));
        }
        let hash = r.stdout.trim().to_string();
        tracing::debug!(hash, cwd = %self.directory.display(), gitdir = %self.gitdir.display(), "snapshot tracking");
        Ok(hash)
    }

    /// Go `Patch`: files changed between `hash` and the current state.
    pub async fn patch(&self, ctx: &Context, hash: &str) -> Result<Patch> {
        let _g = self.lock.lock().await;
        self.ensure(ctx).await?;
        self.add(ctx).await?;
        let mut tail = vec![hash.to_string(), "--".into()];
        tail.extend(self.scope());
        let r = self
            .git(ctx, self.cmd(QUOTE_ARGS, &["diff", "--cached", "--no-ext-diff", "--name-only"], &tail), None)
            .await?;
        if r.code != 0 {
            tracing::warn!(hash, exit_code = r.code, stderr = %r.stderr, "failed to get snapshot diff");
            return Ok(Patch {
                hash: hash.into(),
                files: Vec::new(),
            });
        }
        let files = lines(&r.stdout);
        let ignored = self.ignore(ctx, &files).await;
        let out = files
            .iter()
            .filter(|f| !ignored.contains(*f))
            .map(|f| to_slash(&self.worktree.join(from_slash(f))))
            .collect();
        Ok(Patch {
            hash: hash.into(),
            files: out,
        })
    }

    /// Go `Diff`: unified diff between `hash` and the current state.
    pub async fn diff(&self, ctx: &Context, hash: &str) -> Result<String> {
        let _g = self.lock.lock().await;
        self.ensure(ctx).await?;
        self.add(ctx).await?;
        let mut tail = vec![hash.to_string(), "--".into()];
        tail.extend(self.scope());
        let r = self
            .git(ctx, self.cmd(QUOTE_ARGS, &["diff", "--cached", "--no-ext-diff"], &tail), None)
            .await?;
        if r.code != 0 {
            tracing::warn!(hash, exit_code = r.code, stderr = %r.stderr, "failed to get snapshot diff");
            return Ok(String::new());
        }
        Ok(r.stdout.trim().to_string())
    }

    /// Go `Restore`: checks out every file of `hash`.
    pub async fn restore(&self, ctx: &Context, hash: &str) -> Result<()> {
        let _g = self.lock.lock().await;
        self.ensure(ctx).await?;
        let r = self.git(ctx, self.cmd(CORE_ARGS, &["read-tree", hash], &[]), None).await?;
        if r.code != 0 {
            return Err(fail(&format!("restore snapshot {hash}: git read-tree failed"), &r));
        }
        let r = self
            .git(ctx, self.cmd(CORE_ARGS, &["checkout-index", "-a", "-f"], &[]), None)
            .await?;
        if r.code != 0 {
            return Err(fail(&format!("restore snapshot {hash}: git checkout-index failed"), &r));
        }
        Ok(())
    }

    async fn revert_single(&self, ctx: &Context, op: &RevertOp) -> Result<()> {
        tracing::debug!(file = %op.file.display(), hash = %op.hash, "reverting snapshot file");
        let rel = [op.rel.clone()];
        let c = self
            .git(ctx, self.cmd(CORE_ARGS, &["checkout", &op.hash, "--"], &rel), None)
            .await?;
        if c.code == 0 {
            return Ok(());
        }
        let t = self
            .git(ctx, self.cmd(CORE_ARGS, &["ls-tree", &op.hash, "--"], &rel), None)
            .await?;
        if t.code == 0 && !t.stdout.trim().is_empty() {
            tracing::debug!(file = %op.file.display(), "snapshot file existed but checkout failed; keeping");
            return Ok(());
        }
        remove_file(&op.file)
    }

    /// Go `Revert`: restores or removes the files listed in `patches`; the
    /// first patch listing a file wins.
    pub async fn revert(&self, ctx: &Context, patches: &[Patch]) -> Result<()> {
        let _g = self.lock.lock().await;
        self.ensure(ctx).await?;
        let mut ops: Vec<RevertOp> = Vec::new();
        let mut seen = HashSet::new();
        for patch in patches {
            for file in &patch.files {
                let Ok(abs) = std::path::absolute(from_slash(file)) else {
                    continue;
                };
                if seen.contains(&abs) {
                    continue;
                }
                let Ok(rel) = abs.strip_prefix(&self.worktree) else {
                    continue;
                };
                if rel.as_os_str().is_empty() {
                    continue;
                }
                let rel = to_slash(rel);
                seen.insert(abs.clone());
                ops.push(RevertOp {
                    hash: patch.hash.clone(),
                    file: abs,
                    rel,
                });
            }
        }

        let mut i = 0;
        while i < ops.len() {
            let first = &ops[i];
            let mut j = i + 1;
            while j < ops.len()
                && j - i < 100
                && ops[j].hash == first.hash
                && !ops[i..j].iter().any(|o| clash(&o.rel, &ops[j].rel))
            {
                j += 1;
            }
            let run = &ops[i..j];
            i = j;
            if run.len() == 1 {
                self.revert_single(ctx, &run[0]).await?;
                continue;
            }
            let rels: Vec<String> = run.iter().map(|o| o.rel.clone()).collect();
            let hash = run[0].hash.as_str();
            let tree = self
                .git(ctx, self.cmd(CORE_ARGS, &["ls-tree", "--name-only", hash, "--"], &rels), None)
                .await?;
            if tree.code != 0 {
                for op in run {
                    self.revert_single(ctx, op).await?;
                }
                continue;
            }
            let have: HashSet<String> = lines(&tree.stdout).into_iter().collect();
            let checkout: Vec<String> = rels.iter().filter(|r| have.contains(*r)).cloned().collect();
            if !checkout.is_empty() {
                let c = self
                    .git(ctx, self.cmd(CORE_ARGS, &["checkout", hash, "--"], &checkout), None)
                    .await?;
                if c.code != 0 {
                    for op in run {
                        self.revert_single(ctx, op).await?;
                    }
                    continue;
                }
            }
            for op in run.iter().filter(|o| !have.contains(&o.rel)) {
                remove_file(&op.file)?;
            }
        }
        Ok(())
    }

    /// Go `Cleanup`: `git gc` for this shadow repository.
    pub async fn cleanup(&self, ctx: &Context) -> Result<()> {
        let _g = self.lock.lock().await;
        if !self.gitdir.exists() {
            return Ok(());
        }
        let prune = format!("--prune={PRUNE_AFTER}");
        let r = self.git(ctx, self.args(&["gc", &prune]), None).await?;
        if r.code != 0 {
            return Err(fail("snapshot cleanup failed", &r));
        }
        Ok(())
    }

    /// Go `DiffFull`: per-file metadata between two tree hashes.
    pub async fn diff_full(&self, ctx: &Context, from: &str, to: &str) -> Result<Vec<FileDiff>> {
        let _g = self.lock.lock().await;
        self.ensure(ctx).await?;
        let mut tail = vec![from.to_string(), to.to_string(), "--".into()];
        tail.extend(self.scope());
        let st = self
            .git(ctx, self.cmd(QUOTE_ARGS, &["diff", "--no-ext-diff", "--name-status", "--no-renames"], &tail), None)
            .await?;
        if st.code != 0 {
            return Err(fail("snapshot diff status failed", &st));
        }
        let mut status: HashMap<String, &str> = HashMap::new();
        for line in lines(&st.stdout) {
            let Some((code, file)) = line.split_once('\t') else { continue };
            if file.is_empty() {
                continue;
            }
            let s = if code.starts_with('A') {
                "added"
            } else if code.starts_with('D') {
                "deleted"
            } else {
                "modified"
            };
            status.insert(file.to_string(), s);
        }
        let ns = self
            .git(ctx, self.cmd(QUOTE_ARGS, &["diff", "--no-ext-diff", "--no-renames", "--numstat"], &tail), None)
            .await?;
        if ns.code != 0 {
            return Err(fail("snapshot diff numstat failed", &ns));
        }
        struct Row {
            file: String,
            binary: bool,
            additions: i64,
            deletions: i64,
        }
        let rows: Vec<Row> = lines(&ns.stdout)
            .iter()
            .filter_map(|l| {
                let p: Vec<&str> = l.split('\t').collect();
                (p.len() >= 3).then(|| Row {
                    file: p[2].to_string(),
                    binary: p[0] == "-" && p[1] == "-",
                    additions: p[0].parse().unwrap_or(0),
                    deletions: p[1].parse().unwrap_or(0),
                })
            })
            .collect();
        let files: Vec<String> = rows.iter().map(|r| r.file.clone()).collect();
        let ignored = self.ignore(ctx, &files).await;
        let mut out = Vec::new();
        for row in rows.iter().filter(|r| !ignored.contains(&r.file)) {
            let mut patch = String::new();
            if !row.binary {
                let p = self
                    .git(
                        ctx,
                        self.cmd(QUOTE_ARGS, &["diff", "--no-ext-diff", "--no-renames", from, to, "--"], std::slice::from_ref(&row.file)),
                        None,
                    )
                    .await?;
                if p.code == 0 {
                    patch = p.stdout;
                }
            }
            out.push(FileDiff {
                file: row.file.clone(),
                patch,
                additions: row.additions,
                deletions: row.deletions,
                status: status.get(&row.file).copied().unwrap_or_default().to_string(),
            });
        }
        Ok(out)
    }

    async fn ensure(&self, ctx: &Context) -> Result<()> {
        std::fs::create_dir_all(&self.gitdir)?;
        if self.gitdir.join("HEAD").exists() {
            return Ok(());
        }
        let r = command(
            ctx,
            &["init".to_string()],
            GitOpts {
                env: &[("GIT_DIR", &self.gitdir), ("GIT_WORK_TREE", &self.worktree)],
                ..Default::default()
            },
        )
        .await?;
        if r.code != 0 {
            return Err(fail("snapshot git init failed", &r));
        }
        let gd = self.gitdir.to_string_lossy().into_owned();
        for kv in [
            ["core.autocrlf", "false"],
            ["core.longpaths", "true"],
            ["core.symlinks", "true"],
            ["core.fsmonitor", "false"],
        ] {
            let args: Vec<String> = ["--git-dir", &gd, "config", kv[0], kv[1]].iter().map(|s| s.to_string()).collect();
            let r = command(ctx, &args, GitOpts::default()).await?;
            if r.code != 0 {
                return Err(fail("snapshot git config failed", &r));
            }
        }
        tracing::debug!(gitdir = %self.gitdir.display(), worktree = %self.worktree.display(), "initialized snapshot repository");
        Ok(())
    }

    async fn add(&self, ctx: &Context) -> Result<()> {
        self.sync_excludes(ctx, &[]).await?;
        let mut tail = vec!["--".to_string()];
        tail.extend(self.scope());
        let diff = self
            .git(ctx, self.cmd(QUOTE_ARGS, &["diff-files", "--name-only", "-z"], &tail), None)
            .await?;
        let other = self
            .git(
                ctx,
                self.cmd(QUOTE_ARGS, &["ls-files", "--others", "--exclude-standard", "-z", "--full-name"], &tail),
                None,
            )
            .await?;
        if diff.code != 0 || other.code != 0 {
            return Err(Error::Git(format!(
                "list snapshot files failed: diff={} {} other={} {}",
                diff.code,
                diff.stderr.trim(),
                other.code,
                other.stderr.trim()
            )));
        }
        let untracked = split_nul(&other.stdout);
        let mut all = split_nul(&diff.stdout);
        all.extend(untracked.iter().cloned());
        let all = unique(all);
        if all.is_empty() {
            return Ok(());
        }
        let ignored = self.ignore(ctx, &all).await;
        if !ignored.is_empty() {
            let files: Vec<String> = ignored.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
            tracing::debug!(count = files.len(), "removing gitignored files from snapshot");
            self.drop_files(ctx, &files).await?;
        }
        let allow: Vec<String> = all.into_iter().filter(|f| !ignored.contains(f)).collect();
        if allow.is_empty() {
            return Ok(());
        }
        let large: HashSet<&String> = allow
            .iter()
            .filter(|f| {
                std::fs::symlink_metadata(self.worktree.join(from_slash(f)))
                    .is_ok_and(|m| m.is_file() && m.len() > LARGE_FILE_LIMIT)
            })
            .collect();
        let block: Vec<String> = untracked.into_iter().filter(|f| large.contains(f)).collect();
        self.sync_excludes(ctx, &block).await?;
        let stage: Vec<String> = allow.iter().filter(|f| !block.contains(f)).cloned().collect();
        self.stage(ctx, &stage).await
    }

    async fn ignore(&self, ctx: &Context, files: &[String]) -> HashSet<String> {
        if files.is_empty() {
            return HashSet::new();
        }
        let wt = self.worktree.to_string_lossy().into_owned();
        let args: Vec<String> = ["-C", &wt, "-c", "core.quotepath=false", "check-ignore", "--no-index", "--stdin", "-z"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let r = command(
            ctx,
            &args,
            GitOpts {
                cwd: Some(&self.worktree),
                stdin: Some(nul_list(files)),
                ..Default::default()
            },
        )
        .await;
        match r {
            Ok(r) if r.code == 0 || r.code == 1 => split_nul(&r.stdout).into_iter().collect(),
            _ => HashSet::new(),
        }
    }

    async fn drop_files(&self, ctx: &Context, files: &[String]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let args = self.cmd(
            CFG_ARGS,
            &["rm", "--cached", "-f", "--ignore-unmatch", "--pathspec-from-file=-", "--pathspec-file-nul"],
            &[],
        );
        let r = self.git(ctx, args, Some(nul_list(files))).await?;
        if r.code != 0 {
            return Err(fail("snapshot git rm failed", &r));
        }
        Ok(())
    }

    async fn stage(&self, ctx: &Context, files: &[String]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let args = self.cmd(
            CFG_ARGS,
            &["add", "--all", "--sparse", "--pathspec-from-file=-", "--pathspec-file-nul"],
            &[],
        );
        let r = self.git(ctx, args, Some(nul_list(files))).await?;
        if r.code != 0 {
            tracing::warn!(exit_code = r.code, stderr = %r.stderr, "failed to add snapshot files");
        }
        Ok(())
    }

    async fn sync_excludes(&self, ctx: &Context, list: &[String]) -> Result<()> {
        let wt = self.worktree.to_string_lossy().into_owned();
        let args: Vec<String> = ["-C", &wt, "rev-parse", "--path-format=absolute", "--git-path", "info/exclude"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut source = String::new();
        if let Ok(r) = command(ctx, &args, GitOpts::default()).await {
            let file = r.stdout.trim();
            if r.code == 0 && !file.is_empty() {
                if let Ok(data) = std::fs::read_to_string(file) {
                    source = data.trim_end_matches(['\r', '\n']).to_string();
                }
            }
        }
        let mut parts = Vec::new();
        if !source.is_empty() {
            parts.push(source);
        }
        parts.extend(list.iter().map(|i| format!("/{}", i.replace('\\', "/"))));
        let mut text = parts.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        let target = self.gitdir.join("info").join("exclude");
        std::fs::create_dir_all(target.parent().unwrap())?;
        std::fs::write(target, text)?;
        Ok(())
    }
}

struct RevertOp {
    hash: String,
    file: PathBuf,
    rel: String,
}

const CORE_ARGS: &[&str] = &["-c", "core.longpaths=true", "-c", "core.symlinks=true"];
const CFG_ARGS: &[&str] = &["-c", "core.autocrlf=false", "-c", "core.longpaths=true", "-c", "core.symlinks=true"];
const QUOTE_ARGS: &[&str] = &[
    "-c",
    "core.autocrlf=false",
    "-c",
    "core.longpaths=true",
    "-c",
    "core.symlinks=true",
    "-c",
    "core.quotepath=false",
];

async fn command(ctx: &Context, args: &[String], opts: GitOpts<'_>) -> Result<GitResult> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if opts.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .kill_on_drop(true);
    if let Some(cwd) = opts.cwd {
        cmd.current_dir(cwd);
    }
    for (k, v) in opts.env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn()?;
    if let (Some(data), Some(mut stdin)) = (opts.stdin, child.stdin.take()) {
        tokio::spawn(async move {
            let _ = stdin.write_all(&data).await;
        });
    }
    let out = tokio::select! {
        o = child.wait_with_output() => o?,
        _ = ctx.cancelled() => return Err(Error::Git("context canceled".into())),
    };
    Ok(GitResult {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

async fn git_worktree(ctx: &Context, dir: &Path) -> Result<PathBuf> {
    let d = dir.to_string_lossy().into_owned();
    let run = |a: &'static str| {
        let args = vec!["-C".to_string(), d.clone(), "rev-parse".into(), a.into()];
        async move { command(ctx, &args, GitOpts::default()).await }
    };
    let inside = run("--is-inside-work-tree").await?;
    if inside.code != 0 || inside.stdout.trim() != "true" {
        return Err(Error::NotGitRepository);
    }
    let root = run("--show-toplevel").await?;
    if root.code != 0 {
        return Err(Error::NotGitRepository);
    }
    Ok(ruagent_support::paths::clean(from_slash(root.stdout.trim())))
}

/// Go `hashPath`: the first 16 bytes of SHA-256 of the cleaned path, hex.
pub(crate) fn hash_path(path: &Path) -> String {
    let sum = Sha256::digest(ruagent_support::paths::clean(path).to_string_lossy().as_bytes());
    hex::encode(&sum[..16])
}

/// Go `filepath.EvalSymlinks` with fallback, without Windows' `\\?\` prefix.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(p) => {
            let s = p.to_string_lossy();
            match s.strip_prefix(r"\\?\") {
                Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
                _ => p,
            }
        }
        Err(_) => path.to_path_buf(),
    }
}

fn to_slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn from_slash(s: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(s.replace('/', "\\"))
    } else {
        PathBuf::from(s)
    }
}

fn split_nul(s: &str) -> Vec<String> {
    s.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect()
}

fn lines(s: &str) -> Vec<String> {
    s.trim()
        .split('\n')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

fn unique(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|i| !i.is_empty() && seen.insert(i.clone()))
        .collect()
}

fn nul_list(items: &[String]) -> Vec<u8> {
    let mut s = items.join("\0");
    s.push('\0');
    s.into_bytes()
}

fn clash(a: &str, b: &str) -> bool {
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

fn remove_file(file: &Path) -> Result<()> {
    match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
