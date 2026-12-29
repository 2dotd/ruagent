//! Port of docker-agent `chatserver.Run` (server.go:115) over the
//! [`TeamLoader`](crate::mcp::serveteam::TeamLoader) seam: load the team once
//! (resolving the serve safety policy), build the router and serve until the
//! context is cancelled. Additive: [`server::run`](super::server::run) keeps
//! its pre-check-only behaviour for existing callers.

use std::sync::Arc;

use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::LocalRuntime;
use ruagent_runtime::session::working_dir::capture_local_working_dir;
use ruagent_runtime::team::Team;
use ruagent_teamloader::servesafety::Resolved;

use super::agent::new_agent_policy;
use super::conversation_lock::ConversationLockSet;
use super::conversations::ConversationStore;
use super::runtime_pool::{RuntimeAdapter, RuntimeFactory, RuntimePool, RuntimeRunner};
use super::server::{conversation_ttl, new_router, Options, Server};
use crate::mcp::serveteam::{self, TeamLoader};

fn other(e: impl std::fmt::Display) -> Error {
    Error::Other(anyhow::anyhow!("{e}"))
}

/// Go `newRuntimePool(ctx, team, maxIdle)`: one `LocalRuntime` per agent.
pub fn local_runtime_factory(team: Arc<Team>) -> RuntimeFactory {
    Arc::new(move |agent: &str| {
        let rt = LocalRuntime::builder((*team).clone())
            .with_current_agent(agent.to_string())
            .build()?;
        Ok(Arc::new(RuntimeAdapter(Arc::new(rt))) as Arc<dyn RuntimeRunner>)
    })
}

/// Go `chatserver.Run`.
#[allow(clippy::too_many_arguments)]
pub async fn run_with_loader(
    ctx: &Context,
    agent_filename: &str,
    opts: &Options,
    cfg: &RuntimeConfig,
    loader: &dyn TeamLoader,
    on_safety_policy: Option<&(dyn Fn(Resolved) + Send + Sync)>,
    listener: tokio::net::TcpListener,
) -> Result<()> {
    let mut loaded = serveteam::load(
        ctx,
        agent_filename,
        &opts.agent_name,
        cfg,
        &opts.cli_safety,
        on_safety_policy,
        loader,
    )
    .await
    .map_err(other)?;
    let result = serve_loaded(ctx, &loaded, opts, cfg, listener).await;
    loaded.stop(ctx);
    result
}

async fn serve_loaded(
    ctx: &Context,
    loaded: &serveteam::Loaded,
    opts: &Options,
    cfg: &RuntimeConfig,
    listener: tokio::net::TcpListener,
) -> Result<()> {
    let policy = new_agent_policy(
        loaded.team.agent_names(),
        &loaded.agent_name,
        !opts.agent_name.is_empty(),
    );
    let working_dir = capture_local_working_dir(&cfg.working_dir)?;
    let server = Arc::new(Server {
        policy,
        safety: loaded.safety.policy,
        conversations: ConversationStore::new(
            usize::try_from(opts.conversations_max_sessions.max(0)).unwrap_or(0),
            conversation_ttl(opts),
        ),
        conversation_locks: ConversationLockSet::new(),
        runtimes: RuntimePool::new(
            local_runtime_factory(loaded.team.clone()),
            opts.max_idle_runtimes,
        ),
        working_dir,
        terminal_gate: None,
    });
    let router = new_router(server, opts);
    let cancel = ctx.cancel.clone();
    axum::serve(listener, router)
        .with_graceful_shutdown(async move { cancel.cancelled().await })
        .await
        .map_err(other)
}
