//! Go `pkg/path/home.go` (`ExpandHomeDir`), re-exported from `ruagent-support`.

pub use ruagent_support::path::expand_home_dir;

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
