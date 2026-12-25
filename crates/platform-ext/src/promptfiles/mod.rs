//! Port of `pkg/promptfiles`: the search rules that resolve add_prompt_files
//! entries (AGENTS.md, CLAUDE.md, ...), shared by the runtime hook and the
//! sandbox kit builder.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use ruagent_core::context::Context;
use ruagent_support::fsx::VcsMatcher;

#[cfg(test)]
mod tests;

/// Go `InstructionGroup`.
pub const INSTRUCTION_GROUP: &str = "core/prompt-files";
/// Go `KitSubdir`: prompt files staged inside a docker-agent kit.
pub const KIT_SUBDIR: &str = "prompt_files";
/// Go `skills.KitDirEnv`.
pub const KIT_DIR_ENV: &str = "DOCKER_AGENT_KIT_DIR";
/// Go `MaxIndexEntries`.
pub const MAX_INDEX_ENTRIES: usize = 100;
/// Bounds the walk itself; it runs on every turn.
const MAX_SCAN_ENTRIES: usize = 20_000;

/// Go `Paths`: the closest match walking up from `work_dir`, then a kit
/// match (when `kit_dir` is set) or a home match. `home_dir == ""`
/// disables the home lookup.
pub fn paths(work_dir: &str, home_dir: &str, kit_dir: &str, filename: &str) -> Vec<String> {
    paths_with_error(work_dir, home_dir, kit_dir, filename).0
}

/// Go `PathsWithError`: partial matches plus non-missing discovery failures.
pub fn paths_with_error(
    work_dir: &str,
    home_dir: &str,
    kit_dir: &str,
    filename: &str,
) -> (Vec<String>, Option<String>) {
    let mut out = Vec::new();
    let (found, mut errs) = find_in_hierarchy(work_dir, filename);
    if let Some(p) = found {
        out.push(p);
    }
    let extra = if !kit_dir.is_empty() {
        Some(Path::new(kit_dir).join(KIT_SUBDIR).join(filename))
    } else if !home_dir.is_empty() {
        Some(Path::new(home_dir).join(filename))
    } else {
        None
    };
    if let Some(extra) = extra {
        let extra = extra.to_string_lossy().into_owned();
        match file_exists(Path::new(&extra)) {
            Ok(true) if !out.contains(&extra) => out.push(extra),
            Ok(_) => {}
            Err(e) => errs.push(e),
        }
    }
    let err = (!errs.is_empty()).then(|| errs.join("\n"));
    (out, err)
}

/// Go `PathsFromEnv`: kit dir from [`KIT_DIR_ENV`].
pub fn paths_from_env(work_dir: &str, home_dir: &str, filename: &str) -> Vec<String> {
    let kit = std::env::var(KIT_DIR_ENV).unwrap_or_default();
    paths(work_dir, home_dir, &kit, filename)
}

pub(crate) fn find_in_hierarchy(start: &str, filename: &str) -> (Option<String>, Vec<String>) {
    let Ok(mut dir) = std::path::absolute(start) else {
        return (None, vec![format!("resolve {start:?}")]);
    };
    let mut errs = Vec::new();
    loop {
        let path = dir.join(filename);
        match file_exists(&path) {
            Ok(true) => return (Some(path.to_string_lossy().into_owned()), errs),
            Ok(false) => {}
            Err(e) => errs.push(e),
        }
        match dir.parent() {
            Some(p) => dir = p.to_path_buf(),
            None => return (None, errs),
        }
    }
}

fn file_exists(path: &Path) -> Result<bool, String> {
    match std::fs::metadata(path) {
        Ok(m) => Ok(!m.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("stat {}: {e}", path.display())),
    }
}

fn is_file(path: &Path) -> bool {
    file_exists(path).unwrap_or(false)
}

/// Go `filepath.EvalSymlinks` with fallback; strips Windows' `\\?\` prefix
/// so resolved paths stay comparable with plain ones.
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

fn is_under(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

fn to_slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Go `Index`: lists, by path only, files named in `filenames` up to
/// `max_depth` levels below `work_dir` (1 = direct subdirectories), skipping
/// `loaded`. `""` when `max_depth <= 0` or nothing is found.
pub fn index(ctx: &Context, work_dir: &str, filenames: &[String], max_depth: i64, loaded: &[String]) -> String {
    let Ok(root) = std::path::absolute(work_dir) else {
        return String::new();
    };
    let root = resolve(&root);
    let (found, truncated) = nested(ctx, &root, filenames, max_depth, loaded);
    if found.is_empty() {
        return String::new();
    }
    let mut b = format!(
        "Prompt files found in subdirectories of {}. Their contents are NOT loaded:\n\n",
        root.display()
    );
    for path in &found {
        let rel = path.strip_prefix(&root).unwrap_or(path);
        let _ = writeln!(b, "- {}", to_slash(rel));
    }
    if truncated {
        b.push_str("\n(listing truncated; more prompt files exist below this directory)\n");
    }
    b.push_str("\nRead the ones covering the files you are about to work on. For anything under its own directory, a nested file's instructions take precedence over the instructions loaded above.");
    b
}

struct Walk<'a> {
    ctx: &'a Context,
    root: &'a Path,
    filenames: &'a [String],
    max_depth: usize,
    loaded: Vec<PathBuf>,
    ignore: Option<std::sync::Arc<VcsMatcher>>,
    scanned: usize,
    paths: Vec<PathBuf>,
    truncated: bool,
}

impl Walk<'_> {
    fn ignored(&self, p: &Path) -> bool {
        self.ignore
            .as_ref()
            .is_some_and(|m| m.should_ignore(&p.to_string_lossy()))
    }

    /// Returns false to stop the whole walk (Go `fs.SkipAll`).
    fn dir(&mut self, dir: &Path, depth: usize) -> bool {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return true;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            self.scanned += 1;
            if self.scanned > MAX_SCAN_ENTRIES || self.ctx.is_cancelled() {
                self.truncated = true;
                return false;
            }
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if name.starts_with('.') || depth >= self.max_depth || self.ignored(&path) {
                    continue;
                }
                if !self.dir(&path, depth + 1) {
                    return false;
                }
                continue;
            }
            if depth == 0 || !self.filenames.contains(&name) || self.ignored(&path) {
                continue;
            }
            let rel = to_slash(path.strip_prefix(self.root).unwrap_or(&path));
            // A control character would break out of the bullet list.
            if rel.chars().any(|c| c < ' ' || c == '\x7f') {
                tracing::debug!(path = %path.display(), "skipping prompt file with control characters in its path");
                continue;
            }
            let target = if ft.is_symlink() {
                // A symlink escaping the tree would expose an arbitrary file.
                let t = resolve(&path);
                if !is_file(&t) || !is_under(&t, self.root) {
                    continue;
                }
                t
            } else if ft.is_file() {
                path.clone()
            } else {
                continue;
            };
            if self.loaded.contains(&target) {
                continue;
            }
            if self.paths.len() == MAX_INDEX_ENTRIES {
                self.truncated = true;
                return false;
            }
            self.paths.push(path);
        }
        true
    }
}

/// Go `nested`. Directory entries at `depth` sit `depth` levels below root.
fn nested(ctx: &Context, root: &Path, filenames: &[String], max_depth: i64, loaded: &[String]) -> (Vec<PathBuf>, bool) {
    if max_depth <= 0 || filenames.is_empty() {
        return (Vec::new(), false);
    }
    let mut w = Walk {
        ctx,
        root,
        filenames,
        max_depth: usize::try_from(max_depth).unwrap_or(usize::MAX),
        loaded: loaded.iter().map(|p| resolve(Path::new(p))).collect(),
        // Best-effort .gitignore filtering when root is a worktree root.
        ignore: VcsMatcher::new(&root.to_string_lossy()).ok().flatten(),
        scanned: 0,
        paths: Vec::new(),
        truncated: false,
    };
    w.dir(root, 0);
    (w.paths, w.truncated)
}
