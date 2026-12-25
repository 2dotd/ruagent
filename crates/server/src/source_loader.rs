//! Port of `pkg/server/source_loader.go`: a caching decorator around every
//! agent config source in API-server mode. `NewSessionManager` wraps every
//! source in a [`SourceLoader`], so the decorator must stay transparent to
//! callers that look for the encrypted-config capability (teamloader adopts
//! it into `RuntimeConfig.EncryptedConfig` for the models gateway).

use std::sync::{Arc, RwLock};
use std::time::Duration;

use ruagent_configload::config::{DynSource, EncryptedConfigSource, Source};
use ruagent_configload::error::{Error, Result};
use ruagent_core::Context;
use tracing::warn;

/// Go `sourceRetrySchedule`: backoff delays for a failed startup load.
pub const SOURCE_RETRY_SCHEDULE: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(15),
    Duration::from_secs(70),
];

/// Go `sourceLoader`.
pub struct SourceLoader {
    inner: DynSource,
    refresh_interval: Duration,
    state: RwLock<State>,
}

#[derive(Default)]
struct State {
    data: Vec<u8>,
    /// Go stores the error value; `configload::Error` is not `Clone`, so the
    /// rendered text is kept. For the crate's `Message` variant the text
    /// round-trips exactly through [`Error::msg`].
    err: Option<String>,
}

impl SourceLoader {
    /// Go `newSourceLoader`: performs the initial load inline, then spawns
    /// the startup-retry loop when it failed and the refresh loop when
    /// `refresh_interval > 0`.
    pub async fn new(ctx: &Context, inner: DynSource, refresh_interval: Duration) -> Arc<Self> {
        let sl = Arc::new(Self {
            inner,
            refresh_interval,
            state: RwLock::new(State::default()),
        });

        sl.load(ctx).await;

        if sl.has_error() {
            let (sl2, ctx2) = (Arc::clone(&sl), ctx.clone());
            tokio::spawn(async move { sl2.retry_startup(&ctx2).await });
        }

        if refresh_interval > Duration::ZERO {
            let (sl2, ctx2) = (Arc::clone(&sl), ctx.clone());
            tokio::spawn(async move { sl2.refresh_loop(&ctx2).await });
        }

        sl
    }

    /// Go `load`: reads the inner source. On error it only logs and keeps
    /// previous data; the error is recorded only when no data has been
    /// loaded yet, so a failed refresh never shadows a good cache.
    async fn load(&self, ctx: &Context) {
        let result = self.inner.read(ctx).await;

        let mut g = self.lock();

        match result {
            Ok(data) => {
                g.data = data;
                g.err = None;
            }
            Err(e) => {
                warn!(source = %self.inner.name(), error = %e, "Failed to refresh source");
                // Only update error if we don't have data yet
                if g.data.is_empty() {
                    g.err = Some(e.to_string());
                }
            }
        }
    }

    fn lock(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    fn has_error(&self) -> bool {
        self.state.read().unwrap_or_else(|e| e.into_inner()).err.is_some()
    }

    /// Go `retryStartup`: walks [`SOURCE_RETRY_SCHEDULE`], giving up after
    /// the last delay (or when `ctx` is cancelled).
    async fn retry_startup(&self, ctx: &Context) {
        for delay in SOURCE_RETRY_SCHEDULE {
            tokio::select! {
                _ = ctx.cancel.cancelled() => return,
                _ = tokio::time::sleep(delay) => {}
            }

            self.load(ctx).await;
            if !self.has_error() {
                return;
            }
        }
    }

    /// Go `refreshLoop`: re-reads the source every `refresh_interval` until
    /// `ctx` is cancelled.
    async fn refresh_loop(&self, ctx: &Context) {
        // Go `time.NewTicker`: the first tick lands one interval after
        // creation; a slow load drops ticks rather than bursting, and the
        // schedule stays aligned to the original ticks — tokio's `Skip`
        // behaviour matches (unlike `Delay`, which drifts).
        let start = tokio::time::Instant::now() + self.refresh_interval;
        let mut ticker = tokio::time::interval_at(start, self.refresh_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = ctx.cancel.cancelled() => return,
                _ = ticker.tick() => self.load(ctx).await,
            }
        }
    }
}

#[async_trait::async_trait]
impl Source for SourceLoader {
    fn name(&self) -> String {
        self.inner.name()
    }

    fn parent_dir(&self) -> String {
        self.inner.parent_dir()
    }

    /// Go `Read`: serves the cache; never touches the inner source.
    async fn read(&self, _ctx: &Context) -> Result<Vec<u8>> {
        let g = self.state.read().unwrap_or_else(|e| e.into_inner());
        match &g.err {
            Some(msg) => Err(Error::msg(msg.clone())),
            None => Ok(g.data.clone()),
        }
    }

    /// Go `var _ config.EncryptedConfigSource = (*sourceLoader)(nil)`: the
    /// decorator must keep satisfying the capability interface itself —
    /// dropping it would silently stop teamloader from forwarding the agent
    /// config envelope to the models gateway rather than fail to build.
    fn as_encrypted_config_source(&self) -> Option<&dyn EncryptedConfigSource> {
        Some(self)
    }
}

/// Go `sourceLoader.EncryptedConfig`: reads through to the inner source
/// rather than caching — the envelope is refreshed by the very same `Read`
/// the refresh loop performs, so a tag repushed under a new signature is
/// picked up without a restart. Returns "" when the inner source does not
/// support the capability.
impl EncryptedConfigSource for SourceLoader {
    fn encrypted_config(&self) -> String {
        self.inner
            .as_encrypted_config_source()
            .map_or(String::new(), |ecs| ecs.encrypted_config())
    }
}

#[cfg(test)]
mod tests;