//! Port of `pkg/memory/database/lock*.go`: advisory file lock that serialises
//! memory database writes across docker-agent processes.
//!
//! The lock file is never deleted: a stable sentinel avoids different
//! processes locking different inodes for the same logical database.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use fs4::fs_std::FileExt;
use ruagent_core::Context;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::{Error, Result};

const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// Go `processLocks` + `newProcessLock` (acquired in `lockProcess` style
/// via `acquire_owned` in [`FileLock::lock`]): OS advisory locks do not exclude other handles of the
/// same process reliably on every platform, so one semaphore per absolute
/// path serialises lockers inside this process first.
fn process_lock(path: &Path) -> Arc<Semaphore> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Semaphore>>>> = OnceLock::new();
    let mut map = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.entry(path.to_path_buf())
        .or_insert_with(|| Arc::new(Semaphore::new(1)))
        .clone()
}

/// Go `LockPathForDatabase`: the companion lock file next to a memory DB.
pub fn lock_path_for_database(db_path: impl AsRef<Path>) -> PathBuf {
    db_path
        .as_ref()
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join("memory.lock")
}

struct Held {
    file: File,
    _permit: OwnedSemaphorePermit,
}

impl Held {
    fn release(self) -> std::io::Result<()> {
        // Closing the handle (drop) also releases the OS lock.
        FileExt::unlock(&self.file)
    }
}

/// Go `FileLock`. Dropping a held lock releases it, which covers futures
/// dropped mid-operation (Go relies on `defer Unlock`).
pub struct FileLock {
    path: PathBuf,
    process_lock: Arc<Semaphore>,
    held: tokio::sync::Mutex<Option<Held>>,
}

impl FileLock {
    /// Go `NewFileLock`.
    pub fn new(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        Self {
            process_lock: process_lock(&abs),
            path: abs,
            held: tokio::sync::Mutex::new(None),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Go `Lock`: waits for the exclusive lock or until `ctx` is cancelled.
    /// Locking an already held lock is a no-op.
    pub async fn lock(&self, ctx: &Context) -> Result<()> {
        super::check_ctx(ctx)?;
        let mut held = self.held.lock().await;
        if held.is_some() {
            return Ok(());
        }

        let permit = tokio::select! {
            biased;
            _ = ctx.cancelled() => return Err(Error::Cancelled),
            p = self.process_lock.clone().acquire_owned() => {
                p.expect("process lock semaphore is never closed")
            }
        };

        let file = self.open_file()?;
        // Go `lockFileExclusive` (flock / LockFileEx) via fs4.
        loop {
            match file.try_lock_exclusive() {
                Ok(true) => {
                    *held = Some(Held {
                        file,
                        _permit: permit,
                    });
                    return Ok(());
                }
                Ok(false) => {}
                Err(e) if is_lock_unavailable(&e) => {}
                Err(source) => {
                    return Err(Error::LockFile {
                        path: self.display(),
                        source,
                    })
                }
            }
            tokio::select! {
                biased;
                _ = ctx.cancelled() => return Err(Error::Cancelled),
                _ = tokio::time::sleep(LOCK_RETRY_INTERVAL) => {}
            }
        }
    }

    /// Go `Unlock`: releases the lock and closes the sentinel handle.
    /// Unlocking a lock that is not held is a no-op.
    pub async fn unlock(&self) -> Result<()> {
        let Some(h) = self.held.lock().await.take() else {
            return Ok(());
        };
        // Go `unlockFile`.
        h.release().map_err(|source| Error::Unlock {
            path: self.display(),
            source,
        })
    }

    fn open_file(&self) -> Result<File> {
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        create_dir_0700(dir).map_err(|source| Error::LockDir {
            dir: dir.display().to_string(),
            source,
        })?;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&self.path).map_err(|source| Error::LockOpen {
            path: self.display(),
            source,
        })
    }

    fn display(&self) -> String {
        self.path.display().to_string()
    }
}

fn create_dir_0700(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Go `isLockUnavailable`: EWOULDBLOCK/EAGAIN on unix,
/// ERROR_LOCK_VIOLATION/ERROR_SHARING_VIOLATION on Windows.
fn is_lock_unavailable(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::WouldBlock {
        return true;
    }
    #[cfg(windows)]
    {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const ERROR_LOCK_VIOLATION: i32 = 33;
        matches!(
            e.raw_os_error(),
            Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
        )
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    const HELPER_ENV: &str = "MEMORY_LOCK_HELPER";
    const HELPER_PATH_ENV: &str = "MEMORY_LOCK_HELPER_PATH";

    #[tokio::test]
    async fn file_lock_round_trip_persists_lock_file() {
        let d = tempfile::tempdir().unwrap();
        let lock_path = d.path().join("memory.lock");
        let lock = FileLock::new(&lock_path);
        let ctx = Context::background();

        lock.lock(&ctx).await.unwrap();
        assert!(lock_path.is_file());
        lock.unlock().await.unwrap();
        assert!(lock_path.is_file());

        lock.lock(&ctx).await.unwrap();
        lock.unlock().await.unwrap();
        assert!(lock_path.is_file());
    }

    /// Go re-execs the test binary as a helper; the Rust harness supports
    /// the same trick with `--exact`.
    #[tokio::test]
    async fn file_lock_serializes_across_processes() {
        let d = tempfile::tempdir().unwrap();
        let lock_path = d.path().join("memory.lock");
        let lock = FileLock::new(&lock_path);
        lock.lock(&Context::background()).await.unwrap();

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "database::lock::tests::file_lock_helper_process",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(HELPER_ENV, "1")
            .env(HELPER_PATH_ENV, &lock_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        tokio::time::sleep(Duration::from_millis(200)).await;
        if let Some(status) = child.try_wait().unwrap() {
            panic!("helper acquired the lock before the parent released it: {status}");
        }

        lock.unlock().await.unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "helper failed: {status}");
                break;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("helper did not acquire the lock after the parent released it");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn file_lock_helper_process() {
        if std::env::var(HELPER_ENV).as_deref() != Ok("1") {
            return;
        }
        let path = std::env::var_os(HELPER_PATH_ENV).expect("helper path");
        let lock = FileLock::new(PathBuf::from(path));
        if lock.lock(&Context::background()).await.is_err() {
            std::process::exit(2);
        }
        if lock.unlock().await.is_err() {
            std::process::exit(3);
        }
        std::process::exit(0);
    }

    #[tokio::test]
    async fn lock_serializes_within_process() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("memory.lock");
        let a = FileLock::new(&p);
        let b = Arc::new(FileLock::new(&p));
        let ctx = Context::background();
        a.lock(&ctx).await.unwrap();

        let b2 = b.clone();
        let waiter = tokio::spawn(async move { b2.lock(&Context::background()).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "second locker must wait");

        a.unlock().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        b.unlock().await.unwrap();
    }

    #[tokio::test]
    async fn lock_wait_honours_cancellation() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("memory.lock");
        let a = FileLock::new(&p);
        a.lock(&Context::background()).await.unwrap();

        let ctx = Context::background();
        let b = FileLock::new(&p);
        let c2 = ctx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            c2.cancel.cancel();
        });
        let err = b.lock(&ctx).await.unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err}");
        a.unlock().await.unwrap();
    }

    #[tokio::test]
    async fn lock_with_cancelled_ctx_fails_fast() {
        let d = tempfile::tempdir().unwrap();
        let lock = FileLock::new(d.path().join("memory.lock"));
        let ctx = Context::background();
        ctx.cancel.cancel();
        assert!(matches!(lock.lock(&ctx).await, Err(Error::Cancelled)));
        assert!(!d.path().join("memory.lock").exists());
    }

    #[tokio::test]
    async fn lock_is_reentrant_and_unlock_idempotent() {
        let d = tempfile::tempdir().unwrap();
        let lock = FileLock::new(d.path().join("memory.lock"));
        let ctx = Context::background();
        lock.unlock().await.unwrap();
        lock.lock(&ctx).await.unwrap();
        lock.lock(&ctx).await.unwrap();
        lock.unlock().await.unwrap();
        lock.unlock().await.unwrap();
    }

    #[tokio::test]
    async fn dropping_held_lock_releases_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("memory.lock");
        let ctx = Context::background();
        {
            let a = FileLock::new(&p);
            a.lock(&ctx).await.unwrap();
        }
        let b = FileLock::new(&p);
        tokio::time::timeout(Duration::from_secs(2), b.lock(&ctx))
            .await
            .unwrap()
            .unwrap();
        b.unlock().await.unwrap();
    }

    #[tokio::test]
    async fn creates_missing_lock_dir() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("nested").join("dir").join("memory.lock");
        let lock = FileLock::new(&p);
        lock.lock(&Context::background()).await.unwrap();
        assert!(p.is_file());
        lock.unlock().await.unwrap();
    }

    #[test]
    fn lock_path_for_database_is_sibling() {
        let p = lock_path_for_database(Path::new("a").join("b").join("memory.db"));
        assert_eq!(p, Path::new("a").join("b").join("memory.lock"));
        assert_eq!(lock_path_for_database("x.db"), PathBuf::from("memory.lock"));
    }
}
