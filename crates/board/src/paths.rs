//! Port of `pkg/board/paths.go`.
//!
//! The board's project list and card state live in files shared across
//! environments with different home directories — e.g. a host and a docker
//! sandbox that mirrors the host's home-relative mounts (~/src, ~/.cagent).
//! Paths under home are therefore persisted as `~/…` and expanded against
//! the current home on load, so the same state works in both.

use ruagent_support::paths;

/// Replaces a current-home prefix with `~`, using forward slashes so the
/// stored form is platform-neutral.
pub(crate) fn contract_home(path: &str) -> String {
    let home = paths::get_home_dir();
    if home.as_os_str().is_empty() || path.is_empty() {
        return path.to_string();
    }
    let p = std::path::Path::new(path);
    if p == home.as_os_str() {
        return "~".to_string();
    }
    // CutPrefix(path, home+separator): the home must end at a component
    // boundary, so a sibling like "<home>-other" keeps its prefix.
    match p.strip_prefix(&home) {
        Ok(rel) => {
            // filepath.ToSlash
            format!("~/{}", rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
        }
        Err(_) => path.to_string(),
    }
}

/// Resolves a leading `~` against the current home directory. Other paths —
/// and `~` paths when the home cannot be determined — are returned
/// unchanged, so a failed lookup can never turn a stored path into a
/// relative one (which a later save would persist, corrupting the shared
/// state).
pub(crate) fn expand_home(path: &str) -> String {
    if path == "~" || path.starts_with("~/") {
        let home = paths::get_home_dir();
        if home.as_os_str().is_empty() {
            return path.to_string();
        }
        let rest = path[1..].trim_start_matches('/');
        // filepath.Join cleans the result.
        paths::clean(home.join(rest))
            .to_string_lossy()
            .into_owned()
    } else {
        path.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{lock, EnvGuard};

    #[tokio::test]
    async fn contract_home_cases() {
        let _g = lock().await;
        let home = paths::get_home_dir();
        let home = home.to_string_lossy().into_owned();

        assert_eq!(contract_home(&format!("{home}/src/repo")), "~/src/repo");
        assert_eq!(contract_home(&home), "~");
        assert_eq!(contract_home(""), "");
        // A path outside home is stored as-is.
        assert_eq!(contract_home("/opt/repo"), "/opt/repo");
        // A sibling of home must not lose its prefix.
        assert_eq!(contract_home(&format!("{home}-other")), format!("{home}-other"));
    }

    #[tokio::test]
    async fn expand_home_cases() {
        let _g = lock().await;
        let home = paths::get_home_dir();
        let home = home.to_string_lossy().into_owned();

        assert_eq!(expand_home("~/src/repo"), format!("{home}/src/repo"));
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home(""), "");
        assert_eq!(expand_home("/opt/repo"), "/opt/repo");
        // Only a leading ~/ is expanded, not ~ elsewhere or ~user.
        assert_eq!(expand_home("~user/src"), "~user/src");
    }

    // Proves a failed home lookup leaves "~" paths untouched instead of
    // turning them into relative paths that a later save would persist.
    #[tokio::test]
    async fn expand_home_no_home() {
        let _g = lock().await;
        let _e = EnvGuard::set(&[("HOME", ""), ("USERPROFILE", "")]);

        assert_eq!(expand_home("~/src/repo"), "~/src/repo");
        assert_eq!(expand_home("~"), "~");
    }

    #[tokio::test]
    async fn contract_expand_round_trip() {
        let _g = lock().await;
        let home = paths::get_home_dir();
        let p = home.join(".cagent").join("worktrees").join("board-abc");
        let p = p.to_string_lossy().into_owned();
        assert_eq!(expand_home(&contract_home(&p)), p);
    }
}
