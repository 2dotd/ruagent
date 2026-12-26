//! Port of docker-agent `pkg/selfupdate/exec_unix.go` (`//go:build !windows`):
//! the Unix halves of binary swap and process re-exec.

use std::path::Path;

use anyhow::{anyhow, Result};

use super::atomic_write_from_file;

/// Go `swapBinary` (exec_unix.go:16): a running executable's inode can be
/// replaced while it is in use, so a rename within the same filesystem is
/// both safe and atomic. If src and dst live on different filesystems (the
/// temp-dir fallback), rename fails with EXDEV and we copy-then-replace
/// instead.
pub fn swap_binary(dst: &Path, src: &Path) -> Result<()> {
    match std::fs::rename(src, dst) {
        Ok(()) => return Ok(()),
        Err(e) => {
            // Go: !errors.Is(err, syscall.EXDEV) → return err as-is.
            if e.raw_os_error() != Some(libc::EXDEV) {
                return Err(e.into());
            }
        }
    }
    // Cross-filesystem fallback: copy the contents atomically.
    atomic_write_from_file(dst, src)?;
    let _ = std::fs::remove_file(src);
    Ok(())
}

/// Go `reExecProcess` (exec_unix.go:33): replaces the current process image
/// with `path` using execve. On success it never returns: the new binary
/// inherits our PID, file descriptors and terminal, so the user sees a
/// seamless restart.
pub fn re_exec_process(path: &str, args: &[String], env: &[String]) -> Result<()> {
    // argv[0] should be the new binary's path.
    let argv: Vec<String> = if args.is_empty() {
        vec![path.to_string()]
    } else {
        std::iter::once(path.to_string())
            .chain(args.iter().skip(1).cloned())
            .collect()
    };

    let c_path = nul_free(path)?;
    let argv_c: Vec<std::ffi::CString> = argv.iter().map(|a| nul_free(a)).collect::<Result<_>>()?;
    let env_c: Vec<std::ffi::CString> = env.iter().map(|kv| nul_free(kv)).collect::<Result<_>>()?;

    // execve wants NULL-terminated arrays of char*.
    let mut argv_ptrs: Vec<*const libc::c_char> =
        argv_c.iter().map(|c| c.as_ptr()).collect();
    argv_ptrs.push(std::ptr::null());
    let mut env_ptrs: Vec<*const libc::c_char> = env_c.iter().map(|c| c.as_ptr()).collect();
    env_ptrs.push(std::ptr::null());

    // SAFETY: execve only returns on error; the pointers stay alive for the
    // call and are NULL-terminated as required.
    let _ = unsafe {
        libc::execve(
            c_path.as_ptr(),
            argv_ptrs.as_ptr(),
            env_ptrs.as_ptr(),
        )
    };
    // Go: fmt.Errorf("exec %s: %w", path, err) — unreachable on success.
    Err(anyhow!("exec {path}: {}", std::io::Error::last_os_error()))
}

fn nul_free(s: &str) -> Result<std::ffi::CString> {
    std::ffi::CString::new(s).map_err(|e| anyhow!("invalid argument with interior NUL: {e}"))
}