//! Port of docker-agent `pkg/path/home.go` (`ExpandHomeDir`).

use std::path::PathBuf;

/// Expands a leading `~` or `~/` (and `~\` on Windows). Anything else is
/// returned unchanged; `~user` is not expanded, like Go.
pub fn expand_home_dir(path: &str) -> Result<String, String> {
    if !is_home_dir_path(path) {
        return Ok(path.to_string());
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(super::paths::home_dir)
        .ok_or_else(|| "failed to get user home directory".to_string())?;
    if path == "~" {
        return Ok(super::paths::clean(&home).display().to_string());
    }
    Ok(super::paths::clean(home.join(&path[2..]))
        .display()
        .to_string())
}

fn is_home_dir_path(path: &str) -> bool {
    path == "~" || path.starts_with("~/") || (cfg!(windows) && path.starts_with("~\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_only_home_prefix() {
        let _g = crate::test_support::lock();
        let home = tempfile::tempdir().unwrap();
        let _env = crate::test_support::EnvGuard::set("HOME", home.path().to_str().unwrap());
        let h = home.path().display().to_string();
        assert_eq!(expand_home_dir("~").unwrap(), h);
        assert_eq!(expand_home_dir("~/x/y").unwrap(), format!("{h}/x/y"));
        assert_eq!(expand_home_dir("~user/x").unwrap(), "~user/x");
        assert_eq!(expand_home_dir("/abs").unwrap(), "/abs");
        assert_eq!(expand_home_dir("").unwrap(), "");
        assert_eq!(
            expand_home_dir("~/data$literal").unwrap(),
            format!("{h}/data$literal")
        );
    }
}
