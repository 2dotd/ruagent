//! Port of docker-agent `pkg/gitroot` (`pkg/gitroot/gitroot.go`).
//!
//! Resolves a directory to the root of the git repository containing it by
//! reading `.git` metadata directly, without shelling out to the git binary.

use std::fs;
use std::io::Read;
use std::path::Path;

use crate::paths;

/// Bounds reads of `.git` pointer and commondir files. Valid ones hold a
/// single path, so anything larger is treated as malformed rather than read
/// into memory.
const MAX_POINTER_FILE_SIZE: usize = 4096;

/// Returns the top-level directory of the repository containing `dir`,
/// walking up parent directories until a `.git` entry is found. Linked
/// worktrees resolve to the main repository's root, so every worktree of one
/// repository shares the same root. Returns `""` when `dir` is empty or not
/// inside a repository.
pub fn root(dir: &str) -> String {
    if dir.is_empty() {
        return String::new();
    }
    let mut d = paths::clean(dir).to_string_lossy().into_owned();
    loop {
        let git_path = go_join(&d, ".git");
        match fs::metadata(&git_path) {
            Ok(info) if info.is_dir() => return d,
            Ok(_) => {
                // A .git file points at the real git dir (worktree or submodule).
                let r = main_repo_root(&git_path, &d);
                if !r.is_empty() {
                    return r;
                }
                // A submodule (no commondir) is its own repository.
                return d;
            }
            Err(_) => {}
        }

        let parent = go_dir(&d);
        if parent == d {
            return String::new();
        }
        d = parent;
    }
}

/// Resolves the main repository root of a linked worktree whose `.git` file
/// lives at `git_file`. Returns `""` when the gitdir cannot be parsed or has
/// no commondir file (i.e. it is not a linked worktree).
fn main_repo_root(git_file: &str, base: &str) -> String {
    let gd = parse_gitdir(git_file, base);
    if gd.is_empty() {
        return String::new();
    }
    // Linked worktrees carry a commondir file pointing at the main .git dir.
    let data = read_pointer_file(&go_join(&gd, "commondir"));
    if data.is_empty() {
        return String::new();
    }
    let mut common = data;
    if !is_abs(&common) {
        common = go_join(&gd, &common);
    }
    common = paths::clean(&common).to_string_lossy().into_owned();
    // The main repository root is the parent of its .git dir. A bare
    // repository is its own common dir (no worktree to strip).
    if path_base(&common) == ".git" {
        return go_dir(&common);
    }
    common
}

fn parse_gitdir(git_file: &str, base: &str) -> String {
    let content = read_pointer_file(git_file);
    let Some(gd) = content.strip_prefix("gitdir: ") else {
        return String::new();
    };
    if is_abs(gd) {
        gd.to_string()
    } else {
        go_join(base, gd)
    }
}

/// Reads a small metadata file and returns its trimmed content, or `""` when
/// the file is missing or suspiciously large.
fn read_pointer_file(path: &str) -> String {
    let Ok(file) = fs::File::open(path) else {
        return String::new();
    };
    let mut data = Vec::new();
    if file
        .take(MAX_POINTER_FILE_SIZE as u64 + 1)
        .read_to_end(&mut data)
        .is_err()
        || data.len() > MAX_POINTER_FILE_SIZE
    {
        return String::new();
    }
    String::from_utf8_lossy(&data).trim().to_string()
}

fn is_abs(p: &str) -> bool {
    p.starts_with('/')
}

/// Go `filepath.Join` + `Clean` semantics.
fn go_join(base: &str, name: &str) -> String {
    paths::clean(Path::new(base).join(name))
        .to_string_lossy()
        .into_owned()
}

/// Go `filepath.Dir` semantics for an already-cleaned path.
fn go_dir(d: &str) -> String {
    if d == "/" {
        return "/".to_string();
    }
    match d.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => d[..i].to_string(),
        None => ".".to_string(),
    }
}

/// Go `filepath.Base` semantics for an already-cleaned path.
fn path_base(p: &str) -> &str {
    if p == "/" {
        return "/";
    }
    p.rsplit('/').next().unwrap_or(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates a fake main repository at `dir` with a `.git` directory.
    fn new_repo(dir: &Path) {
        fs::create_dir_all(dir.join(".git")).unwrap();
    }

    /// Links a fake worktree at `dir` to the main repository at `main_dir`,
    /// mirroring the on-disk layout produced by `git worktree add`.
    fn new_worktree(dir: &Path, main_dir: &Path) {
        let base = dir.file_name().unwrap().to_string_lossy().into_owned();
        let gitdir = main_dir.join(".git").join("worktrees").join(base);
        fs::create_dir_all(&gitdir).unwrap();
        fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
    }

    #[test]
    fn test_root_main_repository() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_string_lossy().into_owned();
        new_repo(dir.path());

        assert_eq!(repo, root(&repo));
    }

    #[test]
    fn test_root_subdirectory() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_string_lossy().into_owned();
        new_repo(dir.path());
        let sub = dir.path().join("a").join("b");
        fs::create_dir_all(&sub).unwrap();

        assert_eq!(repo, root(&sub.to_string_lossy()));
    }

    #[test]
    fn test_root_linked_worktree() {
        let base = tempfile::tempdir().unwrap();
        let repo = base.path().join("repo");
        new_repo(&repo);
        let wt = base.path().join("wt");
        new_worktree(&wt, &repo);

        assert_eq!(repo.to_string_lossy(), root(&wt.to_string_lossy()));
    }

    #[test]
    fn test_root_linked_worktree_subdirectory() {
        let base = tempfile::tempdir().unwrap();
        let repo = base.path().join("repo");
        new_repo(&repo);
        let wt = base.path().join("wt");
        new_worktree(&wt, &repo);
        let sub = wt.join("pkg");
        fs::create_dir_all(&sub).unwrap();

        assert_eq!(repo.to_string_lossy(), root(&sub.to_string_lossy()));
    }

    #[test]
    fn test_root_linked_worktree_absolute_commondir() {
        let base = tempfile::tempdir().unwrap();
        let repo = base.path().join("repo");
        new_repo(&repo);
        let gitdir = repo.join(".git").join("worktrees").join("wt");
        fs::create_dir_all(&gitdir).unwrap();
        fs::write(
            gitdir.join("commondir"),
            format!("{}\n", repo.join(".git").display()),
        )
        .unwrap();
        let wt = base.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();

        assert_eq!(repo.to_string_lossy(), root(&wt.to_string_lossy()));
    }

    #[test]
    fn test_root_linked_worktree_of_bare_repository() {
        let base = tempfile::tempdir().unwrap();
        // Bare repositories are their own git dir; commondir points straight
        // at them.
        let bare = base.path().join("project.git");
        let gitdir = bare.join("worktrees").join("wt");
        fs::create_dir_all(&gitdir).unwrap();
        fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        let wt = base.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();

        assert_eq!(
            bare.to_string_lossy(),
            root(&wt.to_string_lossy()),
            "bare-repo worktrees resolve to the bare repo, not its parent"
        );
    }

    #[test]
    fn test_root_submodule_is_its_own_root() {
        let dir = tempfile::tempdir().unwrap();
        new_repo(dir.path());
        // Submodule git dirs live under .git/modules and have no commondir.
        let gitdir = dir.path().join(".git").join("modules").join("sub");
        fs::create_dir_all(&gitdir).unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();

        assert_eq!(sub.to_string_lossy(), root(&sub.to_string_lossy()));
    }

    #[test]
    fn test_root_dangling_gitdir_pointer() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".git"),
            format!("gitdir: {}\n", dir.path().join("missing").display()),
        )
        .unwrap();

        assert_eq!(
            dir.path().to_string_lossy(),
            root(&dir.path().to_string_lossy()),
            "a dangling gitdir pointer falls back to the dir itself"
        );
    }

    #[test]
    fn test_root_oversized_git_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut huge = b"gitdir: ".to_vec();
        huge.extend(std::iter::repeat_n(0u8, MAX_POINTER_FILE_SIZE));
        fs::write(dir.path().join(".git"), huge).unwrap();

        assert_eq!(
            dir.path().to_string_lossy(),
            root(&dir.path().to_string_lossy()),
            "oversized .git files are treated as malformed"
        );
    }

    #[test]
    fn test_root_unclean_input() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_string_lossy().into_owned();
        new_repo(dir.path());

        assert_eq!(repo, root(&format!("{repo}/")));
        assert_eq!(repo, root(&format!("{repo}/a/..")));
    }

    #[test]
    fn test_root_not_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(String::new(), root(&dir.path().to_string_lossy()));
    }

    #[test]
    fn test_root_empty_dir() {
        assert_eq!(String::new(), root(""));
    }

    #[test]
    fn test_root_unreadable_git_file() {
        let dir = tempfile::tempdir().unwrap();
        // A .git file with unexpected content: treated as the repo root
        // anyway, matching git's behavior of stopping the upward walk at any
        // .git entry.
        fs::write(dir.path().join(".git"), b"garbage").unwrap();

        assert_eq!(dir.path().to_string_lossy(), root(&dir.path().to_string_lossy()));
    }
}
