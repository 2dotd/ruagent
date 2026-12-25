//! Port of `pkg/tools/workingdir`.

use std::path::{Path, PathBuf};

use crate::support::path::expand_path;

/// Go `Resolve`: the effective working directory for a toolset process.
pub fn resolve(toolset_working_dir: &str, agent_working_dir: &str) -> String {
    if toolset_working_dir.is_empty() {
        return agent_working_dir.to_string();
    }
    let expanded = expand_path(toolset_working_dir);
    let p = Path::new(&expanded);
    if p.is_absolute() {
        return clean(p);
    }
    if !agent_working_dir.is_empty() {
        let joined = Path::new(agent_working_dir).join(p);
        return match std::path::absolute(&joined) {
            Ok(abs) => clean(&abs),
            Err(_) => clean(&joined),
        };
    }
    clean(p)
}

fn clean(p: &Path) -> String {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out.to_string_lossy().into_owned()
}

/// Go `CheckDirExists`; `kind` only appears in the message.
pub fn check_dir_exists(dir: &str, kind: &str) -> Result<(), String> {
    match std::fs::metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(format!(
            "working_dir {dir:?} for {kind} toolset does not exist"
        )),
        Err(e) => Err(format!("working_dir {dir:?} for {kind} toolset: {e}")),
        Ok(m) if !m.is_dir() => Err(format!(
            "working_dir {dir:?} for {kind} toolset is not a directory"
        )),
        Ok(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(p: impl AsRef<Path>) -> String {
        p.as_ref().to_string_lossy().into_owned()
    }

    #[test]
    fn resolve_rows() {
        let workspace = tempfile::tempdir().unwrap();
        let ws = s(workspace.path());
        let abs_dir = tempfile::tempdir().unwrap();
        let absolute = s(abs_dir.path().join("app"));
        let rows = [
            ("empty uses agent working dir", "", ws.as_str(), ws.clone()),
            ("absolute wins", absolute.as_str(), ws.as_str(), absolute.clone()),
            (
                "relative joins agent dir",
                "tools/mcp",
                ws.as_str(),
                s(workspace.path().join("tools").join("mcp")),
            ),
            (
                "relative without agent dir remains relative",
                "tools/mcp",
                "",
                s(Path::new("tools").join("mcp")),
            ),
        ];
        for (name, toolset, agent, want) in rows {
            assert_eq!(resolve(toolset, agent), want, "{name}");
        }
    }

    #[test]
    fn tilde_expands() {
        let home = ruagent_support_home();
        let ws = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve("~/projects/app", &s(ws.path())),
            s(home.join("projects").join("app"))
        );
    }

    fn ruagent_support_home() -> PathBuf {
        dirs::home_dir().expect("home dir")
    }

    #[test]
    fn resolve_env_var_expansion() {
        let custom = tempfile::tempdir().unwrap();
        std::env::set_var("TEST_WORKING_DIR_VAR_RU", custom.path());
        let other = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve("${TEST_WORKING_DIR_VAR_RU}/app", &s(other.path())),
            s(custom.path().join("app"))
        );
    }

    #[test]
    fn check_dir_exists_messages() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_dir_exists(&s(dir.path()), "mcp").is_ok());
        let missing = s(dir.path().join("nope"));
        assert_eq!(
            check_dir_exists(&missing, "mcp").unwrap_err(),
            format!("working_dir {missing:?} for mcp toolset does not exist")
        );
        let file = dir.path().join("f");
        std::fs::write(&file, "x").unwrap();
        assert!(check_dir_exists(&s(&file), "lsp")
            .unwrap_err()
            .ends_with("for lsp toolset is not a directory"));
    }
}
