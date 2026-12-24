//! Interim seams for docker-agent leaf packages that have no Rust port yet
//! (`pkg/shellpath`, `pkg/path`). Kept minimal and private to this crate;
//! replace with the `support` ports once they land (see docs/port/hooks.md).

use std::env;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// Go `shellpath.DetectShell`: the shell and the args that precede a command.
pub fn detect_shell() -> (String, Vec<String>) {
    if cfg!(windows) {
        for ps in ["pwsh.exe", "powershell.exe"] {
            if let Some(p) = look_path(ps) {
                return (
                    p.to_string_lossy().into_owned(),
                    vec![
                        "-NoProfile".into(),
                        "-NonInteractive".into(),
                        "-Command".into(),
                    ],
                );
            }
        }
        return (windows_cmd_exe(), vec!["/C".into()]);
    }
    let shell = env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    (shell, vec!["-c".into()])
}

fn windows_cmd_exe() -> String {
    if let Some(c) = env::var("ComSpec").ok().filter(|s| !s.is_empty()) {
        return c;
    }
    if let Some(r) = env::var("SystemRoot").ok().filter(|s| !s.is_empty()) {
        return Path::new(&r)
            .join("System32")
            .join("cmd.exe")
            .to_string_lossy()
            .into_owned();
    }
    "cmd.exe".into()
}

/// Go `exec.LookPath` for a bare program name.
pub fn look_path(name: &str) -> Option<PathBuf> {
    let paths = env::var_os("PATH")?;
    env::split_paths(&paths)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Go `shellpath.ShellBaseName`.
pub fn shell_base_name(shell: &str) -> String {
    let base = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    let base = match base.rfind('.') {
        Some(i) => &base[..i],
        None => base,
    };
    base.to_lowercase()
}

static JS_ENV_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{\s*env\.([A-Za-z_][A-Za-z0-9_]*)\s*\}").unwrap());

/// Go `path.ExpandEnvRefs`: resolves only `${env.VAR}`; unset becomes "".
pub fn expand_env_refs(s: &str) -> String {
    if !s.contains("${") {
        return s.to_string();
    }
    JS_ENV_REF
        .replace_all(s, |c: &regex::Captures<'_>| {
            env::var(&c[1]).unwrap_or_default()
        })
        .into_owned()
}

/// Go `os.ExpandEnv` after `NormalizeEnvRefs`: `$VAR`, `${VAR}`, `${env.VAR}`.
fn expand_env(s: &str) -> String {
    let s = JS_ENV_REF.replace_all(s, "$${$1}");
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'$' || i + 1 >= bytes.len() {
            out.push(s[i..].chars().next().unwrap());
            i += s[i..].chars().next().unwrap().len_utf8();
            continue;
        }
        if bytes[i + 1] == b'{' {
            if let Some(end) = s[i + 2..].find('}') {
                let name = &s[i + 2..i + 2 + end];
                out.push_str(&env::var(name).unwrap_or_default());
                i += end + 3;
                continue;
            }
            out.push('$');
            i += 1;
            continue;
        }
        let rest = &s[i + 1..];
        let n = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        if n == 0 {
            out.push('$');
            i += 1;
            continue;
        }
        out.push_str(&env::var(&rest[..n]).unwrap_or_default());
        i += n + 1;
    }
    out
}

fn home_dir() -> Option<String> {
    env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| env::var("USERPROFILE").ok().filter(|h| !h.is_empty()))
}

/// Go `filepath.Clean` (lexical).
pub fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Go `path.ExpandWorkingDir`: env refs, then `~`, then Clean.
pub fn expand_working_dir(field: &str, p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let mut expanded = expand_env(p);
    if expanded.is_empty() {
        tracing::warn!(
            field,
            value = p,
            "working_dir expanded to an empty string; falling back to the default directory"
        );
        return expanded;
    }
    let is_home = expanded == "~"
        || expanded.starts_with("~/")
        || (cfg!(windows) && expanded.starts_with("~\\"));
    if is_home {
        if let Some(home) = home_dir() {
            expanded = if expanded == "~" {
                home
            } else {
                Path::new(&home)
                    .join(&expanded[2..])
                    .to_string_lossy()
                    .into_owned()
            };
        }
    }
    clean(Path::new(&expanded)).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_base_name_strips_dir_and_ext() {
        for (p, want) in [
            ("/bin/zsh", "zsh"),
            (r"C:\Program Files\PowerShell\7\pwsh.exe", "pwsh"),
            (r"C:\Windows\System32\cmd.exe", "cmd"),
            ("", ""),
        ] {
            assert_eq!(shell_base_name(p), want, "{p}");
        }
    }

    #[test]
    fn expand_env_refs_only_touches_js_form() {
        env::set_var("RUAGENT_HOOKS_INTERIM_X", "v");
        assert_eq!(
            expand_env_refs("$X ${X} ${env.RUAGENT_HOOKS_INTERIM_X}"),
            "$X ${X} v"
        );
        assert_eq!(expand_env_refs("${env.RUAGENT_HOOKS_INTERIM_UNSET}"), "");
    }

    #[test]
    fn expand_working_dir_expands_and_cleans() {
        env::set_var("RUAGENT_HOOKS_INTERIM_D", "base");
        assert_eq!(
            expand_working_dir("f", "${env.RUAGENT_HOOKS_INTERIM_D}/./x"),
            clean(Path::new("base/x")).to_string_lossy()
        );
        assert_eq!(expand_working_dir("f", "${RUAGENT_HOOKS_INTERIM_UNSET}"), "");
    }
}
