//! Port of `pkg/fsx` `collect.go`, `fs.go` (`DirectoryTree`,
//! `CollectFilesFromTree`), `vcs.go` and `agentsignore.go` (the
//! `.agentsignore` matcher). `WalkFiles` still lives as a subset in
//! `ruagent-tools::support::fsx`.
//!
//! Go takes a `context.Context`; here a [`CancellationToken`] is passed and a
//! cancelled token yields [`Error::Cancelled`]. Go's distinct
//! `context.DeadlineExceeded` is not modelled (callers cancel on deadline).

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf, MAIN_SEPARATOR};
use std::sync::{Arc, LazyLock, Mutex};

use globset::{GlobBuilder, GlobMatcher};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("context canceled")]
    Cancelled,
    #[error("invalid glob pattern {pattern:?}: {message}")]
    BadPattern { pattern: String, message: String },
    #[error("failed to stat {path}: {source}")]
    Stat {
        path: String,
        source: std::io::Error,
    },
    #[error("failed to read directory {path}: {source}")]
    ReadDir {
        path: String,
        source: Box<Error>,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type ShouldIgnore<'a> = Option<&'a (dyn Fn(&str) -> bool + Send + Sync)>;

fn check(cancel: &CancellationToken) -> Result<(), Error> {
    if cancel.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// Go `hasGlob`.
pub fn has_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?', '['])
}

/// Go `filepath.Clean` on an absolute path (lexical, no symlink resolution).
fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Go `normalizePath`: `filepath.Abs` + `Clean`.
pub fn normalize_path(p: &str) -> String {
    let path = Path::new(p);
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    clean(&abs).to_string_lossy().into_owned()
}

/// Compiles a doublestar-style pattern (`**` spans separators, `*` does not).
pub fn compile_glob(pattern: &str) -> Result<GlobMatcher, Error> {
    let pattern = pattern.replace('\\', "/");
    GlobBuilder::new(&pattern)
        .literal_separator(true)
        .backslash_escape(false)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| Error::BadPattern {
            pattern,
            message: e.kind().to_string(),
        })
}

/// Go `doublestar.PathMatch`.
pub fn path_match(pattern: &str, path: &str) -> Result<bool, Error> {
    Ok(compile_glob(pattern)?.is_match(path.replace('\\', "/")))
}

/// Go `doublestar.FilepathGlob`: walks from the longest literal prefix and
/// returns every file or directory matching the pattern.
fn filepath_glob(pattern: &str) -> Result<Vec<String>, Error> {
    let matcher = compile_glob(pattern)?;
    let normalized = pattern.replace('\\', "/");
    let mut base = String::new();
    for (i, comp) in normalized.split('/').enumerate() {
        if has_glob(comp) {
            break;
        }
        if i > 0 {
            base.push('/');
        }
        base.push_str(comp);
    }
    let base = if base.is_empty() { ".".to_string() } else { base };
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::from(&base)];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let s = p.to_string_lossy().replace('\\', "/");
            if matcher.is_match(&s) {
                out.push(p.to_string_lossy().into_owned());
            }
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn expand_pattern(pattern: &str) -> Result<Vec<String>, Error> {
    if !has_glob(pattern) {
        return Ok(vec![normalize_path(pattern)]);
    }
    Ok(filepath_glob(pattern)?
        .into_iter()
        .map(|m| normalize_path(&m))
        .collect())
}

/// Go `TreeNode`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TreeNode {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TreeNode>,
}

/// Go `DirectoryTree`.
pub fn directory_tree(
    cancel: &CancellationToken,
    path: &str,
    is_path_allowed: &dyn Fn(&str) -> Result<(), String>,
    should_ignore: ShouldIgnore<'_>,
    max_items: usize,
) -> Result<Option<TreeNode>, Error> {
    let mut count = 0;
    directory_tree_inner(
        cancel,
        Path::new(path),
        is_path_allowed,
        should_ignore,
        max_items,
        &mut count,
    )
}

fn directory_tree_inner(
    cancel: &CancellationToken,
    path: &Path,
    is_path_allowed: &dyn Fn(&str) -> Result<(), String>,
    should_ignore: ShouldIgnore<'_>,
    max_items: usize,
    count: &mut usize,
) -> Result<Option<TreeNode>, Error> {
    check(cancel)?;
    if max_items > 0 && *count >= max_items {
        return Ok(None);
    }
    let meta = std::fs::metadata(path)?;
    let mut node = TreeNode {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned()),
        kind: "file".into(),
        children: Vec::new(),
    };
    *count += 1;
    if meta.is_dir() {
        node.kind = "directory".into();
        let Ok(entries) = std::fs::read_dir(path) else {
            return Ok(Some(node));
        };
        // os.ReadDir returns entries sorted by name.
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            check(cancel)?;
            let child = path.join(e.file_name());
            let child_s = child.to_string_lossy();
            if is_path_allowed(&child_s).is_err() {
                continue;
            }
            if should_ignore.is_some_and(|f| f(&child_s)) {
                continue;
            }
            match directory_tree_inner(
                cancel,
                &child,
                is_path_allowed,
                should_ignore,
                max_items,
                count,
            ) {
                Ok(Some(c)) => node.children.push(c),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                _ => {}
            }
        }
    }
    Ok(Some(node))
}

/// Go `CollectFilesFromTree`.
pub fn collect_files_from_tree(node: Option<&TreeNode>, base_path: &Path, files: &mut Vec<String>) {
    let Some(node) = node else { return };
    let full = base_path.join(&node.name);
    match node.kind.as_str() {
        "file" => files.push(full.to_string_lossy().into_owned()),
        "directory" => {
            for c in &node.children {
                collect_files_from_tree(Some(c), &full, files);
            }
        }
        _ => {}
    }
}

/// Go `CollectFiles`: globs (doublestar), directories and files; missing
/// paths are skipped, results are absolute and deduplicated.
pub fn collect_files(
    cancel: &CancellationToken,
    paths: &[String],
    should_ignore: ShouldIgnore<'_>,
) -> Result<Vec<String>, Error> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    for pattern in paths {
        check(cancel)?;
        let mut expanded = expand_pattern(pattern)?;
        if expanded.is_empty() {
            expanded = vec![pattern.clone()];
        }
        for entry in expanded {
            check(cancel)?;
            let normalized = normalize_path(&entry);
            if should_ignore.is_some_and(|f| f(&normalized)) {
                continue;
            }
            let meta = match std::fs::metadata(&normalized) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(Error::Stat {
                        path: entry,
                        source: e,
                    })
                }
            };
            if meta.is_dir() {
                let tree = directory_tree(cancel, &normalized, &|_| Ok(()), should_ignore, 0)
                    .map_err(|e| match e {
                        Error::Cancelled => Error::Cancelled,
                        e => Error::ReadDir {
                            path: normalized.clone(),
                            source: Box::new(e),
                        },
                    })?;
                let mut dir_files = Vec::new();
                let parent = Path::new(&normalized)
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_default();
                collect_files_from_tree(tree.as_ref(), &parent, &mut dir_files);
                for f in dir_files {
                    check(cancel)?;
                    let abs = normalize_path(&f);
                    if seen.insert(abs.clone()) {
                        files.push(abs);
                    }
                }
                continue;
            }
            if seen.insert(normalized.clone()) {
                files.push(normalized);
            }
        }
    }
    Ok(files)
}

/// Go `Matches`: whether `path` matches any configured path or glob.
pub fn matches(path: &str, patterns: &[String]) -> Result<bool, Error> {
    if patterns.is_empty() {
        return Ok(false);
    }
    let clean_path = normalize_path(path);
    for pattern in patterns {
        if pattern.is_empty() {
            continue;
        }
        let np = normalize_path(pattern);
        if has_glob(pattern) {
            if path_match(&np, &clean_path)? {
                return Ok(true);
            }
            continue;
        }
        let meta = match std::fs::metadata(&np) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(Error::Stat {
                    path: np,
                    source: e,
                })
            }
        };
        if meta.is_dir() {
            if clean_path == np || clean_path.starts_with(&format!("{np}{MAIN_SEPARATOR}")) {
                return Ok(true);
            }
            continue;
        }
        if clean_path == np {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------
// vcs.go

/// Go `VCSMatcher`: gitignore patterns of one repository.
#[derive(Debug)]
pub struct VcsMatcher {
    repo_root: PathBuf,
    /// One matcher per `.gitignore`, shallowest first; deeper files win.
    ignores: Vec<Gitignore>,
}

#[derive(Default)]
struct Cache {
    by_root: HashMap<PathBuf, Arc<VcsMatcher>>,
    base_to_root: HashMap<String, PathBuf>,
    no_repo: HashSet<String>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

fn resolve(p: &Path) -> PathBuf {
    let abs = PathBuf::from(normalize_path(&p.to_string_lossy()));
    std::fs::canonicalize(&abs)
        .map(strip_verbatim)
        .unwrap_or(abs)
}

/// `canonicalize` on Windows returns `\\?\C:\...`; Go's EvalSymlinks does not.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => p,
    }
}

/// Go `findRepoRoot`: only `base_path` itself is checked for `.git`.
pub fn find_repo_root(base_path: &Path) -> Option<PathBuf> {
    is_git_worktree(base_path).then(|| resolve(base_path))
}

fn is_git_worktree(dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    let Ok(meta) = std::fs::metadata(&dot_git) else {
        return false;
    };
    if meta.is_dir() {
        return dot_git.join("HEAD").exists();
    }
    let Some(git_dir) = read_gitfile(&dot_git) else {
        return false;
    };
    let mut target = PathBuf::from(&git_dir);
    if !target.is_absolute() {
        target = dir.join(target);
    }
    std::fs::metadata(target).is_ok_and(|m| m.is_dir())
}

fn read_gitfile(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 4096];
    let n = f.read(&mut buf).ok()?;
    let content = String::from_utf8_lossy(&buf[..n]);
    let rest = content.strip_prefix("gitdir:")?;
    let git_dir = rest.split('\n').next().unwrap_or_default().trim().to_string();
    (!git_dir.is_empty()).then_some(git_dir)
}

/// go-git `gitignore.ReadPatterns`: `.git/info/exclude` plus every
/// `.gitignore` in the tree, skipping `.git` and ignored directories.
fn read_patterns(root: &Path) -> Result<Vec<Gitignore>, ignore::Error> {
    let mut out = Vec::new();
    let exclude = root.join(".git").join("info").join("exclude");
    if exclude.is_file() {
        let mut b = GitignoreBuilder::new(root);
        if let Some(e) = b.add(&exclude) {
            return Err(e);
        }
        out.push(b.build()?);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let gi = dir.join(".gitignore");
        if gi.is_file() {
            let mut b = GitignoreBuilder::new(&dir);
            if let Some(e) = b.add(&gi) {
                return Err(e);
            }
            out.push(b.build()?);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n != ".git"))
            .filter(|p| !matched(&out, p, true))
            .collect();
        subdirs.sort();
        subdirs.reverse();
        stack.extend(subdirs);
    }
    // Stable shallow-to-deep order so deeper patterns override.
    out.sort_by_key(|g| g.path().components().count());
    Ok(out)
}

fn matched(ignores: &[Gitignore], path: &Path, is_dir: bool) -> bool {
    let mut result = false;
    for g in ignores {
        if !path.starts_with(g.path()) {
            continue;
        }
        match g.matched_path_or_any_parents(path, is_dir) {
            Match::Ignore(_) => result = true,
            Match::Whitelist(_) => result = false,
            Match::None => {}
        }
    }
    result
}

impl VcsMatcher {
    /// Go `NewVCSMatcher`: `Ok(None)` when `base_path` is not a worktree.
    /// Results are cached per repository root.
    pub fn new(base_path: &str) -> Result<Option<Arc<VcsMatcher>>, Error> {
        {
            let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if c.no_repo.contains(base_path) {
                return Ok(None);
            }
            if let Some(m) = c.base_to_root.get(base_path).and_then(|r| c.by_root.get(r)) {
                return Ok(Some(m.clone()));
            }
        }
        let Some(root) = find_repo_root(Path::new(base_path)) else {
            tracing::debug!(directory = base_path, "No git repository found");
            CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .no_repo
                .insert(base_path.to_string());
            return Ok(None);
        };
        let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = c.by_root.get(&root).cloned() {
            c.base_to_root.insert(base_path.to_string(), root);
            return Ok(Some(m));
        }
        let ignores = read_patterns(&root).map_err(|e| {
            tracing::warn!(path = %root.display(), error = %e, "Failed to read gitignore patterns");
            Error::Io(std::io::Error::other(e.to_string()))
        })?;
        let m = Arc::new(VcsMatcher {
            repo_root: root.clone(),
            ignores,
        });
        c.by_root.insert(root.clone(), m.clone());
        c.base_to_root.insert(base_path.to_string(), root);
        Ok(Some(m))
    }

    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Go `ShouldIgnore`: `.git` entries always, then gitignore rules for
    /// paths inside the repository.
    pub fn should_ignore(&self, path: &str) -> bool {
        let p = Path::new(path);
        if p.file_name().is_some_and(|n| n == ".git") {
            return true;
        }
        let slashed = path.replace('\\', "/");
        if slashed.contains("/.git/") || slashed.ends_with("/.git") || slashed.starts_with(".git/")
        {
            return true;
        }
        let abs = resolve(p);
        let Ok(rel) = abs.strip_prefix(&self.repo_root) else {
            return false;
        };
        if rel.as_os_str().is_empty() {
            return false;
        }
        let is_dir = std::fs::metadata(p).is_ok_and(|m| m.is_dir());
        matched(&self.ignores, &self.repo_root.join(rel), is_dir)
    }
}

// ---------------------------------------------------------------------------
// agentsignore.go — `.agentsignore` protection. Go uses go-git's gitignore
// engine; here the `ignore` crate's gitignore engine stands in (same choice
// as `ruagent-tools::support::ignore`).

pub const AGENTS_IGNORE_FILE: &str = ".agentsignore";

/// Go `FindAgentsIgnore`: nearest `.agentsignore` walking up from `start_dir`.
pub fn find_agents_ignore(start_dir: &Path) -> Option<PathBuf> {
    let mut dir = std::path::absolute(start_dir).ok()?;
    loop {
        let candidate = dir.join(AGENTS_IGNORE_FILE);
        if candidate.metadata().is_ok_and(|m| !m.is_dir()) {
            return Some(candidate);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// Go `ReadAgentsIgnoreGlobs` (via `readIgnoreLines`): non-empty, non-comment
/// trimmed lines; a missing file reads empty. Lines are read as bytes so an
/// over-long line cannot fail the load (Go reads with `bufio.Reader.ReadString`).
pub fn read_agents_ignore_globs(path: &Path) -> std::io::Result<Vec<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(bytes
            .split(|b| *b == b'\n')
            .map(|line| String::from_utf8_lossy(line).trim().to_string())
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Go `resolveExisting`: resolve symlinks on the longest existing prefix.
fn resolve_existing(abs: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(abs) {
        return strip_verbatim(resolved);
    }
    let mut dir = abs.to_path_buf();
    let mut rest = PathBuf::new();
    while let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) {
        rest = Path::new(name).join(&rest);
        dir = parent.to_path_buf();
        if let Ok(resolved) = std::fs::canonicalize(&dir) {
            return strip_verbatim(resolved).join(rest);
        }
    }
    abs.to_path_buf()
}

/// Absolute, `.`/`..`-free path without touching the filesystem (Go
/// `filepath.Abs` + `Clean`).
fn lexical_abs(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    clean(&abs)
}

/// Go `AgentsIgnoreMatcher`: `.agentsignore` patterns of one directory tree.
pub struct AgentsIgnoreMatcher {
    root: PathBuf,
    matcher: Gitignore,
    patterns: Vec<String>,
}

impl AgentsIgnoreMatcher {
    /// Go `NewAgentsIgnoreMatcher`: `Ok(None)` when no file or no patterns.
    pub fn new(start_dir: &Path) -> std::io::Result<Option<Self>> {
        let Some(path) = find_agents_ignore(start_dir) else {
            return Ok(None);
        };
        let lines = read_agents_ignore_globs(&path)?;
        if lines.is_empty() {
            return Ok(None);
        }
        let root = path.parent().map(Path::to_path_buf).unwrap_or_default();
        // Go: EvalSymlinks(root), keeping the lexical form on failure.
        let root = resolve(&root);
        Ok(Some(Self::from_lines(root, lines)))
    }

    /// Build a matcher from raw lines (embedder/test hook).
    pub fn from_lines(root: PathBuf, lines: Vec<String>) -> Self {
        let mut builder = GitignoreBuilder::new(&root);
        for line in &lines {
            let _ = builder.add_line(None, line);
        }
        let matcher = builder.build().unwrap_or_else(|_| Gitignore::empty());
        Self {
            root,
            matcher,
            patterns: lines,
        }
    }

    /// Go `Root`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Go `Patterns`: a copy of the raw lines captured at construction.
    pub fn patterns(&self) -> Vec<String> {
        self.patterns.clone()
    }

    /// Go `Match`: the ignore file itself always matches; paths outside the
    /// root never do. A `None` matcher (no file or no patterns) never matches.
    pub fn matches(&self, path: &Path) -> bool {
        let abs = resolve_existing(&lexical_abs(path));
        let Ok(rel) = abs.strip_prefix(&self.root) else {
            return false;
        };
        if rel.as_os_str().is_empty() {
            return false;
        }
        if rel == Path::new(AGENTS_IGNORE_FILE) {
            return true;
        }
        let is_dir = abs.is_dir();
        self.matcher
            .matched_path_or_any_parents(rel, is_dir)
            .is_ignore()
    }
}

/// Go `NewAgentsIgnoreMatcher` as a free function (name parity with Go).
pub fn new_agents_ignore_matcher(
    start_dir: &Path,
) -> std::io::Result<Option<AgentsIgnoreMatcher>> {
    AgentsIgnoreMatcher::new(start_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn tok() -> CancellationToken {
        CancellationToken::new()
    }

    fn write(p: &Path, c: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, c).unwrap();
    }

    #[test]
    fn collect_files_with_should_ignore_filter() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path();
        for (p, c) in [
            ("src/main.go", "package main"),
            ("src/util.go", "package main"),
            ("vendor/lib.go", "package vendor"),
            ("node_modules/pkg.js", "module.exports = {}"),
            ("build/output.bin", "binary"),
        ] {
            write(&t.join(p), c);
        }
        let all = collect_files(&tok(), &[s(t)], None).unwrap();
        assert_eq!(all.len(), 5);

        let f = |p: &str| {
            let b = Path::new(p).file_name().unwrap().to_string_lossy();
            b == "vendor" || b == "node_modules"
        };
        let got = collect_files(&tok(), &[s(t)], Some(&f)).unwrap();
        assert_eq!(got.len(), 3);
        assert!(got.iter().all(|g| !g.contains("vendor") && !g.contains("node_modules")));

        let f = |p: &str| p.ends_with(".bin");
        let got = collect_files(&tok(), &[s(t)], Some(&f)).unwrap();
        assert_eq!(got.len(), 4);

        let f = |p: &str| p.contains("vendor");
        let got = collect_files(&tok(), &[s(t)], Some(&f)).unwrap();
        assert!(got.iter().all(|g| !g.contains("vendor")));
    }

    #[test]
    fn collect_files_git_directory_exclusion() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path();
        write(&t.join(".git/config"), "[core]");
        write(&t.join(".git/objects/pack/data"), "pack data");
        write(&t.join("src/main.go"), "package main");
        let got = collect_files(&tok(), &[s(t)], None).unwrap();
        assert!(got.iter().any(|f| f.contains(".git")));

        let f = |p: &str| {
            if Path::new(p).file_name().is_some_and(|n| n == ".git") {
                return true;
            }
            let n = p.replace('\\', "/");
            n.contains("/.git/") || n.ends_with("/.git") || n.starts_with(".git/")
        };
        let got = collect_files(&tok(), &[s(t)], Some(&f)).unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].contains("main.go"));
    }

    #[test]
    fn collect_files_globs_with_filter() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path();
        for p in ["pkg/a.go", "pkg/a_test.go", "pkg/sub/b.go", "pkg/sub/b_test.go"] {
            write(&t.join(p), "package pkg");
        }
        let f = |p: &str| p.ends_with("_test.go");
        let pat = s(&t.join("pkg").join("**").join("*.go"));
        let got = collect_files(&tok(), &[pat], Some(&f)).unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got.iter().all(|g| g.ends_with(".go") && !g.ends_with("_test.go")));
    }

    #[test]
    fn matches_cases() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path();
        for p in ["src/main.go", "pkg/lib.go", "pkg/sub/util.go"] {
            write(&t.join(p), "package test");
        }
        let main = s(&t.join("src").join("main.go"));
        let cases: [(&str, Vec<String>, bool); 5] = [
            ("exact file match", vec![main.clone()], true),
            ("directory match", vec![s(&t.join("src"))], true),
            ("glob match", vec![s(&t.join("**").join("*.go"))], true),
            ("no match", vec![s(&t.join("other"))], false),
            ("empty patterns", vec![], false),
        ];
        for (name, pats, want) in cases {
            assert_eq!(matches(&main, &pats).unwrap(), want, "{name}");
        }
    }

    #[test]
    fn collect_files_deduplication() {
        let d = tempfile::tempdir().unwrap();
        let f = s(&d.path().join("test.go"));
        fs::write(&f, "package test").unwrap();
        let got = collect_files(&tok(), &[f.clone(), f, s(d.path())], None).unwrap();
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn collect_files_non_existent_paths() {
        let d = tempfile::tempdir().unwrap();
        let real = s(&d.path().join("real.go"));
        fs::write(&real, "package test").unwrap();
        let got = collect_files(
            &tok(),
            &[
                real.clone(),
                s(&d.path().join("nonexistent.go")),
                s(&d.path().join("also/missing/file.go")),
            ],
            None,
        )
        .unwrap();
        assert_eq!(got, vec![normalize_path(&real)]);
    }

    #[test]
    fn collect_files_sorted_output() {
        let d = tempfile::tempdir().unwrap();
        for f in ["z.go", "a.go", "m.go"] {
            fs::write(d.path().join(f), "package test").unwrap();
        }
        let mut got = collect_files(&tok(), &[s(d.path())], None).unwrap();
        assert_eq!(got.len(), 3);
        got.sort();
        assert!(got[0].ends_with("a.go") && got[1].ends_with("m.go") && got[2].ends_with("z.go"));
    }

    #[test]
    fn collect_files_context_cancellation() {
        let d = tempfile::tempdir().unwrap();
        let c = tok();
        c.cancel();
        assert!(matches!(
            collect_files(&c, &[s(d.path())], None),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    fn directory_tree_context_cancellation() {
        let d = tempfile::tempdir().unwrap();
        let c = tok();
        c.cancel();
        assert!(matches!(
            directory_tree(&c, &s(d.path()), &|_| Ok(()), None, 0),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    fn bad_glob_is_an_error() {
        assert!(matches!(
            collect_files(&tok(), &["/tmp/[".into()], None),
            Err(Error::BadPattern { .. })
        ));
    }

    fn write_git_dir(dir: &Path) {
        write(&dir.join(".git").join("HEAD"), "ref: refs/heads/main\n");
    }

    #[test]
    fn find_repo_root_cases() {
        let d = tempfile::tempdir().unwrap();
        write_git_dir(d.path());
        assert_eq!(find_repo_root(d.path()), Some(resolve(d.path())));

        let none = tempfile::tempdir().unwrap();
        assert!(find_repo_root(none.path()).is_none(), "no repository");

        let sub = d.path().join("sub");
        fs::create_dir(&sub).unwrap();
        assert!(find_repo_root(&sub).is_none(), "no upward search");

        let empty = tempfile::tempdir().unwrap();
        fs::create_dir(empty.path().join(".git")).unwrap();
        assert!(find_repo_root(empty.path()).is_none(), "empty .git");

        let wt_git = d.path().join(".git/worktrees/wt");
        fs::create_dir_all(&wt_git).unwrap();
        let wt = tempfile::tempdir().unwrap();
        fs::write(wt.path().join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();
        assert_eq!(find_repo_root(wt.path()), Some(resolve(wt.path())), "linked worktree");

        let rel = tempfile::tempdir().unwrap();
        fs::create_dir_all(rel.path().join("actual-git")).unwrap();
        fs::write(rel.path().join(".git"), "gitdir: actual-git\n").unwrap();
        assert!(find_repo_root(rel.path()).is_some(), "relative gitdir");

        let dangling = tempfile::tempdir().unwrap();
        fs::write(dangling.path().join(".git"), "gitdir: /does/not/exist\n").unwrap();
        assert!(find_repo_root(dangling.path()).is_none(), "dangling gitfile");

        let bad = tempfile::tempdir().unwrap();
        fs::write(bad.path().join(".git"), "not a gitfile").unwrap();
        assert!(find_repo_root(bad.path()).is_none(), "malformed gitfile");

        let bare = tempfile::tempdir().unwrap();
        fs::write(bare.path().join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(find_repo_root(bare.path()).is_none(), "bare repository");
    }

    #[test]
    fn new_vcs_matcher_cases() {
        let none = tempfile::tempdir().unwrap();
        assert!(VcsMatcher::new(&s(none.path())).unwrap().is_none());

        let d = tempfile::tempdir().unwrap();
        let dir = d.path();
        write_git_dir(dir);
        fs::write(dir.join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(dir.join("ignored.txt"), "").unwrap();
        fs::write(dir.join("kept.txt"), "").unwrap();
        let m = VcsMatcher::new(&s(dir)).unwrap().unwrap();
        assert!(m.should_ignore(&s(&dir.join("ignored.txt"))));
        assert!(!m.should_ignore(&s(&dir.join("kept.txt"))));
        assert!(m.should_ignore(&s(&dir.join(".git"))));
        assert!(!m.should_ignore(&s(dir)), "the root is not itself ignored");
    }

    #[test]
    fn nested_gitignore_patterns() {
        let d = tempfile::tempdir().unwrap();
        write_git_dir(d.path());
        let sub = d.path().join("sub");
        write(&sub.join(".gitignore"), "*.log\n");
        fs::write(sub.join("debug.log"), "").unwrap();
        let m = VcsMatcher::new(&s(d.path())).unwrap().unwrap();
        assert!(m.should_ignore(&s(&sub.join("debug.log"))));
    }

    #[test]
    fn sibling_directory_is_outside_repository() {
        let parent = tempfile::tempdir().unwrap();
        let repo = parent.path().join("repo");
        fs::create_dir(&repo).unwrap();
        write_git_dir(&repo);
        fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        fs::write(repo.join("app.log"), "").unwrap();
        let sibling = parent.path().join("repo-sibling");
        write(&sibling.join("app.log"), "");
        let other = parent.path().join("other");
        write(&other.join("app.log"), "");
        let m = VcsMatcher::new(&s(&repo)).unwrap().unwrap();
        assert!(m.should_ignore(&s(&repo.join("app.log"))));
        assert!(!m.should_ignore(&s(&sibling.join("app.log"))));
        assert!(!m.should_ignore(&s(&other.join("app.log"))));
    }
}

#[cfg(test)]
mod agentsignore_tests {
    // Go `pkg/fsx/agentsignore_test.go`.

    use super::*;
    use std::fs;

    fn write_agents_ignore(dir: &Path, body: &str) {
        fs::write(dir.join(AGENTS_IGNORE_FILE), body).unwrap();
    }

    // TestAgentsIgnoreAbsentIsNilAndInert. Go's nil-receiver Match/Root are
    // inert; in Rust a `None` matcher carries no methods (never matches).
    #[test]
    fn agents_ignore_absent_is_nil_and_inert() {
        let d = tempfile::tempdir().unwrap();
        let m = AgentsIgnoreMatcher::new(d.path()).unwrap();
        assert!(m.is_none());
    }

    // TestAgentsIgnoreWorksWithoutGitRepo
    #[test]
    fn agents_ignore_works_without_git_repo() {
        let d = tempfile::tempdir().unwrap();
        write_agents_ignore(d.path(), "secrets.env\n");
        let m = AgentsIgnoreMatcher::new(d.path()).unwrap();
        assert!(m.is_some(), "a .agentsignore must work outside a git repository");
        assert!(m.unwrap().matches(&d.path().join("secrets.env")));
    }

    // TestAgentsIgnoreGitignoreSyntax
    #[test]
    fn agents_ignore_gitignore_syntax() {
        let d = tempfile::tempdir().unwrap();
        write_agents_ignore(
            d.path(),
            "\n# comment, ignored\nsecrets.env\n*.key\nbuild/\ndocs/**/*.draft.md\n!keep.key\n",
        );
        fs::create_dir_all(d.path().join("build").join("out")).unwrap();
        fs::create_dir_all(d.path().join("sub")).unwrap();
        fs::create_dir_all(d.path().join("docs").join("a")).unwrap();

        let m = AgentsIgnoreMatcher::new(d.path()).unwrap().unwrap();
        let cases: [(&str, bool, &str); 9] = [
            ("secrets.env", true, "exact name"),
            ("sub/secrets.env", true, "bare name matches at any depth"),
            ("id.key", true, "glob"),
            ("keep.key", false, "negation re-includes"),
            ("build", true, "directory itself"),
            ("build/out", true, "inside an ignored directory"),
            ("docs/a/spec.draft.md", true, "double-star glob"),
            ("docs/a/spec.md", false, "not matched"),
            ("README.md", false, "unrelated file"),
        ];
        for (path, want, why) in cases {
            assert_eq!(m.matches(&d.path().join(path)), want, "{path} ({why})");
        }
    }

    // TestAgentsIgnoreHidesItself
    #[test]
    fn agents_ignore_hides_itself() {
        let d = tempfile::tempdir().unwrap();
        write_agents_ignore(d.path(), "secrets.env\n");
        let m = AgentsIgnoreMatcher::new(d.path()).unwrap().unwrap();
        assert!(m.matches(&d.path().join(AGENTS_IGNORE_FILE)));
    }

    // TestAgentsIgnoreFoundFromSubdirectory
    #[test]
    fn agents_ignore_found_from_subdirectory() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("a").join("b");
        fs::create_dir_all(&sub).unwrap();
        write_agents_ignore(root.path(), "secrets.env\n");

        let m = AgentsIgnoreMatcher::new(&sub).unwrap();
        assert!(m.is_some());
        assert!(
            m.unwrap().matches(&root.path().join("secrets.env")),
            "patterns anchor to the file's directory, not the start directory"
        );
    }

    // TestAgentsIgnoreDoesNotMatchOutsideItsTree
    #[test]
    fn agents_ignore_does_not_match_outside_its_tree() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        write_agents_ignore(root.path(), "secrets.env\n");

        let m = AgentsIgnoreMatcher::new(root.path()).unwrap().unwrap();
        assert!(!m.matches(&other.path().join("secrets.env")));
    }

    // TestAgentsIgnoreResolvesSymlinks
    #[test]
    fn agents_ignore_resolves_symlinks() {
        let d = tempfile::tempdir().unwrap();
        write_agents_ignore(d.path(), "secrets.env\n");
        fs::write(d.path().join("secrets.env"), "k=v").unwrap();

        let link = d.path().join("alias.txt");
        #[cfg(unix)]
        let link_result = std::os::unix::fs::symlink(d.path().join("secrets.env"), &link);
        #[cfg(not(unix))]
        let link_result = std::io::Result::Ok(());
        if link_result.is_err() {
            eprintln!("symlinks unavailable, skipping");
            return;
        }

        let m = AgentsIgnoreMatcher::new(d.path()).unwrap().unwrap();
        assert!(m.matches(&link), "a symlink to an ignored file must stay ignored");
    }

    // TestAgentsIgnoreEmptyYieldsNoMatcher
    #[test]
    fn agents_ignore_empty_yields_no_matcher() {
        let d = tempfile::tempdir().unwrap();
        write_agents_ignore(d.path(), "# just a comment\n\n   \n");
        let m = AgentsIgnoreMatcher::new(d.path()).unwrap();
        assert!(m.is_none());
    }

    // TestReadAgentsIgnoreGlobs
    #[test]
    fn read_agents_ignore_globs_cases() {
        let d = tempfile::tempdir().unwrap();
        write_agents_ignore(d.path(), "# comment\n\nsecrets.env\n  *.key  \n!keep.key\n");

        let globs = read_agents_ignore_globs(&d.path().join(AGENTS_IGNORE_FILE)).unwrap();
        assert_eq!(
            globs,
            ["secrets.env", "*.key", "!keep.key"],
            "comments and blanks are dropped, order and negation preserved"
        );
    }

    // TestReadAgentsIgnoreGlobsLongLine. Go additionally asserts the compiled
    // go-git pattern count; the `ignore` crate exposes no per-line patterns,
    // so only the lines half is ported (matcher construction covers the rest).
    #[test]
    fn read_agents_ignore_globs_long_line() {
        let d = tempfile::tempdir().unwrap();
        let long = "x".repeat(100_000);
        write_agents_ignore(d.path(), &format!("{long}\n# comment\n\n*.log\n"));

        let globs = read_agents_ignore_globs(&d.path().join(AGENTS_IGNORE_FILE)).unwrap();
        assert_eq!(
            globs,
            [long.as_str(), "*.log"],
            "an over-long line must not fail the whole load"
        );
    }

    // TestAgentsIgnoreMatcherPatternsReturnsClone
    #[test]
    fn agents_ignore_matcher_patterns_returns_clone() {
        let d = tempfile::tempdir().unwrap();
        write_agents_ignore(d.path(), "# comment\nsecrets.env\n!public.key\n");
        let m = AgentsIgnoreMatcher::new(d.path()).unwrap().unwrap();

        let mut got = m.patterns();
        assert_eq!(got, ["secrets.env", "!public.key"]);
        got[0] = "mutated".to_string();
        assert_eq!(m.patterns(), ["secrets.env", "!public.key"], "patterns() returns a copy");
    }

    // TestAgentsIgnoreMatcherRoot (Go `Root`).
    #[test]
    fn agents_ignore_matcher_root() {
        let d = tempfile::tempdir().unwrap();
        write_agents_ignore(d.path(), "secrets.env\n");
        let m = AgentsIgnoreMatcher::new(d.path()).unwrap().unwrap();
        // Go EvalSymlinks the file's directory; macOS tempdirs live under the
        // /var -> /private/var symlink, so compare against the resolved form.
        assert_eq!(m.root(), resolve(d.path()));
    }
}
