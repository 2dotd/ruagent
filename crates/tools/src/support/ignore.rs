//! Go `pkg/fsx/{agentsignore,vcs,fs}.go`: `.agentsignore` and `.gitignore`
//! matching (via the `ignore` crate's gitignore engine, standing in for
//! go-git's) plus the bounded `DirectoryTree` walk.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ::ignore::gitignore::{Gitignore, GitignoreBuilder};
use ruagent_core::context::Context;
use serde::{Deserialize, Serialize};

use super::fsx::{find_agents_ignore, read_agents_ignore_globs, AGENTS_IGNORE_FILE};

/// Absolute, `.`/`..`-free path without touching the filesystem.
pub fn lexical_abs(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `filepath.EvalSymlinks` without Windows verbatim (`\\?\`) prefixes.
pub fn eval_symlinks(p: &Path) -> std::io::Result<PathBuf> {
    dunce::canonicalize(p)
}

/// Go `resolveExisting`: resolve symlinks on the longest existing prefix.
pub fn resolve_existing(abs: &Path) -> PathBuf {
    if let Ok(r) = eval_symlinks(abs) {
        return r;
    }
    let mut dir = abs.to_path_buf();
    let mut rest = PathBuf::new();
    while let (Some(parent), Some(name)) = (dir.parent().map(Path::to_path_buf), dir.file_name().map(|n| n.to_os_string())) {
        rest = Path::new(&name).join(&rest);
        dir = parent;
        if let Ok(r) = eval_symlinks(&dir) {
            return r.join(rest);
        }
    }
    abs.to_path_buf()
}

/// Relative path of `path` under `root`, `None` when outside.
fn rel_under(root: &Path, path: &Path) -> Option<PathBuf> {
    path.strip_prefix(root).ok().map(Path::to_path_buf)
}

/// Go `AgentsIgnoreMatcher`.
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
        let root = eval_symlinks(&root).unwrap_or(root);
        Ok(Some(Self::from_lines(root, lines)))
    }

    pub fn from_lines(root: PathBuf, lines: Vec<String>) -> Self {
        let mut b = GitignoreBuilder::new(&root);
        for l in &lines {
            let _ = b.add_line(None, l);
        }
        let matcher = b.build().unwrap_or_else(|_| Gitignore::empty());
        Self {
            root,
            matcher,
            patterns: lines,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Raw lines captured at construction.
    pub fn patterns(&self) -> Vec<String> {
        self.patterns.clone()
    }

    /// Go `Match`: the file itself always matches; paths outside the root never do.
    pub fn matches(&self, path: &Path) -> bool {
        let abs = resolve_existing(&lexical_abs(path));
        let Some(rel) = rel_under(&self.root, &abs) else {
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
            .matched_path_or_any_parents(&rel, is_dir)
            .is_ignore()
    }
}

/// Go `VCSMatcher`: `.gitignore` rules of a git worktree.
pub struct VcsMatcher {
    repo_root: PathBuf,
    /// One matcher per directory holding a `.gitignore`, deepest first.
    layers: Vec<(PathBuf, Gitignore)>,
}

type Cache = Mutex<HashMap<PathBuf, Option<Arc<VcsMatcher>>>>;

fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

impl VcsMatcher {
    /// Go `NewVCSMatcher`: `None` when `base` is not a worktree root. Cached.
    pub fn new(base: &Path) -> Option<Arc<Self>> {
        let key = base.to_path_buf();
        if let Some(hit) = cache().lock().unwrap().get(&key) {
            return hit.clone();
        }
        let built = Self::build(base).map(Arc::new);
        cache().lock().unwrap().insert(key, built.clone());
        built
    }

    fn build(base: &Path) -> Option<Self> {
        if !is_git_worktree(base) {
            return None;
        }
        let root = eval_symlinks(&lexical_abs(base)).ok()?;
        let mut layers = Vec::new();
        let mut info = GitignoreBuilder::new(&root);
        if info.add(root.join(".git").join("info").join("exclude")).is_none() {
            if let Ok(g) = info.build() {
                layers.push((root.clone(), g));
            }
        }
        for entry in walkdir::WalkDir::new(&root)
            .into_iter()
            .filter_entry(|e| e.file_name() != ".git")
            .filter_map(Result::ok)
        {
            if entry.file_type().is_file() && entry.file_name() == ".gitignore" {
                let dir = entry.path().parent().unwrap().to_path_buf();
                let mut b = GitignoreBuilder::new(&dir);
                if b.add(entry.path()).is_none() {
                    if let Ok(g) = b.build() {
                        layers.push((dir, g));
                    }
                }
            }
        }
        // Deeper .gitignore files take precedence.
        layers.sort_by_key(|(d, _)| std::cmp::Reverse(d.components().count()));
        Some(Self {
            repo_root: root,
            layers,
        })
    }

    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Go `ShouldIgnore`.
    pub fn should_ignore(&self, path: &Path) -> bool {
        if path.file_name().is_some_and(|n| n == ".git") {
            return true;
        }
        let norm = path.to_string_lossy().replace('\\', "/");
        if norm.contains("/.git/") || norm.ends_with("/.git") || norm.starts_with(".git/") {
            return true;
        }
        let abs = lexical_abs(path);
        let abs = eval_symlinks(&abs).unwrap_or(abs);
        if rel_under(&self.repo_root, &abs).is_none() {
            return false;
        }
        let is_dir = abs.is_dir();
        for (dir, g) in &self.layers {
            let Some(rel) = rel_under(dir, &abs) else {
                continue;
            };
            if rel.as_os_str().is_empty() {
                continue;
            }
            let m = g.matched_path_or_any_parents(&rel, is_dir);
            if m.is_ignore() {
                return true;
            }
            if m.is_whitelist() {
                return false;
            }
        }
        false
    }
}

/// Go `isGitWorktree`: `.git` dir with HEAD, or a gitfile pointing at a dir.
pub fn is_git_worktree(dir: &Path) -> bool {
    let dot = dir.join(".git");
    let Ok(m) = std::fs::metadata(&dot) else {
        return false;
    };
    if m.is_dir() {
        return dot.join("HEAD").exists();
    }
    let Ok(content) = std::fs::read_to_string(&dot) else {
        return false;
    };
    let Some(rest) = content.strip_prefix("gitdir:") else {
        return false;
    };
    let git_dir = rest.lines().next().unwrap_or("").trim();
    if git_dir.is_empty() {
        return false;
    }
    let p = Path::new(git_dir);
    let p = if p.is_absolute() { p.to_path_buf() } else { dir.join(p) };
    p.is_dir()
}

/// Go `fsx.TreeNode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeNode {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<TreeNode>>,
}

/// Go `DirectoryTree`: depth-first, bounded by `max_items` (0 = unlimited);
/// disallowed and ignored children are skipped.
pub fn directory_tree(
    ctx: &Context,
    path: &Path,
    is_allowed: &dyn Fn(&Path) -> bool,
    should_ignore: &dyn Fn(&Path) -> bool,
    max_items: usize,
) -> Result<Option<TreeNode>, ruagent_core::Error> {
    let mut count = 0;
    tree(ctx, path, is_allowed, should_ignore, max_items, &mut count)
}

fn tree(
    ctx: &Context,
    path: &Path,
    is_allowed: &dyn Fn(&Path) -> bool,
    should_ignore: &dyn Fn(&Path) -> bool,
    max: usize,
    count: &mut usize,
) -> Result<Option<TreeNode>, ruagent_core::Error> {
    if ctx.is_cancelled() {
        return Err(ruagent_core::Error::Cancelled);
    }
    if max > 0 && *count >= max {
        return Ok(None);
    }
    let info = std::fs::metadata(path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    *count += 1;
    if !info.is_dir() {
        return Ok(Some(TreeNode {
            name,
            kind: "file".into(),
            children: None,
        }));
    }
    let mut children = Vec::new();
    if let Ok(rd) = std::fs::read_dir(path) {
        let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            if ctx.is_cancelled() {
                return Err(ruagent_core::Error::Cancelled);
            }
            let child = e.path();
            if !is_allowed(&child) || should_ignore(&child) {
                continue;
            }
            if let Ok(Some(n)) = tree(ctx, &child, is_allowed, should_ignore, max, count) {
                children.push(n);
            }
        }
    }
    Ok(Some(TreeNode {
        name,
        kind: "directory".into(),
        children: Some(children),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_ignore_matches_patterns_and_itself() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(AGENTS_IGNORE_FILE), "secret/\n*.key\n").unwrap();
        std::fs::create_dir(d.path().join("secret")).unwrap();
        std::fs::write(d.path().join("secret").join("a.txt"), "x").unwrap();
        let m = AgentsIgnoreMatcher::new(d.path()).unwrap().unwrap();
        assert!(m.matches(&d.path().join("secret")));
        assert!(m.matches(&d.path().join("secret").join("a.txt")));
        assert!(m.matches(&d.path().join("id.key")));
        assert!(m.matches(&d.path().join(AGENTS_IGNORE_FILE)));
        assert!(!m.matches(&d.path().join("ok.txt")));
        assert!(!m.matches(d.path()));
        assert_eq!(m.patterns(), ["secret/", "*.key"]);
    }

    #[test]
    fn vcs_matcher_reads_nested_gitignores() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".git")).unwrap();
        std::fs::write(d.path().join(".git").join("HEAD"), "ref: x").unwrap();
        std::fs::write(d.path().join(".gitignore"), "*.log\nbuild/\n").unwrap();
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        std::fs::write(d.path().join("sub").join(".gitignore"), "local.txt\n!keep.log\n").unwrap();
        std::fs::create_dir(d.path().join("build")).unwrap();
        // Create every queried file first, as the Go tests do: ShouldIgnore
        // only resolves symlinks for existing paths, and macOS tempdirs sit
        // under the `/var` -> `/private/var` symlink, so a missing file
        // keeps the unresolved prefix and falls outside the repo root.
        std::fs::write(d.path().join("a.log"), "").unwrap();
        std::fs::write(d.path().join("sub").join("local.txt"), "").unwrap();
        std::fs::write(d.path().join("sub").join("keep.log"), "").unwrap();
        let m = VcsMatcher::build(d.path()).unwrap();
        assert!(m.should_ignore(&d.path().join("a.log")));
        assert!(m.should_ignore(&d.path().join("build")));
        assert!(m.should_ignore(&d.path().join("sub").join("local.txt")));
        assert!(!m.should_ignore(&d.path().join("sub").join("keep.log")));
        assert!(m.should_ignore(&d.path().join(".git")));
        assert!(!m.should_ignore(&d.path().join("main.rs")));
    }

    #[test]
    fn not_a_worktree_without_head() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        assert!(!is_git_worktree(d.path()));
        let e = tempfile::tempdir().unwrap();
        std::fs::write(e.path().join(".git"), format!("gitdir: {}\n", d.path().display())).unwrap();
        assert!(is_git_worktree(e.path()));
    }

    #[test]
    fn tree_respects_limit_and_filters() {
        let d = tempfile::tempdir().unwrap();
        for f in ["a", "b", "c"] {
            std::fs::write(d.path().join(f), "").unwrap();
        }
        let ctx = Context::background();
        let t = directory_tree(&ctx, d.path(), &|_| true, &|p| p.ends_with("b"), 0).unwrap().unwrap();
        let names: Vec<_> = t.children.unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["a", "c"]);
        let t = directory_tree(&ctx, d.path(), &|_| true, &|_| false, 2).unwrap().unwrap();
        assert_eq!(t.children.unwrap().len(), 1);
    }
}
