//! Go `tokenstore_lock.go` + the per-OS lock implementations
//! (`tokenstore_lock_unix.go` flock / `tokenstore_lock_windows.go`
//! LockFileEx). `fs4` maps `lock_exclusive` to the same two syscalls.
//! (Go's js/wasm no-op variant has no Rust analogue; ruagent does not
//! target wasm — docs/port/keyringstore.md.)

use std::fs::{File, OpenOptions};
use std::path::Path;

use fs4::fs_std::FileExt;

use super::create_dir_0700;

/// Go `lockTokenFile`: takes an exclusive advisory lock on
/// `"<path>.lock"`, creating the lock file and parent directory if needed.
/// The lock file is intentionally long-lived: deleting it would allow
/// different processes to lock different inodes for the same logical token
/// bundle.
pub(super) fn lock_token_file(path: &Path) -> anyhow::Result<LockGuard> {
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock_path = Path::new(&lock_path);

    if let Some(dir) = lock_path.parent() {
        if !dir.as_os_str().is_empty() {
            create_dir_0700(dir).map_err(|err| {
                anyhow::anyhow!(
                    "creating OAuth token lock directory {}: {err}",
                    dir.display()
                )
            })?;
        }
    }

    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(lock_path).map_err(|err| {
        anyhow::anyhow!(
            "opening OAuth token lock file {}: {err}",
            lock_path.display()
        )
    })?;

    // Go: `unix.Flock(fd, LOCK_EX)` (blocking) / `windows.LockFileEx`.
    // On failure `file` is dropped here, closing the descriptor (Go closes
    // it explicitly).
    FileExt::lock_exclusive(&file).map_err(|err| {
        anyhow::anyhow!("locking OAuth token file {}: {err}", lock_path.display())
    })?;

    Ok(LockGuard(file))
}

/// Releases the advisory lock on drop (Go's `defer unlock()`); closing the
/// descriptor also releases the OS lock.
pub(super) struct LockGuard(File);

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}
