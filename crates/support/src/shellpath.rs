//! Port of `pkg/shellpath`: the OS shell used to run hook and skill
//! commands (PowerShell, then cmd.exe on Windows; `$SHELL` or /bin/sh elsewhere).

use std::path::{Path, PathBuf};

/// Go `ShellBaseName`: the lower-cased file name without directory or extension.
pub fn shell_base_name(shell_path: &str) -> String {
    let base = shell_path.rsplit(['/', '\\']).next().unwrap_or(shell_path);
    let base = match base.rfind('.') {
        Some(i) => &base[..i],
        None => base,
    };
    base.to_lowercase()
}

fn non_empty(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

/// Go `WindowsCmdExe`: `%ComSpec%`, else `%SystemRoot%\System32\cmd.exe`.
pub fn windows_cmd_exe() -> String {
    if let Some(c) = non_empty("ComSpec") {
        return c;
    }
    if let Some(r) = non_empty("SystemRoot") {
        return Path::new(&r).join("System32").join("cmd.exe").to_string_lossy().into_owned();
    }
    "cmd.exe".into()
}

/// Go `exec.LookPath` for a bare program name. Relative hits (e.g. a `.`
/// PATH entry) are skipped, as Go returns `ErrDot` for them (CWE-426).
pub fn look_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|d| d.join(name))
        .find(|p| p.is_absolute() && p.is_file())
}

/// Go `DetectShell`: the shell and the args that precede a command.
pub fn detect_shell() -> (String, Vec<String>) {
    if cfg!(windows) {
        return detect_windows_shell();
    }
    (detect_unix_shell(), vec!["-c".into()])
}

/// Go `DetectWindowsShell`.
pub fn detect_windows_shell() -> (String, Vec<String>) {
    for ps in ["pwsh.exe", "powershell.exe"] {
        if let Some(p) = look_path(ps) {
            return (
                p.to_string_lossy().into_owned(),
                vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into()],
            );
        }
    }
    (windows_cmd_exe(), vec!["/C".into()])
}

/// Go `DetectUnixShell`.
pub fn detect_unix_shell() -> String {
    non_empty("SHELL").unwrap_or_else(|| "/bin/sh".into())
}

/// Go `InteractiveShellCmd` (+ `interactiveShellCmd`): an interactive shell
/// that prints `exit_msg` first. Returns program, args and the extra env
/// entry; the message travels by env so it is never parsed as shell code.
pub fn interactive_shell_cmd(exit_msg: &str) -> (String, Vec<String>, (String, String)) {
    const MSG_VAR: &str = "DOCKER_AGENT_SHELL_EXIT_MSG";
    let env = (MSG_VAR.to_string(), exit_msg.to_string());
    if !cfg!(windows) {
        let shell = detect_unix_shell();
        let script = format!("printf '\\n%s\\n' \"${MSG_VAR}\"; exec {shell}");
        return (shell, vec!["-i".into(), "-c".into(), script], env);
    }
    for ps in ["pwsh.exe", "powershell.exe"] {
        if let Some(p) = look_path(ps) {
            let script = format!("Write-Host \"\"; Write-Host $env:{MSG_VAR}");
            return (
                p.to_string_lossy().into_owned(),
                vec!["-NoLogo".into(), "-NoExit".into(), "-Command".into(), script],
                env,
            );
        }
    }
    (
        windows_cmd_exe(),
        vec!["/V:ON".into(), "/K".into(), format!("echo. & echo !{MSG_VAR}!")],
        env,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::lock;

    struct Env(Vec<(&'static str, Option<String>)>);
    impl Env {
        fn set(pairs: &[(&'static str, &str)]) -> Env {
            let old = pairs.iter().map(|(k, _)| (*k, std::env::var(k).ok())).collect();
            for (k, v) in pairs {
                std::env::set_var(k, v);
            }
            Env(old)
        }
    }
    impl Drop for Env {
        fn drop(&mut self) {
            for (k, v) in &self.0 {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
    }

    #[test]
    fn shell_base_name_cases() {
        for (p, want) in [
            ("/bin/zsh", "zsh"),
            ("/usr/local/bin/fish", "fish"),
            ("/bin/sh", "sh"),
            (r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe", "powershell"),
            (r"C:\Program Files\PowerShell\7\pwsh.exe", "pwsh"),
            (r"C:\Windows\System32\cmd.exe", "cmd"),
            ("", ""),
        ] {
            assert_eq!(shell_base_name(p), want, "{p}");
        }
    }

    #[test]
    fn windows_cmd_exe_resolution() {
        let _g = lock();
        {
            let _e = Env::set(&[("ComSpec", r"C:\Custom\cmd.exe")]);
            assert_eq!(windows_cmd_exe(), r"C:\Custom\cmd.exe");
        }
        {
            let _e = Env::set(&[("ComSpec", ""), ("SystemRoot", r"C:\Windows")]);
            let want = Path::new(r"C:\Windows").join("System32").join("cmd.exe");
            assert_eq!(windows_cmd_exe(), want.to_string_lossy());
        }
        {
            let _e = Env::set(&[("ComSpec", ""), ("SystemRoot", "")]);
            assert_eq!(windows_cmd_exe(), "cmd.exe");
        }
        let _e = Env::set(&[("ComSpec", r"D:\Tools\cmd.exe"), ("SystemRoot", r"C:\Windows")]);
        assert_eq!(windows_cmd_exe(), r"D:\Tools\cmd.exe", "ComSpec takes priority");
    }

    #[cfg(unix)]
    #[test]
    fn detect_shell_unix() {
        let _g = lock();
        {
            let _e = Env::set(&[("SHELL", "/bin/zsh")]);
            assert_eq!(detect_shell(), ("/bin/zsh".to_string(), vec!["-c".to_string()]));
        }
        let _e = Env::set(&[("SHELL", "")]);
        assert_eq!(detect_shell().0, "/bin/sh");
    }

    #[test]
    fn detect_unix_shell_reads_shell() {
        let _g = lock();
        {
            let _e = Env::set(&[("SHELL", "/usr/local/bin/fish")]);
            assert_eq!(detect_unix_shell(), "/usr/local/bin/fish");
        }
        let _e = Env::set(&[("SHELL", "")]);
        assert_eq!(detect_unix_shell(), "/bin/sh");
    }

    #[test]
    fn detect_windows_shell_fallback_uses_absolute_path() {
        let _g = lock();
        let _e = Env::set(&[("PATH", ""), ("ComSpec", ""), ("SystemRoot", r"C:\Windows")]);
        let (shell, args) = detect_windows_shell();
        assert_eq!(shell, Path::new(r"C:\Windows").join("System32").join("cmd.exe").to_string_lossy());
        assert_eq!(args, vec!["/C".to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn interactive_shell_cmd_unix() {
        let _g = lock();
        let _e = Env::set(&[("SHELL", "/bin/zsh")]);
        let msg = r#"pwned"; rm -rf $(HOME) &"#;
        let (prog, args, env) = interactive_shell_cmd(msg);
        assert_eq!(prog, "/bin/zsh");
        assert_eq!(
            args,
            vec!["-i", "-c", r#"printf '\n%s\n' "$DOCKER_AGENT_SHELL_EXIT_MSG"; exec /bin/zsh"#]
        );
        assert_eq!(env, ("DOCKER_AGENT_SHELL_EXIT_MSG".to_string(), msg.to_string()));
    }
}
