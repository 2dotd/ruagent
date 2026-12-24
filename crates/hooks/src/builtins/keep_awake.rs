//! Port of `builtins/keep_awake.go`. The OS sleep inhibitor (Go
//! `rumpl/keepawake`) has no Rust port; the embedder supplies [`Acquire`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use ruagent_core::context::Context;

use super::{AutoInjector, BuiltinResult};
use crate::config::{builtin_hook, Config};
use crate::handler::{builtin_fn, Registry};
use crate::types::{EventType, Input};

pub const KEEP_AWAKE: &str = "keep_awake";

/// Releases an acquired inhibitor.
pub type Release = Box<dyn FnOnce() -> anyhow::Result<()> + Send>;
/// Acquires the OS sleep inhibitor.
pub type Acquire = Arc<dyn Fn(Context) -> BoxFuture<'static, anyhow::Result<Release>> + Send + Sync>;

pub(crate) struct KeepAwake {
    pub(crate) enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    pub(crate) acquire: Acquire,
    pub(crate) releases: Mutex<HashMap<String, Release>>,
}

impl AutoInjector for KeepAwake {
    fn auto_inject(&self, cfg: &mut Config) {
        cfg.session_start.push(builtin_hook(KEEP_AWAKE, &[]));
        cfg.session_end.push(builtin_hook(KEEP_AWAKE, &[]));
    }
}

impl KeepAwake {
    pub(crate) async fn hook(&self, ctx: Context, input: &Input) -> BuiltinResult {
        if input.session_id.is_empty() {
            return Ok(None);
        }
        if input.hook_event_name == EventType::SESSION_START {
            let held = self.releases.lock().unwrap().contains_key(&input.session_id);
            if held || !(self.enabled)() {
                return Ok(None);
            }
            let release = (self.acquire)(ctx).await?;
            let mut releases = self.releases.lock().unwrap();
            if releases.contains_key(&input.session_id) {
                // Raced with a concurrent start for the same session.
                drop(releases);
                release()?;
                return Ok(None);
            }
            releases.insert(input.session_id.clone(), release);
        } else if input.hook_event_name == EventType::SESSION_END {
            let release = self.releases.lock().unwrap().remove(&input.session_id);
            if let Some(release) = release {
                release()?;
            }
        }
        Ok(None)
    }
}

/// Without an OS inhibitor this only logs; see the module docs.
fn noop_acquire() -> Acquire {
    Arc::new(|_| {
        Box::pin(async {
            tracing::debug!("keep_awake: no OS sleep inhibitor available; continuing without one");
            Ok(Box::new(|| Ok(())) as Release)
        })
    })
}

/// Go `RegisterKeepAwake`: `enabled` is read at session_start so preference
/// changes apply without rebuilding the runtime. `acquire: None` uses a no-op.
pub fn register_keep_awake(
    r: &Registry,
    enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    acquire: Option<Acquire>,
) -> anyhow::Result<Arc<dyn AutoInjector>> {
    let b = Arc::new(KeepAwake {
        enabled,
        acquire: acquire.unwrap_or_else(noop_acquire),
        releases: Mutex::new(HashMap::new()),
    });
    let hb = b.clone();
    r.register_builtin(
        KEEP_AWAKE,
        builtin_fn(move |ctx, input, _| {
            let b = hb.clone();
            async move { b.hook(ctx, &input).await }
        }),
    )?;
    Ok(b)
}
