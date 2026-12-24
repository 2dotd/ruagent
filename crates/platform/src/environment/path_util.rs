//! The subset of docker-agent `pkg/path` that `pkg/environment` needs
//! (`ExpandHomeDir`, `ValidatePathInDirectory`).

use std::path::{Component, Path, PathBuf};

use ruagent_support::paths::{clean, user_home_dir};

fn is_home_dir_path(p: &str) -> bool {
    p == "~" || p.starts_with("~/") || (cfg!(windows) && p.starts_with("~\\"))
}

fn has_parent_segment(p: &str) -> bool {
    p.split(|c| c == '/' || (cfg!(windows) && c == '\\'))
        .any(|s| s == "..")
}

/// Go `path.ExpandHomeDir`: `~` and `~/x` only; anything else is returned unchanged.
pub fn expand_home_dir(p: &str) -> Result<String, String> {
    if !is_home_dir_path(p) {
        return Ok(p.to_string());
    }
    let home = user_home_dir().ok_or_else(|| "failed to get user home directory".to_string())?;
    if p == "~" {
        return Ok(clean(&home).to_string_lossy().into_owned());
    }
    Ok(clean(home.join(&p[2..])).to_string_lossy().into_owned())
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
        abs_allowed.join(clean_path)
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

    #[test]
    fn validate_path() {
        assert_eq!(
            validate_path_in_directory("", "/a").unwrap_err(),
            "empty path"
        );
        assert_eq!(
            validate_path_in_directory(".", "/a").unwrap_err(),
            "empty or invalid path"
        );
        assert_eq!(
            validate_path_in_directory("x/y", "/a").unwrap(),
            PathBuf::from("/a/x/y")
        );
        assert_eq!(
            validate_path_in_directory("x/../y", "/a").unwrap(),
            PathBuf::from("/a/y")
        );
        assert_eq!(
            validate_path_in_directory("../y", "/a").unwrap_err(),
            "path outside allowed directory: ../y"
        );
        assert_eq!(
            validate_path_in_directory("/b/c", "/a").unwrap_err(),
            "path outside allowed directory: /b/c"
        );
        assert!(
            validate_path_in_directory("/abc", "/a").is_err(),
            "prefix match must be component-wise"
        );
        assert_eq!(
            validate_path_in_directory("/x/../y", "").unwrap_err(),
            "path contains directory traversal sequences"
        );
        assert_eq!(
            validate_path_in_directory("/x/y", "").unwrap(),
            PathBuf::from("/x/y")
        );
        assert_eq!(
            validate_path_in_directory("../y", "").unwrap_err(),
            "path contains directory traversal sequences"
        );
    }

    #[test]
    fn expand_home_passthrough() {
        assert_eq!(expand_home_dir("~user/x").unwrap(), "~user/x");
        assert_eq!(expand_home_dir("/abs").unwrap(), "/abs");
    }
}
