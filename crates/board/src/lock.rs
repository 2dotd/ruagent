//! Port of `pkg/board/lock_unix.go` / `lock_windows.go`.

use std::path::Path;

use anyhow::{Context, Result, anyhow};

/// Keeps the flock'd file referenced for the process lifetime; if it were
/// dropped, its finalizer would close the descriptor and release the lock.
static LOCK_FILE: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);

/// Takes an exclusive, non-blocking lock on path so only one board owns the
/// cards and their sessions: a second instance would run its own watchers
/// and race this one relaunching agents. The lock is held for the process
/// lifetime and released by the OS on exit, so a crash never leaves a stale
/// lock behind.
///
/// Windows: a no-op — the board requires tmux and cannot run there, but the
/// crate must still compile.
pub fn acquire_lock(path: &Path) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;

        if let Some(dir) = path.parent() {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o750)
                .create(dir)
                .with_context(|| format!("create lock dir {}", dir.display()))?;
        }
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| anyhow!(e).context("open board lock"))?;
        // SAFETY: `f` is a valid descriptor we just opened; flock is
        // reentrant per-process and touches nothing else.
        let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            // f is dropped here, closing the descriptor like Go's f.Close().
            return Err(anyhow!(crate::BoardError::BoardAlreadyRunning));
        }
        *LOCK_FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
        Ok(())
    }
}

/// Releases the held lock, if any. Go tests close `lockFile` directly; this
/// is the same hook (test-only).
#[cfg(test)]
pub(crate) fn release_lock() {
    #[cfg(unix)]
    {
        *LOCK_FILE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    #[cfg(not(unix))]
    {
        // no-op: acquire_lock holds nothing on Windows.
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testutil::lock;

    #[tokio::test]
    async fn acquire_lock_is_exclusive() {
        // The lock file is process-global: serialise with other tests.
        let _g = lock().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.lock");

        acquire_lock(&path).unwrap();

        // A second acquisition (a second board) is rejected while the first
        // lock is held.
        let err = acquire_lock(&path).unwrap_err();
        assert!(format!("{err:#}").contains("already running"), "{err:#}");

        // Releasing the first lock frees the state for the next instance.
        //
        // A forked child that has not exec'd yet briefly holds a copy of
        // every fd of this process — CLOEXEC only closes them at execve —
        // keeping the flock's open file description (and thus the lock)
        // alive after release_lock(). Tests that spawn subprocesses (the
        // git tests) can therefore make an immediate re-acquire fail with a
        // spurious EWOULDBLOCK. Retry briefly: the lock is guaranteed to
        // free once the transient child exec's.
        release_lock();
        let mut reacquired = acquire_lock(&path);
        for _ in 0..50 {
            if reacquired.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            reacquired = acquire_lock(&path);
        }
        reacquired.unwrap();
        release_lock();
    }
}
