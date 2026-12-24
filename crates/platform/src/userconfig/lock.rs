//! Port of `pkg/userconfig/lock*.go`: exclusive advisory lock on the config
//! lock file, waiting up to 5s.

use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(20);

/// Unlocks on drop.
pub struct FileLock {
    file: Option<File>,
}

impl FileLock {
    /// A lock that holds nothing (tests inject it as a lock stub).
    pub fn noop() -> Self {
        Self { file: None }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(f) = &self.file {
            flock_release(f);
        }
    }
}

pub fn acquire_file_lock(path: &Path) -> Result<FileLock, String> {
    acquire_file_lock_timeout(path, LOCK_TIMEOUT)
}

pub fn acquire_file_lock_timeout(path: &Path, timeout: Duration) -> Result<FileLock, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create config directory: {e}"))?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts
        .open(path)
        .map_err(|e| format!("open config lock: {e}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match flock_exclusive(&f) {
            Ok(()) => return Ok(FileLock { file: Some(f) }),
            Err(e) if Instant::now() >= deadline => {
                return Err(format!(
                    "timed out waiting for config lock {}: {e}",
                    path.display()
                ))
            }
            Err(_) => std::thread::sleep(LOCK_RETRY_INTERVAL),
        }
    }
}

#[cfg(unix)]
fn flock_exclusive(f: &File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: fd is a valid open descriptor owned by `f` for the call's duration.
    let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn flock_release(f: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: as above.
    unsafe {
        libc::flock(f.as_raw_fd(), libc::LOCK_UN);
    }
}

#[cfg(not(unix))]
fn flock_exclusive(_f: &File) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
fn flock_release(_f: &File) {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn second_lock_times_out_until_first_released() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.yaml.lock");
        let first = acquire_file_lock(&p).unwrap();
        let err = match acquire_file_lock_timeout(&p, Duration::from_millis(60)) {
            Err(e) => e,
            Ok(_) => panic!("second lock should time out"),
        };
        assert!(err.contains("timed out waiting for config lock"), "{err}");
        drop(first);
        assert!(acquire_file_lock_timeout(&p, Duration::from_millis(60)).is_ok());
    }
}
