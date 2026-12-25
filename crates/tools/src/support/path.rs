//! Go `pkg/path` — re-exported from the canonical `ruagent_support::path`.
//!
//! This was a local Unix-centric copy: its `clean` used `/` on every OS
//! (vs Go `filepath.Clean`'s native separators), its `ExpandHomeDir` lacked
//! Go's Windows `~\` form, and its `ValidatePathInDirectory` only treated
//! `/`-prefixed paths as absolute. The canonical module is the faithful
//! port of all of them, so the copy is gone (`clean` was never used outside
//! this file).
//!
//! One documented deviation: the canonical `expand_env` leaves shell special
//! variables (`$*`, `$#`, `$@`, `$!`, `$?`, `$-`) literal, while Go
//! `os.Expand` maps them through the environment (verified against Go 1.26:
//! each expands to `Getenv(name)`, normally `""`). Go's `pkg/path` tests
//! never exercise special variables and the canonical behaviour is pinned by
//! `ruagent_support::path::tests`, so the canonical behaviour is adopted.

pub use ruagent_support::path::{
    expand_env, expand_home_dir, expand_path, normalize_env_refs, validate_path_in_directory,
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Same resolution as Go `userHomeDir`: `$HOME`, then `dirs::home_dir`.
    fn home_dir() -> Option<String> {
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .or_else(|| dirs::home_dir().map(|p| p.to_string_lossy().into_owned()))
    }

    fn clean(p: &str) -> String {
        ruagent_support::paths::clean(p).to_string_lossy().into_owned()
    }

    #[test]
    fn validate_rows() {
        assert_eq!(
            validate_path_in_directory("", "/x").unwrap_err(),
            "empty path"
        );
        assert_eq!(
            validate_path_in_directory(".", "/x").unwrap_err(),
            "empty or invalid path"
        );
        assert_eq!(
            validate_path_in_directory("/etc/passwd", "").unwrap(),
            "/etc/passwd"
        );
        assert!(validate_path_in_directory("/a/../etc", "").is_err());
        assert!(validate_path_in_directory("../x", "").is_err());
        assert_eq!(
            validate_path_in_directory("data/m.db", "/base").unwrap(),
            "/base/data/m.db"
        );
        assert_eq!(
            validate_path_in_directory("../evil", "/base").unwrap_err(),
            "path outside allowed directory: ../evil"
        );
        assert!(validate_path_in_directory("/other/x", "/base").is_err());
        assert_eq!(
            validate_path_in_directory("/base/x", "/base").unwrap(),
            "/base/x"
        );
        assert_eq!(
            validate_path_in_directory("a/../b", "/base").unwrap(),
            "/base/b"
        );
    }

    #[test]
    fn expand_env_rows() {
        std::env::set_var("RU_TOOLS_T", "v");
        assert_eq!(expand_env("$RU_TOOLS_T/${RU_TOOLS_T}x"), "v/vx");
        assert_eq!(expand_env("${RU_TOOLS_UNSET_ZZ}a"), "a");
        assert_eq!(expand_env("cost $"), "cost $");
        assert_eq!(normalize_env_refs("${ env.HOME }/x"), "${HOME}/x");
        assert_eq!(expand_env("ünï$RU_TOOLS_T"), "ünïv");
    }

    #[test]
    fn expand_path_home() {
        let home = home_dir().unwrap();
        assert_eq!(expand_path("~"), clean(&home));
        assert_eq!(expand_path("~/a/../b"), clean(&format!("{home}/b")));
        assert_eq!(expand_path(""), "");
        assert_eq!(expand_path("${RU_TOOLS_UNSET_ZZ}"), "");
    }
}
