//! Port of docker-agent `pkg/model/provider/dmr` — local model runner (DMR).
//! Being ported; see docs/port/model.md ledger.

pub mod available;
pub mod client;
pub mod configure;
pub mod context;
pub mod dmrmodels;
pub mod embed;
pub mod list;
pub mod pull;
pub mod schema;
pub mod unload;

use std::sync::Arc;

use ruagent_core::{Context, Result};

use crate::config::{environment, ModelConfig};
use crate::provider::options::Opt;

/// Go `dmr.NewClient`, shaped for [`crate::provider::adapt`].
pub async fn new_client(
    ctx: Context,
    cfg: ModelConfig,
    env: Arc<dyn environment::Provider>,
    opts: Vec<Opt>,
) -> Result<client::Client> {
    client::Client::new(&ctx, cfg, env, opts).await
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::ffi::OsString;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// Serializes tests that mutate the process environment (Go's `t.Setenv`
    /// does this per test automatically).
    pub fn env_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Sets an env var for the duration of a test, restoring the previous
    /// value on drop (Go `t.Setenv` + cleanup). Callers must hold
    /// [`env_lock`].
    pub struct EnvGuard {
        key: &'static str,
        prev: Option<OsString>,
    }

    impl EnvGuard {
        pub fn set(key: &'static str, value: &str) -> Self {
            let prev = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, prev }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}
