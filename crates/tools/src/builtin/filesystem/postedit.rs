//! Port of `postedit.go`: shell commands run after a file edit.

use std::path::Path;

use ruagent_core::context::Context;

use crate::support::glob::path_match;
#[cfg(not(target_family = "wasm"))]
use crate::support::shellpath::detect_shell;

/// Go `PostEditConfig`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostEditConfig {
    /// Glob on the base name, or on the working-dir-relative path when it has a `/`.
    pub path: String,
    /// Shell command; the absolute file path is in `$file`.
    pub cmd: String,
}

/// Go `runPostEditCommands` (`postedit_js.go`): a no-op under js/wasm,
/// which has no `os/exec`.
#[cfg(target_family = "wasm")]
pub async fn run(
    _ctx: &Context,
    _working_dir: &Path,
    _cmds: &[PostEditConfig],
    _file: &Path,
) -> Result<(), String> {
    Ok(())
}

/// Go `runPostEditCommands`.
#[cfg(not(target_family = "wasm"))]
pub async fn run(
    ctx: &Context,
    working_dir: &Path,
    cmds: &[PostEditConfig],
    file: &Path,
) -> Result<(), String> {
    let rel = if working_dir.as_os_str().is_empty() {
        file.to_path_buf()
    } else {
        file.strip_prefix(working_dir)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| file.to_path_buf())
    };
    let rel = rel.to_string_lossy().replace('\\', "/");
    for pe in cmds {
        if !match_post_edit(&pe.path, &rel, file) {
            continue;
        }
        // Go `exec.CommandContext` never starts a command once ctx is done.
        if ctx.is_cancelled() {
            return Err("context canceled".into());
        }
        let abs =
            std::path::absolute(file).map_err(|e| format!("resolving post-edit file path: {e}"))?;
        let (shell, prefix) = detect_shell();
        let mut cmd = tokio::process::Command::new(shell);
        cmd.args(prefix)
            .arg(&pe.cmd)
            .env("file", &abs)
            .kill_on_drop(true);
        if !working_dir.as_os_str().is_empty() {
            cmd.current_dir(working_dir);
        }
        let status = tokio::select! {
            s = cmd.status() => s,
            _ = ctx.cancelled() => return Err("context canceled".into()),
        };
        match status {
            Ok(s) if s.success() => {}
            Ok(s) => {
                return Err(format!(
                    "post-edit command failed for {}: {s}",
                    file.display()
                ))
            }
            Err(e) => {
                return Err(format!(
                    "post-edit command failed for {}: {e}",
                    file.display()
                ))
            }
        }
    }
    Ok(())
}

#[cfg_attr(target_family = "wasm", allow(dead_code))]
fn match_post_edit(pattern: &str, rel: &str, file: &Path) -> bool {
    let pattern = pattern.replace('\\', "/");
    let base = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = if pattern.contains('/') {
        rel.to_string()
    } else {
        base
    };
    match path_match(&pattern, &target) {
        Ok(m) => m,
        Err(_) => {
            tracing::warn!(pattern, "Invalid post-edit pattern");
            false
        }
    }
}

#[cfg(test)]
#[path = "postedit_tests.rs"]
mod tests;
