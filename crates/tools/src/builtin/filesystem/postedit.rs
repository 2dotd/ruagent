//! Port of `postedit.go`: shell commands run after a file edit.

use std::path::Path;

use ruagent_core::context::Context;

use crate::support::glob::path_match;
use crate::support::shellpath::detect_shell;

/// Go `PostEditConfig`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostEditConfig {
    /// Glob on the base name, or on the working-dir-relative path when it has a `/`.
    pub path: String,
    /// Shell command; the absolute file path is in `$file`.
    pub cmd: String,
}

/// Go `runPostEditCommands`.
pub async fn run(ctx: &Context, working_dir: &Path, cmds: &[PostEditConfig], file: &Path) -> Result<(), String> {
    let rel = if working_dir.as_os_str().is_empty() {
        file.to_path_buf()
    } else {
        file.strip_prefix(working_dir).map(Path::to_path_buf).unwrap_or_else(|_| file.to_path_buf())
    };
    let rel = rel.to_string_lossy().replace('\\', "/");
    for pe in cmds {
        if !match_post_edit(&pe.path, &rel, file) {
            continue;
        }
        let abs = std::path::absolute(file).map_err(|e| format!("resolving post-edit file path: {e}"))?;
        let (shell, prefix) = detect_shell();
        let mut cmd = tokio::process::Command::new(shell);
        cmd.args(prefix).arg(&pe.cmd).env("file", &abs).kill_on_drop(true);
        if !working_dir.as_os_str().is_empty() {
            cmd.current_dir(working_dir);
        }
        let status = tokio::select! {
            s = cmd.status() => s,
            _ = ctx.cancelled() => return Err("context canceled".into()),
        };
        match status {
            Ok(s) if s.success() => {}
            Ok(s) => return Err(format!("post-edit command failed for {}: {s}", file.display())),
            Err(e) => return Err(format!("post-edit command failed for {}: {e}", file.display())),
        }
    }
    Ok(())
}

fn match_post_edit(pattern: &str, rel: &str, file: &Path) -> bool {
    let pattern = pattern.replace('\\', "/");
    let base = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let target = if pattern.contains('/') { rel.to_string() } else { base };
    match path_match(&pattern, &target) {
        Ok(m) => m,
        Err(_) => {
            tracing::warn!(pattern, "Invalid post-edit pattern");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_targets() {
        let f = Path::new("/w/src/main.go");
        assert!(match_post_edit("*.go", "src/main.go", f));
        assert!(match_post_edit("src/*.go", "src/main.go", f));
        assert!(!match_post_edit("lib/*.go", "src/main.go", f));
        assert!(!match_post_edit("[", "src/main.go", f));
    }

    #[tokio::test]
    async fn runs_matching_command_with_file_env() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let cmd = if cfg!(windows) { "Set-Content -Path ($env:file + '.done') -Value ok" } else { "echo ok > \"$file.done\"" };
        let cmds = [PostEditConfig { path: "*.txt".into(), cmd: cmd.into() }];
        run(&Context::background(), d.path(), &cmds, &file).await.unwrap();
        assert!(d.path().join("a.txt.done").exists());
        let failing = [PostEditConfig { path: "*.txt".into(), cmd: "exit 3".into() }];
        assert!(run(&Context::background(), d.path(), &failing, &file).await.unwrap_err().contains("post-edit command failed"));
    }
}
