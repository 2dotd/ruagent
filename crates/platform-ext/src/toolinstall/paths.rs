//! Port of `pkg/toolinstall/paths.go`.

use std::path::PathBuf;

use ruagent_support::paths;

const PATH_LIST_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// Base directory for installed tools: `DOCKER_AGENT_TOOLS_DIR` or
/// `<data dir>/tools`.
pub fn tools_dir() -> PathBuf {
    match std::env::var("DOCKER_AGENT_TOOLS_DIR") {
        Ok(dir) if !dir.is_empty() => paths::clean(dir),
        _ => paths::get_data_dir().join("tools"),
    }
}

pub fn bin_dir() -> PathBuf {
    tools_dir().join("bin")
}

pub fn package_dir(owner: &str, repo: &str, version: &str) -> PathBuf {
    tools_dir()
        .join("packages")
        .join(owner)
        .join(repo)
        .join(version)
}

pub fn registry_dir() -> PathBuf {
    tools_dir().join("registry")
}

/// Prepends [`bin_dir`] to every PATH entry of `env` so installed tools can
/// find each other (e.g. npx finding node).
pub fn prepend_bin_dir_to_env(env: &[String]) -> Vec<String> {
    prepend_to_path(env, &bin_dir().to_string_lossy(), cfg!(windows))
}

/// Windows env names are case-insensitive and usually spelled "Path"; missing
/// it would append a second entry that replaces the system PATH in the child.
pub(crate) fn prepend_to_path(env: &[String], dir: &str, case_insensitive: bool) -> Vec<String> {
    let mut found = false;
    let mut result: Vec<String> = env
        .iter()
        .map(|e| match e.split_once('=') {
            Some((key, existing))
                if key == "PATH" || (case_insensitive && key.eq_ignore_ascii_case("PATH")) =>
            {
                found = true;
                format!("{key}={dir}{PATH_LIST_SEPARATOR}{existing}")
            }
            _ => e.clone(),
        })
        .collect();
    if !found {
        result.push(format!("PATH={dir}"));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testenv;
    use std::path::Path;

    fn custom_tools_dir(env: &mut testenv::EnvGuard, tmp: &Path) -> PathBuf {
        let dir = tmp.join("custom").join("tools");
        env.set("DOCKER_AGENT_TOOLS_DIR", &dir);
        dir
    }

    #[test]
    fn tools_dir_default() {
        let mut env = testenv::lock();
        env.set("DOCKER_AGENT_TOOLS_DIR", "");
        assert!(tools_dir().to_string_lossy().contains("tools"));
    }

    #[test]
    fn tools_dir_env_override() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        let want = custom_tools_dir(&mut env, tmp.path());
        assert_eq!(paths::clean(&want), tools_dir());
    }

    #[test]
    fn bin_dir_under_root() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        let root = custom_tools_dir(&mut env, tmp.path());
        assert_eq!(root.join("bin"), bin_dir());
    }

    #[test]
    fn package_dir_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        let root = custom_tools_dir(&mut env, tmp.path());
        assert_eq!(
            root.join("packages")
                .join("cli")
                .join("cli")
                .join("v2.50.0"),
            package_dir("cli", "cli", "v2.50.0")
        );
    }

    #[test]
    fn registry_dir_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        let root = custom_tools_dir(&mut env, tmp.path());
        assert_eq!(root.join("registry"), registry_dir());
    }

    #[test]
    fn prepend_bin_dir_to_env_with_existing_path() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        let root = custom_tools_dir(&mut env, tmp.path());
        let existing = format!("/usr/bin{PATH_LIST_SEPARATOR}/usr/local/bin");
        let input = vec![
            "HOME=/home/x".to_string(),
            format!("PATH={existing}"),
            "FOO=bar".to_string(),
        ];
        let result = prepend_bin_dir_to_env(&input);
        assert_eq!(result.len(), 3);
        assert_eq!(
            result[1],
            format!(
                "PATH={}{PATH_LIST_SEPARATOR}{existing}",
                root.join("bin").display()
            )
        );
    }

    #[test]
    fn prepend_bin_dir_to_env_no_path() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        let root = custom_tools_dir(&mut env, tmp.path());
        let result = prepend_bin_dir_to_env(&["HOME=/h".to_string(), "FOO=bar".to_string()]);
        assert_eq!(result.len(), 3);
        assert_eq!(result[2], format!("PATH={}", root.join("bin").display()));
    }

    #[test]
    fn prepend_bin_dir_to_env_empty_env() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        let root = custom_tools_dir(&mut env, tmp.path());
        let result = prepend_bin_dir_to_env(&[]);
        assert_eq!(result, vec![format!("PATH={}", root.join("bin").display())]);
    }

    #[test]
    fn prepend_to_path_case_insensitive_key() {
        let sep = PATH_LIST_SEPARATOR;
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let cases: Vec<(&str, Vec<String>, bool, Vec<String>)> = vec![
            (
                "windows Path spelling is updated in place",
                s(&["Path=sys", "FOO=bar"]),
                true,
                vec![format!("Path=bin{sep}sys"), "FOO=bar".into()],
            ),
            (
                "case-sensitive platforms treat Path as a different variable",
                s(&["Path=sys"]),
                false,
                s(&["Path=sys", "PATH=bin"]),
            ),
            (
                "every spelling is updated so the last one still wins",
                s(&["Path=sys", "PATH=override"]),
                true,
                vec![
                    format!("Path=bin{sep}sys"),
                    format!("PATH=bin{sep}override"),
                ],
            ),
            (
                "keys that only start with PATH are left alone",
                s(&["PATHEXT=.EXE", "=C:=C:\\"]),
                true,
                s(&["PATHEXT=.EXE", "=C:=C:\\", "PATH=bin"]),
            ),
        ];
        for (name, env, ci, want) in cases {
            assert_eq!(want, prepend_to_path(&env, "bin", ci), "{name}");
        }
    }

    #[test]
    fn prepend_to_path_entry_without_equals_is_kept() {
        let got = prepend_to_path(&["JUNK".to_string()], "bin", false);
        assert_eq!(got, vec!["JUNK".to_string(), "PATH=bin".to_string()]);
    }
}
