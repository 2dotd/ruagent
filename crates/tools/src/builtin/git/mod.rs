//! Port of `pkg/tools/builtin/git` (`git.go`, `creator.go`): read-only git
//! tools (status, log, branches, show, blame). Tool-name constants are
//! frozen API.
//!
//! Deviations (see `docs/port/tools.md`):
//! - Go reads the repository with the pure-Go `go-git` library; no git
//!   library is in this workspace, so the port drives read-only `git`
//!   plumbing commands (the convention of the board and worktree ports).
//!   A host without `git` gets an error result instead of output.
//! - Every invocation disables the repo-configurable hooks a read could
//!   otherwise run (`core.fsmonitor`, external diff, textconv, pager,
//!   optional locks), strips the `GIT_*` variables that would redirect
//!   repository discovery, and treats paths literally.
//! - `git_log`'s path filter keeps Go's rule (a commit matches when the path
//!   differs from every parent; a root commit when the path exists) by
//!   walking `--full-history` and dropping merges that are TREESAME to any
//!   parent.
//! - Error texts after `Error: ` come from git, not go-git, except the
//!   not-a-repository and unknown-revision messages, which keep Go's wording.

use std::any::{Any, TypeId};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::capabilities::Instructable;
use crate::handler::new_handler;

/// Go `ToolNameGitBlame`.
pub const TOOL_NAME_GIT_BLAME: &str = "git_blame";
/// Go `ToolNameGitBranches`.
pub const TOOL_NAME_GIT_BRANCHES: &str = "git_branches";
/// Go `ToolNameGitLog`.
pub const TOOL_NAME_GIT_LOG: &str = "git_log";
/// Go `ToolNameGitShow`.
pub const TOOL_NAME_GIT_SHOW: &str = "git_show";
/// Go `ToolNameGitStatus`.
pub const TOOL_NAME_GIT_STATUS: &str = "git_status";

const CATEGORY: &str = "git";
const DEFAULT_LOG_LIMIT: usize = 20;
pub(crate) const MAX_LOG_LIMIT: usize = 200;
pub(crate) const MAX_BLAME_LINES: usize = 400;

/// Variables that would point git at another repository or index.
const REDIRECTING_ENV: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
];

/// Go `StatusArgs`/`BranchesArgs`: no arguments.
#[derive(Debug, Default, Deserialize)]
pub struct NoArgs {}

/// Go `LogArgs`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LogArgs {
    pub limit: i64,
    pub path: String,
}

/// Go `ShowArgs`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ShowArgs {
    #[serde(rename = "ref")]
    pub reference: String,
}

/// Go `BlameArgs`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct BlameArgs {
    pub path: String,
    pub rev: String,
}

/// Go `ToolSet`.
pub struct GitToolSet {
    dir: PathBuf,
}

/// The repository root a toolset call works in (Go `open`).
struct Repo {
    top: PathBuf,
}

impl GitToolSet {
    /// Go `New`.
    pub fn new(dir: impl Into<PathBuf>) -> Arc<Self> {
        Arc::new(Self { dir: dir.into() })
    }

    /// Go `CreateToolSet`: the agent working dir, else the process's.
    pub fn create(working_dir: &str) -> std::result::Result<Arc<Self>, String> {
        if !working_dir.is_empty() {
            return Ok(Self::new(working_dir));
        }
        let wd =
            std::env::current_dir().map_err(|e| format!("determining working directory: {e}"))?;
        Ok(Self::new(wd))
    }

    /// Go `open`: discovers the repository from the configured dir (parent
    /// directories and linked worktrees included).
    async fn open(&self, ctx: &Context) -> std::result::Result<Repo, String> {
        match git(ctx, &self.dir, &["rev-parse", "--show-toplevel"]).await {
            Ok(out) => Ok(Repo {
                top: PathBuf::from(out.trim_end_matches(['\n', '\r'])),
            }),
            Err(GitError::Failed(msg)) if msg.contains("not a git repository") => Err(format!(
                "opening git repository at {}: repository does not exist",
                self.dir.display()
            )),
            Err(e) => Err(format!(
                "opening git repository at {}: {e}",
                self.dir.display()
            )),
        }
    }

    /// Go `status`.
    pub(crate) async fn status(&self, ctx: &Context) -> ToolCallResult {
        let repo = match self.open(ctx).await {
            Ok(r) => r,
            Err(e) => return err(e),
        };
        let raw = match git(
            ctx,
            &repo.top,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
            ],
        )
        .await
        {
            Ok(o) => o,
            Err(e) => return err(format!("reading status: {e}")),
        };
        let branch = match repo.head(ctx).await {
            Head::Unborn => "(no commits yet)".to_string(),
            Head::Branch(b) => b,
            Head::Detached => "(detached HEAD)".to_string(),
        };

        let mut entries: Vec<(String, String)> = raw
            .split('\0')
            .filter(|e| e.len() > 3)
            .map(|e| (e[3..].to_string(), e[..2].to_string()))
            .collect();
        let mut out = format!("On branch {branch}\n");
        if entries.is_empty() {
            out.push_str("Working tree clean.");
            return ToolCallResult::success(out);
        }
        entries.sort();
        out.push_str(&format!(
            "{} changed file(s) [XY = staged/worktree; M=modified A=added D=deleted R=renamed ?=untracked]:\n",
            entries.len()
        ));
        for (path, xy) in &entries {
            out.push_str(&format!("  {xy} {path}\n"));
        }
        ToolCallResult::success(out)
    }

    /// Go `log`: committer-time order, capped at 200, optionally filtered
    /// by a repository-relative path.
    pub(crate) async fn log(&self, ctx: &Context, a: LogArgs) -> ToolCallResult {
        let repo = match self.open(ctx).await {
            Ok(r) => r,
            Err(e) => return err(e),
        };
        if matches!(repo.head(ctx).await, Head::Unborn) {
            return ToolCallResult::success("No commits yet.");
        }
        let limit = match usize::try_from(a.limit) {
            Ok(0) | Err(_) => DEFAULT_LOG_LIMIT,
            Ok(n) => n.min(MAX_LOG_LIMIT),
        };
        let path = if a.path.is_empty() {
            None
        } else {
            Some(clean_path(&a.path))
        };

        let mut args: Vec<String> = vec![
            "log".into(),
            "--date=short".into(),
            "--format=%H%x1f%P%x1f%ad%x1f%an%x1f%B%x1e".into(),
        ];
        if path.is_some() {
            args.push("--full-history".into());
        } else {
            args.push(format!("--max-count={limit}"));
        }
        args.push("HEAD".into());
        if let Some(p) = &path {
            args.push("--".into());
            args.push(p.clone());
        }
        let raw = match git(
            ctx,
            &repo.top,
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await
        {
            Ok(o) => o,
            Err(e) => return err(format!("reading log: {e}")),
        };

        let mut out = String::new();
        let mut count = 0;
        for record in raw.split('\x1e') {
            if count >= limit {
                break;
            }
            let record = record.trim_start_matches('\n');
            let fields: Vec<&str> = record.splitn(5, '\x1f').collect();
            if fields.len() < 5 {
                continue;
            }
            let (hash, parents, date, author, message) =
                (fields[0], fields[1], fields[2], fields[3], fields[4]);
            if let Some(p) = &path {
                let parents: Vec<&str> = parents.split_whitespace().collect();
                if parents.len() > 1 {
                    match treesame_to_any(ctx, &repo.top, hash, &parents, p).await {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(e) => return err(format!("iterating log: {e}")),
                    }
                }
            }
            out.push_str(&format!(
                "{}  {date}  {author}  {}\n",
                &hash[..hash.len().min(8)],
                first_line(message)
            ));
            count += 1;
        }
        if count == 0 {
            return ToolCallResult::success("No commits found.");
        }
        ToolCallResult::success(out)
    }

    /// Go `branches`: local branches, the current one starred.
    pub(crate) async fn branches(&self, ctx: &Context) -> ToolCallResult {
        let repo = match self.open(ctx).await {
            Ok(r) => r,
            Err(e) => return err(e),
        };
        let current = match repo.head(ctx).await {
            Head::Branch(b) => b,
            _ => String::new(),
        };
        let raw = match git(
            ctx,
            &repo.top,
            &["for-each-ref", "--format=%(refname)", "refs/heads/"],
        )
        .await
        {
            Ok(o) => o,
            Err(e) => return err(format!("reading branches: {e}")),
        };
        let mut names: Vec<&str> = raw
            .lines()
            .filter_map(|l| l.strip_prefix("refs/heads/"))
            .collect();
        if names.is_empty() {
            return ToolCallResult::success("No branches.");
        }
        names.sort_unstable();
        let mut out = String::new();
        for n in names {
            let marker = if n == current { "* " } else { "  " };
            out.push_str(&format!("{marker}{n}\n"));
        }
        ToolCallResult::success(out)
    }

    /// Go `show`: metadata, message and per-file line counts (vs. the first
    /// parent).
    pub(crate) async fn show(&self, ctx: &Context, a: ShowArgs) -> ToolCallResult {
        let repo = match self.open(ctx).await {
            Ok(r) => r,
            Err(e) => return err(e),
        };
        let hash = match resolve_rev(ctx, &repo.top, &a.reference).await {
            Ok(h) => h,
            Err(e) => return err(e),
        };
        let meta = match git(
            ctx,
            &repo.top,
            &[
                "show",
                "-s",
                "--date=format:%Y-%m-%d %H:%M:%S %z",
                "--format=%H%x1f%an%x1f%ae%x1f%ad%x1f%B",
                &hash,
            ],
        )
        .await
        {
            Ok(o) => o,
            Err(e) => return err(format!("reading commit: {e}")),
        };
        let f: Vec<&str> = meta.splitn(5, '\x1f').collect();
        if f.len() < 5 {
            return err("reading commit: unexpected git output");
        }
        let mut out = format!(
            "commit {}\nAuthor: {} <{}>\nDate:   {}\n\n{}\n",
            f[0],
            f[1],
            f[2],
            f[3],
            f[4].trim_end_matches('\n')
        );
        if let Ok(stats) = git(
            ctx,
            &repo.top,
            &[
                "diff-tree",
                "-r",
                "--root",
                "--numstat",
                "-z",
                "--no-commit-id",
                "--no-renames",
                "--diff-merges=first-parent",
                &hash,
            ],
        )
        .await
        {
            let stats = parse_numstat(&stats);
            if !stats.is_empty() {
                out.push_str("\nChanged files:\n");
                for (name, add, del) in stats {
                    out.push_str(&format!("  {name} (+{add}, -{del})\n"));
                }
            }
        }
        ToolCallResult::success(out)
    }

    /// Go `blame`: authorship (author email) per line at a revision; the
    /// working tree is never read.
    pub(crate) async fn blame(&self, ctx: &Context, a: BlameArgs) -> ToolCallResult {
        if a.path.trim().is_empty() {
            return err("path is required.");
        }
        let repo = match self.open(ctx).await {
            Ok(r) => r,
            Err(e) => return err(e),
        };
        let hash = match resolve_rev(ctx, &repo.top, &a.rev).await {
            Ok(h) => h,
            Err(e) => return err(e),
        };
        let raw = match git(
            ctx,
            &repo.top,
            &[
                "blame",
                "--porcelain",
                "--no-textconv",
                &hash,
                "--",
                &a.path,
            ],
        )
        .await
        {
            Ok(o) => o,
            Err(e) => return err(format!("blaming {}: {e}", a.path)),
        };
        let lines = parse_blame(&raw);
        let mut out = String::new();
        for (i, (hash, author, text)) in lines.iter().enumerate() {
            if i >= MAX_BLAME_LINES {
                out.push_str(&format!(
                    "... ({} more lines truncated)\n",
                    lines.len() - MAX_BLAME_LINES
                ));
                break;
            }
            out.push_str(&format!(
                "{} {:<20} {:>4}| {text}\n",
                &hash[..hash.len().min(8)],
                author,
                i + 1
            ));
        }
        ToolCallResult::success(out)
    }
}

enum Head {
    Unborn,
    Branch(String),
    Detached,
}

impl Repo {
    /// Go `repo.Head()` + `IsBranch`.
    async fn head(&self, ctx: &Context) -> Head {
        if git(
            ctx,
            &self.top,
            &["rev-parse", "--verify", "--quiet", "HEAD"],
        )
        .await
        .is_err()
        {
            return Head::Unborn;
        }
        match git(ctx, &self.top, &["symbolic-ref", "--quiet", "HEAD"]).await {
            Ok(r) => match r.trim().strip_prefix("refs/heads/") {
                Some(b) => Head::Branch(b.to_string()),
                None => Head::Detached,
            },
            Err(_) => Head::Detached,
        }
    }
}

fn err(msg: impl AsRef<str>) -> ToolCallResult {
    ToolCallResult::error(format!("Error: {}", msg.as_ref()))
}

#[derive(Debug)]
enum GitError {
    Spawn(String),
    Failed(String),
    Canceled,
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::Spawn(m) | GitError::Failed(m) => f.write_str(m),
            GitError::Canceled => f.write_str("context canceled"),
        }
    }
}

/// Runs a read-only git command in `dir` and returns its stdout.
async fn git(ctx: &Context, dir: &Path, args: &[&str]) -> std::result::Result<String, GitError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.quotepath=false",
            "-c",
            "diff.external=",
            "-c",
            "color.ui=false",
            "-c",
            "log.showSignature=false",
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for v in REDIRECTING_ENV {
        cmd.env_remove(v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| GitError::Spawn(format!("running git: {e}")))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let run = async {
        let mut out = Vec::new();
        let mut errb = Vec::new();
        let (r1, r2) = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut errb));
        r1.and(r2).map_err(|e| GitError::Spawn(e.to_string()))?;
        let status = child
            .wait()
            .await
            .map_err(|e| GitError::Spawn(e.to_string()))?;
        if status.success() {
            Ok(String::from_utf8_lossy(&out).into_owned())
        } else {
            let msg = String::from_utf8_lossy(&errb).trim().to_string();
            Err(GitError::Failed(if msg.is_empty() {
                status.to_string()
            } else {
                msg
            }))
        }
    };
    tokio::select! {
        r = run => r,
        _ = ctx.cancelled() => Err(GitError::Canceled),
    }
}

/// Go `resolveRev`: an empty revision means HEAD.
async fn resolve_rev(ctx: &Context, top: &Path, rev: &str) -> std::result::Result<String, String> {
    let rev = if rev.trim().is_empty() { "HEAD" } else { rev };
    let spec = format!("{rev}^{{commit}}");
    match git(
        ctx,
        top,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ],
    )
    .await
    {
        Ok(h) => Ok(h.trim().to_string()),
        Err(_) => Err(format!("resolving revision {rev:?}: reference not found")),
    }
}

/// Go's merge rule: a merge that equals any parent at the path is not a
/// change to it.
async fn treesame_to_any(
    ctx: &Context,
    top: &Path,
    commit: &str,
    parents: &[&str],
    path: &str,
) -> std::result::Result<bool, GitError> {
    for parent in parents {
        let out = git(
            ctx,
            top,
            &[
                "diff-tree",
                "-r",
                "--name-only",
                "--no-commit-id",
                parent,
                commit,
                "--",
                path,
            ],
        )
        .await?;
        if out.trim().is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Go `path.Clean` for the repository-relative log filter.
fn clean_path(p: &str) -> String {
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|s| *s != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

/// Go `firstLine`.
fn first_line(msg: &str) -> &str {
    msg.trim().split('\n').next().unwrap_or("")
}

/// `--numstat -z` records: `add\tdel\tpath\0`; binary files count 0.
fn parse_numstat(raw: &str) -> Vec<(String, u64, u64)> {
    raw.split('\0')
        .filter_map(|rec| {
            let mut it = rec.splitn(3, '\t');
            let add = it.next()?.trim();
            let del = it.next()?;
            let name = it.next()?;
            if name.is_empty() {
                return None;
            }
            Some((
                name.to_string(),
                add.parse().unwrap_or(0),
                del.parse().unwrap_or(0),
            ))
        })
        .collect()
}

/// `git blame --porcelain`: per line `(commit, author email, text)`.
/// Commit headers appear once per commit, so authors are remembered.
fn parse_blame(raw: &str) -> Vec<(String, String, String)> {
    let mut authors: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut out = Vec::new();
    let mut current = String::new();
    for line in raw.split('\n') {
        if let Some(text) = line.strip_prefix('\t') {
            let author = authors.get(&current).cloned().unwrap_or_default();
            out.push((current.clone(), author, text.to_string()));
        } else if let Some(mail) = line.strip_prefix("author-mail ") {
            let mail = mail.trim_start_matches('<').trim_end_matches('>');
            authors.insert(current.clone(), mail.to_string());
        } else if let Some(sha) = line.split(' ').next() {
            if sha.len() >= 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                current = sha.to_string();
            }
        }
    }
    out
}

/// Go `Instructions`.
pub const INSTRUCTIONS: &str = "## Git Tool

Read-only access to the working git repository:

- git_status — current branch and changed files.
- git_log — recent commits; supports limit and path filters.
- git_branches — local branches (current marked with *).
- git_show — a commit's metadata, message, and changed files.
- git_blame — line-by-line authorship for a file.

These tools never modify the repository. To stage, commit, or checkout, use the
shell tool.";

impl Instructable for GitToolSet {
    fn instructions(&self) -> String {
        INSTRUCTIONS.into()
    }
}

fn no_args_schema() -> Value {
    json!({"additionalProperties": false, "properties": {}, "type": "object"})
}

fn log_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "limit": {"description": "Maximum number of commits to return (default 20, capped at 200)", "type": "integer"},
            "path": {"description": "Only show commits that touch this path", "type": "string"}
        },
        "type": "object"
    })
}

fn show_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "ref": {"description": "Commit hash or revision to show (default HEAD)", "type": "string"}
        },
        "type": "object"
    })
}

fn blame_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "path": {"description": "File path to blame, relative to the repository root", "type": "string"},
            "rev": {"description": "Commit or revision to blame at (default HEAD)", "type": "string"}
        },
        "required": ["path"],
        "type": "object"
    })
}

fn git_tool(
    name: &str,
    title: &str,
    description: &str,
    params: Value,
    handler: Arc<dyn ruagent_core::tools::ToolHandler>,
) -> Tool {
    Tool {
        name: name.into(),
        category: CATEGORY.into(),
        description: description.into(),
        parameters: params,
        output_schema: json!({"type": "string"}),
        handler: Some(handler),
        add_description_parameter: true,
        annotations: ToolAnnotations {
            read_only_hint: Some(true),
            title: title.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

macro_rules! bind {
    ($me:expr, $schema:expr, $ty:ty, |$t:ident, $ctx:ident, $a:ident| $body:expr) => {{
        let me = Arc::clone($me);
        new_handler($schema, move |$ctx: Context, $a: $ty| {
            let $t = Arc::clone(&me);
            async move { Ok($body) }
        })
    }};
}

#[async_trait]
impl ToolSet for GitToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let me = Arc::new(Self {
            dir: self.dir.clone(),
        });
        Ok(vec![
            git_tool(TOOL_NAME_GIT_STATUS, "Git Status",
                "Show the working tree status: current branch and changed files (staged, unstaged, untracked).",
                no_args_schema(), bind!(&me, no_args_schema(), NoArgs, |t, ctx, _a| t.status(&ctx).await)),
            git_tool(TOOL_NAME_GIT_LOG, "Git Log",
                "Show recent commit history (hash, date, author, subject). Optionally limit the count or filter by path.",
                log_schema(), bind!(&me, log_schema(), LogArgs, |t, ctx, a| t.log(&ctx, a).await)),
            git_tool(TOOL_NAME_GIT_BRANCHES, "Git Branches",
                "List local branches, marking the current one with an asterisk.",
                no_args_schema(), bind!(&me, no_args_schema(), NoArgs, |t, ctx, _a| t.branches(&ctx).await)),
            git_tool(TOOL_NAME_GIT_SHOW, "Git Show",
                "Show a commit's metadata, message, and changed files with added/deleted line counts (default HEAD).",
                show_schema(), bind!(&me, show_schema(), ShowArgs, |t, ctx, a| t.show(&ctx, a).await)),
            git_tool(TOOL_NAME_GIT_BLAME, "Git Blame",
                "Show line-by-line authorship (commit and author) for a file at a revision (default HEAD).",
                blame_schema(), bind!(&me, blame_schema(), BlameArgs, |t, ctx, a| t.blame(&ctx, a).await)),
        ])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "git_tests.rs"]
mod tests;
