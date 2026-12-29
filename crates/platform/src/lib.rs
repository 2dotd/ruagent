//! Platform services below `ruagent-model` (layout v2, see PORTING.md).
//! `httpclient`, `modelsdev`, `modelinfo`, `catalog`, `chatgpt` are owned by
//! ru-model; `environment` by ru-config; `userconfig` by ru-cli; the rest by
//! ru-platform-b. Commented modules are enabled once their owner creates the dir.
//!
//! `catalog` ports `pkg/model/provider/catalog`: Go's `modelinfo` imports it,
//! so it must sit at or below this crate to keep the DAG acyclic.

pub mod attachment;
pub mod cache;
pub mod catalog;
pub mod chatgpt;

/// Crate-wide lock serializing tests that mutate process-global state
/// (`paths` config/data/cache dir overrides, env vars). Every such test in
/// this crate must hold it — module-local locks let tests interleave and
/// stomp each other's overrides (regression test below).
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
pub mod desktop;
pub mod environment;
pub mod evaluator;
// pub mod harness;
pub mod httpclient;
pub mod hubauth;
// pub mod js;
pub mod modelinfo;
pub mod modelsdev;
pub mod promptattach;
pub mod telemetry;
pub mod upstream;
pub mod userconfig;
pub mod useragent;
pub mod workspacemedia;

#[cfg(test)]
mod tests {
    use super::test_lock;
    use std::time::Duration;

    /// `environment::testutil` and `userconfig::test_lock` both mutate the
    /// process-global `paths` overrides (and env vars), so they must
    /// serialize on the one crate-wide lock. Module-local locks let the two
    /// modules interleave and flake (config dir resolved mid-test to the
    /// other module's temp dir).
    #[tokio::test]
    async fn global_state_mutators_share_one_lock() {
        let held = test_lock::lock().await;

        // The environment delegate must be contended, not a separate lock.
        let env_blocks = tokio::time::timeout(
            Duration::from_millis(100),
            crate::environment::testutil::global_lock(),
        )
        .await
        .is_err();
        assert!(
            env_blocks,
            "environment::testutil::global_lock must serialize on the crate-wide lock"
        );

        // The userconfig delegate must be contended, not a separate lock.
        assert!(
            crate::userconfig::test_lock::try_lock().is_none(),
            "userconfig::test_lock must serialize on the crate-wide lock"
        );

        drop(held);
    }
}
