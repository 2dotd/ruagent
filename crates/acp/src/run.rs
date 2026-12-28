//! Port of docker-agent `pkg/acp/run.go` (lines 1-44): the entry point
//! `ruagent serve acp` calls — resolve the agent source, open the SQLite
//! session store, build the ACP agent + connection, then wait for the peer
//! to disconnect (or the context to cancel), joining the shutdown errors.
//!
//! Deviations:
//! - Go `Run` is synchronous and blocks on `select`; the Rust SDK connection
//!   is tokio-driven, so `run` is async and the caller awaits it on a
//!   runtime.
//! - Go's `NewConnection` (elicitation_transport.go:27) wraps the SDK
//!   connection with the elicitation reader/writer and tool-name adapters;
//!   that transport layer is unported (docs/port/acp.md), so `run` binds the
//!   plain SDK `AgentSideConnection` (the seam).
//! - Go's named-return `errors.Join` becomes a collected error list joined
//!   with "; " (anyhow has no join); the deferred order (agent stop, then
//!   store close) is preserved.
//! - Go takes `*config.RuntimeConfig` (nil-able); Rust takes it by value —
//!   `RuntimeConfig::default()` is the empty config, like Go's
//!   `&config.RuntimeConfig{}`.
//! - Go's `NewAgent` wires the `loadTeam` closure inline (agent.go:320-326);
//!   Rust sets it after the `Arc<Agent>` exists because the ACP toolset
//!   registry holds a weak handle back to the agent (registry.rs).

use std::sync::Arc;

use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_configload::config::sources::{self, ResolveOptions};
use ruagent_core::Context;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_runtime::session::store::{SqliteSessionStore, Store};
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::LoadOptions;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::agent::Agent;
use crate::registry::create_toolset_registry;
use crate::sdk::agent::AgentSideConnection;

/// Go `Run` (run.go:16-44). `stdin` is what the agent reads client requests
/// from and `stdout` what it writes responses to, mirroring Go's
/// `(stdin io.Reader, stdout io.Writer)` parameter order; the SDK connection
/// receives them as (peer_input, peer_output).
pub async fn run<W, R>(
    ctx: Context,
    agent_filename: &str,
    stdin: R,
    stdout: W,
    run_config: RuntimeConfig,
    session_db: &str,
) -> anyhow::Result<()>
where
    W: AsyncWrite + Send + Unpin + 'static,
    R: AsyncRead + Send + Unpin + 'static,
{
    tracing::debug!(agent = agent_filename, session_db, "Starting ACP server");

    // Go: sources.Resolve(agentFilename, nil)
    let agent_source = sources::resolve(agent_filename, None, &ResolveOptions::default())?;

    // Go: sqlitestore.New(ctx, sessionDB) — ":memory:" is SQLite's
    // special-cased in-memory filename, so open() covers Go's driver path
    // (the migration-recovery dance in Go's New is the store's concern).
    let sess_store = Arc::new(
        SqliteSessionStore::open(session_db)
            .map_err(|e| anyhow::anyhow!("creating session store: {e}"))?,
    );

    let acp_agent = Arc::new(Agent::new(
        Some(agent_source.clone()),
        run_config.clone_config(),
        sess_store.clone(),
    ));

    // Go: NewAgent's inline loadTeam closure (agent.go:320-326) —
    // teamloader.LoadWithConfig with the defaults plus the ACP toolset
    // registry. The registry holds a weak handle back to the agent, so it
    // is built from the Arc here rather than inside Agent::new.
    //
    // The loader's future is not Send (it holds `&dyn Fn() -> ModelConfig`
    // across await points — teamloader loader.rs:661; the CLI's LoadFuture
    // is likewise !Send), while the SDK Agent trait requires Send futures.
    // The closure therefore bridges the load onto a worker thread and
    // returns the oneshot receiver; NewSession is rare, so a thread per
    // session load is acceptable.
    let toolset_registry = create_toolset_registry(&acp_agent);
    if !acp_agent.set_load_team(move |ctx, working_dir| {
        // Clone before moving into the worker: the closure is Fn, so
        // each call captures fresh clones.
        let source = agent_source.clone();
        let run_config = run_config.clone_config();
        let registry = toolset_registry.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("acp-load-team".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("acp load-team worker runtime");
                let result = runtime.block_on(async move {
                    // Go's LoadWithConfig reads a.runtimeConfig(ctx)
                    // (agent.go:325); agent.rs injects the effective config
                    // (auth reload included) as a context value, so prefer
                    // it over the captured original.
                    let config = match ctx.value::<RuntimeConfig>() {
                        Some(rc) => rc.clone_config(),
                        None => run_config.clone_config(),
                    };
                    let opts = LoadOptions::new()
                        .with_working_dir(working_dir)
                        .with_toolset_registry(registry)
                        .with_provider_registry(Some(new_default_registry()));
                    load_with_config(&ctx, &source, &config, opts).await
                });
                // Receiver gone: the caller stopped waiting; drop the result.
                let _ = tx.send(result);
            })
            .expect("spawn acp load-team worker");
        Box::pin(async move {
            rx.await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("acp load-team worker dropped")))
        })
    }) {
        return Err(anyhow::anyhow!("load_team configured twice"));
    }

    // Go: conn := acpAgent.NewConnection(stdout, stdin) — the elicitation
    // transport wrapper is unported (module docs); plain SDK connection.
    // Go SetAgentConnection (agent.go:332-335) hands the agent the outbound
    // side so prompt turns can stream session updates.
    let conn = Arc::new(AgentSideConnection::new(acp_agent.clone(), stdout, stdin));
    acp_agent.set_agent_connection(&conn);

    // Go: select { <-ctx.Done(): return ctx.Err(); <-conn.Done(): return nil }.
    // Deviation: CancellationToken carries no deadline, so the cancel branch
    // answers with the crate's ErrCancelled instead of context.Canceled vs
    // context.DeadlineExceeded.
    tracing::debug!("acp started, waiting for conn");
    let conn_done = conn.done();
    let result = tokio::select! {
        _ = ctx.cancel.cancelled() => {
            Err(anyhow::Error::new(ruagent_core::Error::Cancelled))
        }
        _ = conn_done.cancelled() => Ok(()),
    };

    // Go's deferred joins (LIFO): agent.Stop first, then the store Close,
    // then retErr.
    let mut errors: Vec<anyhow::Error> = Vec::new();
    if let Err(e) = result {
        errors.push(e);
    }
    if let Err(e) = acp_agent.stop(&ctx).await {
        errors.push(anyhow::Error::new(e));
    }
    if let Err(e) = sess_store.close().await {
        errors.push(anyhow::Error::new(e));
    }
    if errors.is_empty() {
        return Ok(());
    }
    Err(anyhow::anyhow!(
        "{}",
        errors
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("; ")
    ))
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod run_tests;
