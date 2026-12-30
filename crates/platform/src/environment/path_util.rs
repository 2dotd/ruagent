//! The subset of docker-agent `pkg/path` that `pkg/environment` needs.
//! `ExpandHomeDir` is re-exported from `ruagent_support::path`.
//! `ValidatePathInDirectory` stays local: it returns a `PathBuf` (which
//! `env_files.rs` needs) and joins a rooted, volume-less Windows path
//! (`\x`) under the base like Go `filepath.Join`, where the support copy
//! uses `Path::join` and returns `Result<String, String>`.

use std::path::{Component, Path, PathBuf};

pub use ruagent_support::path::expand_home_dir;
use ruagent_support::paths::clean;

fn has_parent_segment(p: &str) -> bool {
    p.split(|c| c == '/' || (cfg!(windows) && c == '\\'))
        .any(|s| s == "..")
}

/// Go `filepath.Abs`.
fn abs(p: &Path) -> Result<PathBuf, String> {
    if p.is_absolute() {
        return Ok(clean(p));
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    Ok(clean(cwd.join(p)))
}

/// Go `path.ValidatePathInDirectory`.
pub fn validate_path_in_directory(p: &str, allowed_dir: &str) -> Result<PathBuf, String> {
    if p.is_empty() {
        return Err("empty path".into());
    }
    let clean_path = clean(p);
    if clean_path.as_os_str().is_empty() || clean_path == Path::new(".") {
        return Err("empty or invalid path".into());
    }
    if allowed_dir.is_empty() {
        let check = if clean_path.is_absolute() {
            p.to_string()
        } else {
            clean_path.to_string_lossy().into_owned()
        };
        if has_parent_segment(&check) {
            return Err("path contains directory traversal sequences".into());
        }
        return Ok(clean_path);
    }
    let abs_allowed =
        abs(&clean(allowed_dir)).map_err(|e| format!("invalid allowed directory: {e}"))?;
    let target = if clean_path.is_absolute() {
        clean_path
    } else {
        // Go filepath.Join appends a rooted, volume-less Windows path
        // (`\x`) to the base; Path::join would replace the base instead.
        let rel: PathBuf = clean_path
            .components()
            .filter(|c| !matches!(c, Component::RootDir | Component::Prefix(_)))
            .collect();
        abs_allowed.join(rel)
    };
    let abs_target = abs(&target).map_err(|e| format!("invalid path: {e}"))?;
    // Equivalent to filepath.Rel containing no ".." for two cleaned absolute paths.
    let inside = abs_target.starts_with(&abs_allowed)
        && !abs_target
            .strip_prefix(&abs_allowed)
            .is_ok_and(|r| r.components().any(|c| c == Component::ParentDir));
    if !inside {
        return Err(format!("path outside allowed directory: {p}"));
    }
    Ok(abs_target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A volume-qualified root, so absolute cases stay absolute on Windows
    /// (Go TestValidatePathInDirectoryWithoutAllowedDir does the same).
    fn root() -> PathBuf {
        let tmp = std::env::temp_dir();
        tmp.ancestors().last().unwrap().to_path_buf()
    }

    #[test]
    fn validate_path() {
        let a = root().join("a");
        let a_s = a.to_string_lossy().into_owned();
        assert_eq!(
            validate_path_in_directory("", &a_s).unwrap_err(),
            "empty path"
        );
        assert_eq!(
            validate_path_in_directory(".", &a_s).unwrap_err(),
            "empty or invalid path"
        );
        assert_eq!(
            validate_path_in_directory("x/y", &a_s).unwrap(),
            a.join("x").join("y")
        );
        assert_eq!(
            validate_path_in_directory("x/../y", &a_s).unwrap(),
            a.join("y")
        );
        assert_eq!(
            validate_path_in_directory("../y", &a_s).unwrap_err(),
            "path outside allowed directory: ../y"
        );
        let bc = root().join("b").join("c").to_string_lossy().into_owned();
        assert_eq!(
            validate_path_in_directory(&bc, &a_s).unwrap_err(),
            format!("path outside allowed directory: {bc}")
        );
        let abc = root().join("abc").to_string_lossy().into_owned();
        assert!(
            validate_path_in_directory(&abc, &a_s).is_err(),
            "prefix match must be component-wise"
        );
        let sep = std::path::MAIN_SEPARATOR;
        let trav = format!("{}x{sep}..{sep}y", root().display());
        assert_eq!(
            validate_path_in_directory(&trav, "").unwrap_err(),
            "path contains directory traversal sequences"
        );
        let xy = root().join("x").join("y");
        assert_eq!(
            validate_path_in_directory(&xy.to_string_lossy(), "").unwrap(),
            xy
        );
        assert_eq!(
            validate_path_in_directory("../y", "").unwrap_err(),
            "path contains directory traversal sequences"
        );
    }

    #[cfg(windows)]
    #[test]
    fn validate_path_rooted_without_volume_joins_like_go() {
        let a = root().join("a");
        assert_eq!(
            validate_path_in_directory(r"\x", &a.to_string_lossy()).unwrap(),
            a.join("x")
        );
    }
    #[test]
    fn expand_home_passthrough() {
        assert_eq!(expand_home_dir("~user/x").unwrap(), "~user/x");
        assert_eq!(expand_home_dir("/abs").unwrap(), "/abs");
    }
}
