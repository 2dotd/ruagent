//! Port of docker-agent `pkg/selfupdate/exec_windows.go` (`//go:build windows`):
//! the Windows halves of binary swap and process re-exec.
//!
//! NOT compiled on Unix CI (mirrors the Go build tag); kept line-faithful to
//! the Go source so a Windows gate compiles it.

use std::path::Path;

use anyhow::{anyhow, Result};

use super::atomic_write_from_file;

/// Go `swapBinary` (exec_windows.go:19): Windows locks a running executable's
/// file, so we cannot overwrite dst directly. Instead we rename the running
/// binary out of the way (to a sidecar ".old" path, which Windows allows even
/// while the file is mapped) and move the new binary into its place. The stale
/// ".old" file is best-effort cleaned up; if it is still locked it lingers
/// harmlessly until the next run.
pub fn swap_binary(dst: &Path, src: &Path) -> Result<()> {
    let old = with_extension(dst, ".old");
    let _ = std::fs::remove_file(&old);

    if let Err(e) = std::fs::rename(dst, &old) {
        return Err(anyhow!("moving current binary aside: {e}"));
    }

    if let Err(e) = std::fs::rename(src, dst) {
        if let Err(cp_err) = atomic_write_from_file(dst, src) {
            // Roll back so we never leave the install without a binary.
            match std::fs::rename(&old, dst) {
                Ok(()) => {
                    return Err(anyhow!(
                        "installing new binary: {e} (copy fallback failed: {cp_err})"
                    ))
                }
                Err(rb_err) => {
                    return Err(anyhow!(
                        "installing new binary: {e} (copy fallback failed: {cp_err}; \
                         rollback also failed: {rb_err})"
                    ));
                }
            }
        }
        let _ = std::fs::remove_file(src);
    }

    let _ = std::fs::remove_file(&old);
    Ok(())
}

/// Go `reExecProcess` (exec_windows.go:46): relaunches `path` as a child
/// process inheriting our stdio, waits for it, and exits with its status.
/// Windows has no execve, so the parent process must stay alive until the
/// child finishes to preserve exit-code semantics for the caller (e.g. a shell
/// or the docker CLI).
pub fn re_exec_process(path: &str, args: &[String], env: &[String]) -> Result<()> {
    let child_args: &[String] = if args.len() > 1 { &args[1..] } else { &[] };

    let mut cmd = std::process::Command::new(path);
    cmd.args(child_args);
    cmd.env_clear();
    for kv in env {
        // Go's exec.Cmd Env is KEY=VALUE strings; split on the first '='.
        match kv.split_once('=') {
            Some((k, v)) => {
                cmd.env(k, v);
            }
            None => {
                cmd.env(kv, "");
            }
        }
    }
    // Stdio is inherited by default (Go sets os.Stdin/Stdout/Stderr).

    match cmd.status() {
        Err(e) => Err(anyhow!("running updated binary: {e}")),
        Ok(status) => {
            // Go: os.Exit(exitErr.ExitCode()) / os.Exit(0).
            std::process::exit(status.code().unwrap_or(if status.success() { 0 } else { 1 }));
        }
    }
}

fn with_extension(path: &Path, ext: &str) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(ext);
    std::path::PathBuf::from(s)
}