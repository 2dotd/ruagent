//! Synchronous `env` lookups for the expanders.
//!
//! Go's `environment.Provider.Get` is synchronous and the expanders read
//! `env.X` lazily from inside the JS engine. The Rust provider is async, so
//! each read runs on a short-lived runtime on another thread; that also
//! works when the caller is itself inside a Tokio runtime.

use std::sync::Arc;

use ruagent_core::Context;

use crate::environment::Provider;

/// Value of `name` (empty when unset, like Go's ignored `ok`).
pub(crate) fn env_get(ctx: &Context, env: &Arc<dyn Provider>, name: &str) -> String {
    let (ctx, env, name) = (ctx.clone(), env.clone(), name.to_owned());
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .and_then(|rt| rt.block_on(env.get(&ctx, &name)))
    })
    .join()
    .ok()
    .flatten()
    .unwrap_or_default()
}

#[cfg_attr(not(feature = "js"), allow(dead_code))]
pub(crate) fn env_lookup(
    ctx: &Context,
    env: Arc<dyn Provider>,
) -> Arc<dyn Fn(&str) -> String + Send + Sync> {
    let ctx = ctx.clone();
    Arc::new(move |name| env_get(&ctx, &env, name))
}
