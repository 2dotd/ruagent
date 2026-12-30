//! Port of Go `pkg/chatgpt/lock.go` + `lock_unix.go` / `lock_windows.go` /
//! `lock_other.go` / `lock_js.go`: an exclusive cross-process lock on
//! `<credentialsPath>.lock` so local file operations (save after refresh,
//! login commit, and sign-out unlink) are serialized across concurrent
//! processes without ever holding the file lock across network I/O.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fs4::fs_std::FileExt;
use ruagent_core::Context;

use super::error::{wrap_io, Error};
use super::seams;

const STORE_FILE_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const STORE_FILE_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// Port of Go `storeFileLockMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreFileLockMode {
    /// OS-enforced cross-process lock (flock on Unix, LockFileEx on
    /// Windows).
    Os,
    /// js/wasm: the browser runtime is single-process without a host
    /// filesystem, and Node's fs module exposes no flock/LockFileEx syscall.
    /// In-process serialization, atomic writes, and CAS checks remain
    /// active.
    SingleProcessNoop,
    /// Multi-process or unknown targets without an OS file-locking
    /// implementation (e.g. wasip1, plan9) fail closed.
    Unsupported,
}

/// Go `defaultFileLockMode`: the runtime lock mode for the target platform.
#[cfg(any(unix, windows))]
pub const DEFAULT_FILE_LOCK_MODE: StoreFileLockMode = StoreFileLockMode::Os;
/// Go `lock_js.go`: wasm under Node/browser has no cross-process locking and
/// isolates itself from the host credential store.
#[cfg(all(
    not(any(unix, windows)),
    target_arch = "wasm32",
    any(target_os = "unknown", target_os = "none")
))]
pub const DEFAULT_FILE_LOCK_MODE: StoreFileLockMode = StoreFileLockMode::SingleProcessNoop;
/// Go `lock_other.go`: remaining targets (wasip1, plan9, …) fail closed.
#[cfg(all(
    not(any(unix, windows)),
    not(all(target_arch = "wasm32", any(target_os = "unknown", target_os = "none")))
))]
pub const DEFAULT_FILE_LOCK_MODE: StoreFileLockMode = StoreFileLockMode::Unsupported;

/// Go `allowDefaultHostStore`: whether the host credentials file under the
/// config directory may be exposed at all. js/wasm isolates itself; every
/// other target (including unsupported ones) may expose it.
pub fn allow_default_host_store() -> bool {
    DEFAULT_FILE_LOCK_MODE != StoreFileLockMode::SingleProcessNoop
}

/// Go `errUnsupportedFileLock`.
pub(crate) fn err_unsupported_file_lock() -> Error {
    Error::UnsupportedFileLock
}

/// A held `<credentialsPath>.lock` exclusive lock. Dropping (or explicit
/// `release`) unlocks and closes the file, like Go's `release` closure.
#[derive(Debug)]
pub(crate) struct StoreFileLock {
    file: Option<std::fs::File>,
}

impl StoreFileLock {
    /// The js/wasm no-op lock: holds nothing, creates no sentinel file.
    fn noop() -> Self {
        Self { file: None }
    }
}

impl Drop for StoreFileLock {
    fn drop(&mut self) {
        // Closing the descriptor releases flock / LockFileEx, matching Go's
        // LOCK_UN + Close release closure.
        self.file = None;
    }
}

/// Go `tryAcquireFileLock`: one non-blocking attempt.
pub(crate) fn try_acquire_file_lock(lock_path: &Path) -> io::Result<StoreFileLock> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(lock_path)?;
    // fs4's try_lock_exclusive returns Ok(false) on contention (Go's
    // EWOULDBLOCK / ERROR_LOCK_VIOLATION path); normalise to WouldBlock so
    // `is_lock_unavailable` is platform-uniform.
    match file.try_lock_exclusive() {
        Ok(true) => Ok(StoreFileLock { file: Some(file) }),
        Ok(false) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "credentials lock held by another process",
        )),
        Err(e) => Err(e),
    }
}

/// Go `isLockUnavailable`: contention (as opposed to a real I/O failure).
pub(crate) fn is_lock_unavailable(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::WouldBlock {
        return true;
    }
    // fs4 maps LockFileEx failures to raw OS errors on Windows:
    // ERROR_LOCK_VIOLATION (33) and ERROR_SHARING_VIOLATION (32).
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(33) | Some(32))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Go `acquireStoreFileLock`: waits up to `STORE_FILE_LOCK_TIMEOUT` for the
/// exclusive lock, respecting `ctx` cancellation between attempts.
pub(crate) async fn acquire_store_file_lock(
    ctx: &Context,
    credentials_file_path: &Path,
) -> Result<StoreFileLock, Error> {
    let mode = seams::active_file_lock_mode();
    if mode == StoreFileLockMode::Unsupported {
        return Err(err_unsupported_file_lock());
    }
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if mode == StoreFileLockMode::SingleProcessNoop {
        return Ok(StoreFileLock::noop());
    }

    let lock_path = lock_path_for(credentials_file_path);
    if let Some(dir) = lock_path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| wrap_io("create config directory", e))?;
    }

    let deadline = Instant::now() + STORE_FILE_LOCK_TIMEOUT;
    loop {
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        match try_acquire_file_lock(&lock_path) {
            Ok(lock) => return Ok(lock),
            Err(e) => {
                if !is_lock_unavailable(&e) {
                    return Err(wrap_io(
                        format!("lock credentials file {}", lock_path.display()),
                        e,
                    ));
                }
                seams::on_file_lock_contended();
                if Instant::now() > deadline {
                    return Err(Error::Message(format!(
                        "timed out waiting for credentials lock {}: {e}",
                        lock_path.display()
                    )));
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(STORE_FILE_LOCK_RETRY_INTERVAL) => {}
            _ = ctx.cancelled() => return Err(Error::Cancelled),
        }
    }
}

/// `<credentialsPath>.lock`, mirroring Go's string concatenation.
pub(crate) fn lock_path_for(credentials_file_path: &Path) -> PathBuf {
    let mut os = credentials_file_path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp_lock_path(name: &str) -> PathBuf {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        // Keep the dir alive for the test's duration.
        std::mem::forget(dir);
        path
    }

    #[tokio::test]
    async fn second_acquire_blocks_until_first_released() {
        let _guard = crate::test_lock::lock().await;
        let path = temp_lock_path("creds.json");
        let first = acquire_store_file_lock(&Context::background(), &path)
            .await
            .expect("first acquire");

        // A second non-blocking attempt must observe contention (Go
        // TestAcquireStoreFileLock_PlatformBehavior OS branch).
        let err = try_acquire_file_lock(&lock_path_for(&path)).expect_err("contended");
        assert!(
            is_lock_unavailable(&err),
            "contention must be lock-unavailable: {err}"
        );

        drop(first);
        let second = acquire_store_file_lock(&Context::background(), &path)
            .await
            .expect("acquire after release");
        drop(second);
    }

    #[tokio::test]
    async fn cancelled_context_returns_cancelled() {
        let _guard = crate::test_lock::lock().await;
        let path = temp_lock_path("creds2.json");
        let ctx = Context::background();
        ctx.cancel.cancel();
        let err = acquire_store_file_lock(&ctx, &path)
            .await
            .expect_err("cancelled");
        assert!(super::super::error::is_cancelled(&err));
    }

    #[tokio::test]
    async fn noop_mode_creates_no_sentinel_and_honours_cancel() {
        let _guard = crate::test_lock::lock().await;
        let restore = seams::set_file_lock_mode_for_tests(StoreFileLockMode::SingleProcessNoop);
        let path = temp_lock_path("creds3.json");
        let lock = acquire_store_file_lock(&Context::background(), &path)
            .await
            .expect("noop acquire");
        drop(lock);
        assert!(
            !lock_path_for(&path).exists(),
            "js/wasm no-op lock must not create a sentinel lockfile"
        );

        let ctx = Context::background();
        ctx.cancel.cancel();
        let err = acquire_store_file_lock(&ctx, &path)
            .await
            .expect_err("cancelled");
        assert!(super::super::error::is_cancelled(&err));
        restore();
    }

    #[tokio::test]
    async fn unsupported_mode_fails_closed() {
        let _guard = crate::test_lock::lock().await;
        let restore = seams::set_file_lock_mode_for_tests(StoreFileLockMode::Unsupported);
        let path = temp_lock_path("creds4.json");
        let err = acquire_store_file_lock(&Context::background(), &path)
            .await
            .expect_err("unsupported");
        assert!(matches!(err, Error::UnsupportedFileLock));
        assert!(
            !lock_path_for(&path).exists(),
            "must not create a sentinel lockfile"
        );
        let _ = Arc::new(0);
        restore();
    }

    #[test]
    fn platform_defaults_are_consistent() {
        // Every mode except js/wasm exposes the host store.
        assert_eq!(
            allow_default_host_store(),
            DEFAULT_FILE_LOCK_MODE != StoreFileLockMode::SingleProcessNoop
        );
    }

    /// Go `lockHelperPathEnv`: when set, this test re-execs the test binary
    /// and the child holds the credentials lock on the given path instead
    /// of running the cross-process scenario.
    const LOCK_HELPER_PATH_ENV: &str = "RUAGENT_TEST_CREDENTIAL_LOCK_PATH";

    /// Go `TestCredentialFileLockAcrossProcesses` (lock_process_test.go):
    /// a second process holds the credentials file lock while this process
    /// attempts `saveIfUnchanged`. Cancellation (via the contention hook)
    /// and a short deadline both abort the wait without touching the file;
    /// once the helper releases, the CAS persists.
    #[tokio::test]
    async fn credential_file_lock_across_processes() {
        use std::sync::Arc;

        use super::super::error::is_cancelled;
        use super::super::store::{self, save_if_unchanged, Credentials};
        use super::super::test_support::{os_file_lock_available, timeout_context, TempCreds};
        use tokio::io::{AsyncBufReadExt, BufReader};

        if !os_file_lock_available() {
            // Go: skip unless defaultFileLockMode == storeFileLockOS.
            return;
        }

        // Helper mode (Go's `os.Getenv(lockHelperPathEnv) != ""` branch):
        // hold the lock, announce it, and block until the parent closes
        // stdin (Go: io.Copy(io.Discard, os.Stdin)).
        if let Ok(helper_path) = std::env::var(LOCK_HELPER_PATH_ENV) {
            if !helper_path.is_empty() {
                let _held = acquire_store_file_lock(
                    &Context::background(),
                    std::path::Path::new(&helper_path),
                )
                .await
                .expect("helper acquires lock");
                // --nocapture is required on the child invocation: libtest
                // captures println! into the test-output pipe by default.
                println!("locked");
                let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
                return;
            }
        }

        let creds = TempCreds::new().await;
        creds
            .write(&Credentials {
                access_token: "before".into(),
                ..Default::default()
            })
            .await;
        let before = std::fs::read(&creds.path).expect("read before");

        // Re-exec this test binary as the lock-holding helper (Go's
        // os.Executable + -test.run). --nocapture keeps the handshake line
        // off libtest's capture pipe.
        let executable = std::env::current_exe().expect("test executable");
        let mut child = tokio::process::Command::new(executable)
            .arg("credential_file_lock_across_processes")
            .arg("--nocapture")
            .env(LOCK_HELPER_PATH_ENV, creds.path.as_os_str())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn helper");

        // libtest writes a leading "\nrunning 1 test\n" to the child's
        // stdout before the test body runs (Go's test binary prints
        // nothing), so scan for the handshake line; EOF means the helper
        // never announced (skipped or failed).
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));
        let mut locked = false;
        let mut line = String::new();
        loop {
            line.clear();
            let read = tokio::time::timeout(Duration::from_secs(15), stdout.read_line(&mut line))
                .await
                .expect("helper stdout activity within 15s")
                .expect("read helper stdout");
            if read == 0 {
                break;
            }
            if line == "locked\n" {
                locked = true;
                break;
            }
        }
        assert!(
            locked,
            "helper never announced \"locked\" (skipped or failed)"
        );

        let next = Credentials {
            access_token: "after".into(),
            ..Default::default()
        };

        // Contended CAS with cancel-on-contend (Go's
        // onFileLockContended = stop): the context cancels on the first
        // contention notification instead of waiting out the 5s budget.
        let ctx = Context::background();
        let cancel_token = ctx.cancel.clone();
        let hook_restore = seams::set_on_file_lock_contended(Arc::new(move || {
            cancel_token.cancel();
        }));
        let err = save_if_unchanged(&ctx, &before, &next)
            .await
            .expect_err("contended save must abort on cancellation");
        hook_restore(); // Go: onFileLockContended = nil
        assert!(is_cancelled(&err), "{err}");

        // Deadline variant (Go context.WithTimeout 100ms → DeadlineExceeded;
        // Rust Contexts model deadlines as cancellation, so the assertion
        // is the same cancelled sentinel either way).
        let deadline_ctx = timeout_context(Duration::from_millis(100));
        let err = save_if_unchanged(&deadline_ctx, &before, &next)
            .await
            .expect_err("contended save must abort on deadline");
        assert!(is_cancelled(&err), "{err}");

        // The file is untouched while the helper holds the lock.
        let stored = std::fs::read(&creds.path).expect("read stored");
        assert_eq!(stored, before, "contended saves must not write");

        // Release the helper: closing stdin ends its drain, it exits, and
        // the lock releases with the process.
        drop(child.stdin.take());
        let status = tokio::time::timeout(Duration::from_secs(15), child.wait())
            .await
            .expect("helper exits after stdin close")
            .expect("helper wait");
        assert!(status.success(), "helper test run failed: {status}");

        save_if_unchanged(&Context::background(), &before, &next)
            .await
            .expect("save succeeds once the helper releases the lock");
        let stored = store::load().await.expect("load");
        assert_eq!(stored.access_token, "after");
    }
}
