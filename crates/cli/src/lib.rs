//! ruagent command-line interface: port of docker-agent `main.go` + `cmd/root`.
//! See `docs/port/cli.md` for the Go → Rust mapping and the test ledger.

pub mod cmd;
pub mod compat;
pub mod error;
pub mod runner;
pub mod selfupdate;

// Layout v2 moved these modules to their owning crates. They are compiled in
// from there until `ruagent-support` exports `version` and `ruagent-platform`
// exports `userconfig`; then these become `pub use ruagent_xxx::module`.
#[path = "../../platform/src/userconfig/mod.rs"]
pub mod userconfig;
#[path = "../../support/src/version/mod.rs"]
pub mod version;

pub use cmd::root::{execute, execute_with_context, Io, Stdin};
pub use error::{CliError, StatusError};

/// Crate-wide lock serializing tests that mutate process-global state
/// (`paths` config/data/cache dir overrides, env vars). Mirrors
/// `ruagent-platform`'s `test_lock` (commit e0ec4ab): this crate compiles
/// `platform/src/userconfig/mod.rs` in via `#[path]` and its tests reference
/// `crate::test_lock`, so the lock must exist at this crate's root too.
#[cfg(test)]
pub(crate) mod test_lock {
    use tokio::sync::{Mutex, MutexGuard};

    static LOCK: Mutex<()> = Mutex::const_new(());

    /// Async entry point (for `#[tokio::test]`).
    pub async fn lock() -> MutexGuard<'static, ()> {
        LOCK.lock().await
    }

    /// Blocking entry point for plain `#[test]`s. Must never be called from
    /// an async context (tokio requirement).
    pub fn lock_blocking() -> MutexGuard<'static, ()> {
        LOCK.blocking_lock()
    }

    /// `None` while the lock is held by another test.
    pub fn try_lock() -> Option<MutexGuard<'static, ()>> {
        LOCK.try_lock().ok()
    }
}

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests {
    /// Port of ruagent-platform's `global_state_mutators_share_one_lock`
    /// (crates/platform/src/lib.rs); the environment-delegate half is omitted
    /// because the cli crate has no environment::testutil. The `#[path]`-
    /// included userconfig tests and this crate's env/dir-mutating tests must
    /// serialize on the one crate-wide lock, or a config dir resolves
    /// mid-test to another module's temp dir.
    #[tokio::test]
    async fn global_state_mutators_share_one_lock() {
        let held = crate::test_lock::lock().await;
        assert!(
            crate::userconfig::test_lock::try_lock().is_none(),
            "userconfig::test_lock must serialize on the crate-wide lock"
        );
        drop(held);
    }
}
