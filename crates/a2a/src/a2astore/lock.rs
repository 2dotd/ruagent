//! Go `a2astore/lock.go` + `lock_unix.go`: the store directory lock.
//!
//! The lock file is held for the store's lifetime: startup recovery fails
//! every working task, which is only safe when no other server can be running
//! them. flock locks are per open file description, so a second open in the
//! same process conflicts too.
//!
//! Deviation: Go ships `lock_windows.go` (LockFileEx); this port targets
//! unix only (the Windows path returns an error — see docs/port/a2a.md).

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;

use crate::a2astore::InUseError;

/// `lockFile` — held for the store's lifetime.
pub const LOCK_FILE: &str = "a2a.lock";

// flock(2) constants; identical on macOS and Linux.
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;
// EWOULDBLOCK/EAGAIN is 11 on Linux but 35 on macOS; std maps both to
// ErrorKind::WouldBlock, so match on the kind instead of the raw number.
const EAGAIN_LINUX: i32 = 11;

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

/// Go `acquireLock(dir)`.
pub fn acquire_lock(dir: &Path) -> Result<File, anyhow::Error> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        // Go opens with O_CREATE|O_RDWR — no truncation of an existing lock.
        .truncate(false)
        .mode(0o600)
        .open(dir.join(LOCK_FILE))?;
    let rc = unsafe { flock(f.as_raw_fd(), LOCK_EX | LOCK_NB) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        drop(f);
        if err.kind() == io::ErrorKind::WouldBlock || err.raw_os_error() == Some(EAGAIN_LINUX) {
            return Err(anyhow::Error::new(InUseError {
                dir: dir.display().to_string(),
            }));
        }
        return Err(anyhow::anyhow!("lock a2a store: {err}"));
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive_per_directory() {
        let dir = tempfile::tempdir().unwrap();
        let f1 = acquire_lock(dir.path()).unwrap();
        let err = acquire_lock(dir.path()).unwrap_err();
        assert!(err.downcast_ref::<InUseError>().is_some(), "{err:?}");
        drop(f1);
        // Released on drop (Go releases on Close).
        let _f2 = acquire_lock(dir.path()).unwrap();
    }
}
