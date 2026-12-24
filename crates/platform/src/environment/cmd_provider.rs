//! Port of `pkg/environment/cmd_provider.go`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use ruagent_core::Context;

/// Runs a command and returns its trimmed stdout; `None` on any failure or
/// when `ctx` is cancelled (the child is killed).
pub(crate) async fn run_command(
    ctx: &Context,
    log_label: &str,
    name: &str,
    args: &[String],
) -> Option<String> {
    let child = tokio::process::Command::new(name)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!(error = %e, "Failed to find secret in {log_label}");
            return None;
        }
    };
    let out = tokio::select! {
        out = child.wait_with_output() => out,
        _ = ctx.cancelled() => {
            tracing::debug!("Failed to find secret in {log_label}: context canceled");
            return None;
        }
    };
    match out {
        Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Ok(o) => {
            tracing::debug!(status = %o.status, "Failed to find secret in {log_label}");
            None
        }
        Err(e) => {
            tracing::debug!(error = %e, "Failed to find secret in {log_label}");
            None
        }
    }
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

/// Go `exec.LookPath` + the "must be absolute" guard (`exec.ErrDot`).
pub(crate) fn lookup_binary(name: &str) -> Option<PathBuf> {
    let found = if name.contains(std::path::MAIN_SEPARATOR) {
        Some(PathBuf::from(name)).filter(|p| is_executable(p))
    } else {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|d| d.join(name))
            .find(|p| is_executable(p))
    };
    found.filter(|p| p.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_command_cancelled() {
        let ctx = Context::background();
        ctx.cancel.cancel();
        assert_eq!(run_command(&ctx, "t", "sleep", &["5".into()]).await, None);
    }

    #[test]
    fn lookup_binary_missing() {
        assert!(lookup_binary("nonexistent-command-12345").is_none());
        #[cfg(unix)]
        assert!(lookup_binary("sh").is_some());
    }
}
