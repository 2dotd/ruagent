//! Shared pieces of the cargo examples (`examples/*.rs`), ported from
//! docker-agent `examples/golibrary/*`, `examples/chat`, `examples/mcp-events`
//! and `examples/mcp-skills`. See `docs/port/examples.md`.
//!
//! The examples are thin `main`s; logic that Go tests (or that is worth
//! testing without a model) lives here so `cargo test` exercises it.

pub mod chat;
pub mod mcp_events;
pub mod mcp_skills;
pub mod renderer;

use ruagent_core::Context;

/// Go `signal.NotifyContext(ctx, SIGINT, SIGTERM)`: a context cancelled on
/// Ctrl-C (and SIGTERM on unix).
pub fn notify_context() -> Context {
    let ctx = Context::background();
    let token = ctx.cancel.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let Ok(mut term) = signal(SignalKind::terminate()) else {
                let _ = tokio::signal::ctrl_c().await;
                token.cancel();
                return;
            };
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        token.cancel();
    });
    ctx
}

/// Go `environment.NewDefaultProvider()` as the model crate's env trait.
///
/// Deviation: `ruagent_model` still keeps a ctx-less mirror of
/// `environment.Provider`, so the platform default chain is bridged here
/// (same pattern as teamloader's `ModelEnvBridge`).
pub fn default_env(
    ctx: &Context,
) -> std::sync::Arc<dyn ruagent_model::config::environment::Provider> {
    std::sync::Arc::new(EnvBridge {
        ctx: ctx.clone(),
        inner: std::sync::Arc::new(ruagent_platform::environment::new_default_provider()),
    })
}

struct EnvBridge {
    ctx: Context,
    inner: ruagent_platform::environment::DynProvider,
}

#[async_trait::async_trait]
impl ruagent_model::config::environment::Provider for EnvBridge {
    async fn get(&self, name: &str) -> Option<String> {
        self.inner.get(&self.ctx, name).await
    }
}

/// Go `&latest.ModelConfig{Provider: provider, Model: model}`.
pub fn model_config(provider: &str, model: &str) -> ruagent_model::config::ModelConfig {
    ruagent_model::config::ModelConfig {
        provider: provider.into(),
        model: model.into(),
        ..Default::default()
    }
}

/// Content of the last message of a run (Go
/// `messages[len(messages)-1].Message.Content`); empty for an empty run.
pub fn last_content(messages: &[ruagent_runtime::session::Message]) -> &str {
    messages
        .last()
        .map(|m| m.message.content.as_str())
        .unwrap_or_default()
}
