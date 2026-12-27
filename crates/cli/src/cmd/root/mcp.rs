//! Port of the execution half of `cmd/root/mcp.go` (`runMCPCommand` past
//! flag validation, `runAttach`, `resolveAttachTarget` and the attach error
//! formatters). The flag surface and pre-dispatch validation live in
//! [`super::serve::McpCmd`]; this module wires the three transports to the
//! ported serve-side servers (`ruagent_serve::mcp`) and resolves `--attach`
//! targets through the run registry.
//!
//! Go seams carried over 1:1 (see [`McpWiring`]):
//! - `mcpFlags.runRegistry` → [`AttachRuns`] (production: the process-wide
//!   [`RunRegistry`]);
//! - `mcpFlags.startAttach` → [`StartAttach`] (production:
//!   `mcp.StartAttachStdio`).
//!
//! Deviations (documented in `docs/port/cli.md`):
//! - Go's `newListener` serves `unix://`, `npipe://` and `fd://` addresses
//!   too; the serve-side HTTP MCP server takes a std [`std::net::TcpListener`],
//!   so only TCP addresses bind here and the other schemes fail with a clear
//!   error.
//! - Go prints the listening line and the resolved safety policy to
//!   `cmd.OutOrStdout()`; here they go to the process stdout (the borrowed
//!   `Io` writer is not `Send`, `HTTPOptions::out` requires `Send`).
//! - Go's telemetry hooks (`telemetry.TrackCommand*`) have no cli counterpart.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_configload::config::source::DynSource;
use ruagent_core::Context;
use ruagent_serve::mcp::attach::{live_attach_sessions, resolve_attach_session, start_attach_stdio};
use ruagent_serve::mcp::server::{start_http_server, start_mcp_server, HTTPOptions};
use ruagent_serve::mcp::serveteam::{LoadedTeam, TeamLoader};
use ruagent_support::runregistry::{Error as RegistryError, Record};
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::LoadOptions;
use ruagent_teamloader::servesafety::Resolved;

use super::flags::RuntimeConfig;
use super::run_exec::loader_runtime_config;
use super::serve::{ATTACH_LATEST, McpCmd};
use crate::error::{CliError, Result};

/// Go `config.RuntimeConfig` (the loader's), distinct from the CLI flag slice.
use ruagent_configload::config::runtime::RuntimeConfig as LoaderRuntimeConfig;

/// Go `runregistry.Registry`, aliased to keep the seam trait unambiguous.
use ruagent_support::runregistry::Registry as RunRegistry;

/// Go `attachDiscoveryTimeout`: bounds how long `--attach` spends discovering
/// the live sessions of every registered run. A TUI suspended with Ctrl+Z
/// (SIGSTOP) keeps its registry record and its listener, but the stopped
/// process cannot answer HTTP; probing the runs concurrently under one short
/// deadline keeps such an unrelated stalled run from delaying the attach.
const ATTACH_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// seams (Go `mcpFlags.runRegistry` / `mcpFlags.startAttach`)
// ---------------------------------------------------------------------------

/// Go `attachRuns`: the subset of the run registry the `--attach` lookup
/// needs. [`RunRegistry`] is the production implementation; tests inject an
/// in-memory fake so the CLI lookup never reads the user's real registry.
pub trait AttachRuns: Send + Sync {
    /// Go `attachRuns.Find`.
    fn find(&self, target: &str) -> std::result::Result<Record, RegistryError>;
    /// Go `attachRuns.List`.
    fn list(&self) -> std::result::Result<Vec<Record>, RegistryError>;
}

impl AttachRuns for RunRegistry {
    fn find(&self, target: &str) -> std::result::Result<Record, RegistryError> {
        RunRegistry::find(self, target)
    }
    fn list(&self) -> std::result::Result<Vec<Record>, RegistryError> {
        RunRegistry::list(self)
    }
}

/// Go `mcpFlags.startAttach`: runs the attach proxy once the target is
/// resolved. The production implementation is [`AttachStdio`]
/// (`mcp.StartAttachStdio`); tests inject a recorder so the advertised
/// command can be executed without starting a stdio server.
#[async_trait]
pub trait StartAttach: Send + Sync {
    /// Go `f.startAttach(ctx, addr, sessionID)`.
    async fn start(&self, ctx: &Context, addr: &str, session_id: &str) -> Result<()>;
}

/// Go `mcp.StartAttachStdio`.
pub struct AttachStdio;

#[async_trait]
impl StartAttach for AttachStdio {
    async fn start(&self, ctx: &Context, addr: &str, session_id: &str) -> Result<()> {
        start_attach_stdio(ctx, addr, session_id)
            .await
            .map_err(CliError::Other)
    }
}

/// The `mcpFlags` seams the tests inject (Go `newMCPCmd(opts...)`); the
/// production dispatch runs [`McpWiring::default`].
#[derive(Default)]
pub struct McpWiring {
    /// Go `f.runRegistry`; `None` → `runregistry.Default()`.
    pub attach_runs: Option<Arc<dyn AttachRuns>>,
    /// Go `f.startAttach`; `None` → [`AttachStdio`].
    pub start_attach: Option<Arc<dyn StartAttach>>,
}

// ---------------------------------------------------------------------------
// production team loader (Go `teamloader.Load`)
// ---------------------------------------------------------------------------

/// Go `teamloader.Load`: the production [`TeamLoader`] for `serve mcp`. The
/// loaded team carries both safety fields the serve-side seam needs (Go
/// `team.RuntimeSafety()` / `agent.Safety()`).
pub struct ServeTeamLoader;

#[async_trait]
impl TeamLoader for ServeTeamLoader {
    async fn load(
        &self,
        ctx: &Context,
        source: DynSource,
        cfg: &LoaderRuntimeConfig,
    ) -> std::result::Result<LoadedTeam, String> {
        // `load_with_config`'s future is not `Send`: the pipeline holds a
        // non-`Sync` auto-model closure (`&dyn Fn() -> ModelConfig`) across
        // awaits (teamloader `resolve_models`). The trait's future must be
        // `Send`, so the load runs on a dedicated thread with its own
        // current-thread runtime and hands the result back through a oneshot
        // (Go needs no such bridge: goroutine scheduling has no Send bound).
        let ctx = ctx.clone();
        let cfg = cfg.clone_config();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(Err(format!("building loader runtime: {e}")));
                    return;
                }
            };
            let result = rt
                .block_on(load_with_config(&ctx, &source, &cfg, LoadOptions::new()))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
        });
        let result = rx
            .await
            .map_err(|e| format!("loader thread dropped: {e}"))??;
        let team = result
            .team
            .ok_or_else(|| "team loader returned no team".to_string())?;
        let runtime_safety = team.runtime_safety().0.clone();
        let mut agent_safety = BTreeMap::new();
        for name in team.agent_names() {
            if let Ok(agent) = team.agent(&name) {
                agent_safety.insert(name, agent.safety().0);
            }
        }
        Ok(LoadedTeam::new(team, runtime_safety, agent_safety))
    }
}

// ---------------------------------------------------------------------------
// dispatch (Go `runMCPCommand` execution, past `McpCmd::validate`)
// ---------------------------------------------------------------------------

/// Go's cobra `RunE` is synchronous while the MCP servers are async; same
/// pattern as `run_exec`: build a runtime here and block on the dispatch.
pub(crate) fn run_mcp(c: McpCmd, rc: RuntimeConfig, wiring: &McpWiring) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(CliError::Io)?;
    rt.block_on(run_mcp_async(c, rc, wiring))
}

/// Go `runMCPCommand` after validation: `--attach` proxies a running run,
/// otherwise an agent file is served over stdio or streamable HTTP. Assumes
/// [`McpCmd::validate`] has run (it guarantees the agent file on this path).
pub(crate) async fn run_mcp_async(c: McpCmd, rc: RuntimeConfig, wiring: &McpWiring) -> Result<()> {
    let ctx = Context::background();

    if !c.attach.is_empty() {
        return run_attach(&ctx, &c, wiring).await;
    }

    let Some(agent_file) = c.agent_file.clone() else {
        return Err(CliError::usage("agent file is required (or use --attach)"));
    };

    // Go `&f.runConfig` carries the MCP tool-name/keep-alive overrides.
    let mut loader_cfg = loader_runtime_config(&rc)?;
    loader_cfg.mcp_tool_name = c.tool_name.clone();
    loader_cfg.mcp_keep_alive = c.mcp_keepalive;
    let loader = ServeTeamLoader;

    if !c.http {
        // Go `mcp.StartMCPServer`.
        start_mcp_server(&ctx, &agent_file, &c.agent, &loader_cfg, &loader)
            .await
            .map_err(CliError::Other)?;
        return Ok(());
    }

    // Go `newListener` + `mcp.StartHTTPServer`.
    let listener = new_mcp_listener(&c.listen)?;
    let on_safety_policy: Arc<dyn Fn(Resolved) + Send + Sync> = Arc::new(|resolved| {
        // Go `fmt.Fprintf(cmd.OutOrStdout(), ...)`: write errors ignored.
        let mut out = StdoutOut;
        let _ = writeln!(
            out,
            "Tool safety policy: {} (source: {})",
            resolved.policy.as_str(),
            resolved.source.as_str()
        );
    });
    let options = HTTPOptions {
        cli_safety: c.safety.clone(),
        auth_token: c.auth_token.clone(),
        out: Some(Box::new(StdoutOut)),
        on_safety_policy: Some(on_safety_policy),
    };
    start_http_server(
        &ctx,
        &agent_file,
        &c.agent,
        &loader_cfg,
        listener,
        options,
        &loader,
    )
    .await
    .map_err(CliError::Other)?;
    Ok(())
}

/// Go `runAttach`: resolve the target, then run the proxy (or the test seam).
async fn run_attach(ctx: &Context, c: &McpCmd, wiring: &McpWiring) -> Result<()> {
    let runs: Arc<dyn AttachRuns> = wiring
        .attach_runs
        .clone()
        .unwrap_or_else(|| Arc::new(RunRegistry::default()));
    let (addr, session_id) = resolve_attach_target(ctx, runs.as_ref(), &c.attach).await?;
    match &wiring.start_attach {
        Some(start) => start.start(ctx, &addr, &session_id).await,
        None => AttachStdio.start(ctx, &addr, &session_id).await,
    }
}

/// Go `newListener` (TCP half): the serve-side HTTP MCP server takes a std
/// [`std::net::TcpListener`], so only TCP addresses bind here (module-doc
/// deviation for `unix://`/`npipe://`/`fd://`).
fn new_mcp_listener(addr: &str) -> Result<std::net::TcpListener> {
    let tcp = addr.strip_prefix("tcp://").unwrap_or(addr);
    if tcp.contains("://") {
        return Err(CliError::usage(format!(
            "serve mcp --http supports TCP listen addresses only; {addr:?} is not supported yet"
        )));
    }
    std::net::TcpListener::bind(tcp)
        .map_err(|e| CliError::Runtime(format!("failed to listen on {addr}: {e}")))
}

/// Go `cmd.OutOrStdout()`: the process stdout handle (`std::io::Stdout` is a
/// `Send` handle, unlike the borrowed `Io` writer).
struct StdoutOut;

impl Write for StdoutOut {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::io::stdout().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stdout().flush()
    }
}

// ---------------------------------------------------------------------------
// attach target resolution (Go `resolveAttachTarget` and friends)
// ---------------------------------------------------------------------------

/// A live tab resolved on a discovered run. Go `attachSession`.
#[derive(Clone)]
struct AttachSession {
    addr: String,
    session_id: String,
}

/// Go `resolveAttachTarget`: maps a `--attach` value to the control-plane
/// address of the live run that serves it and the session ID the MCP proxy
/// should drive.
///
/// A pid, an http(s) address, or an empty/"latest" target discovers a run
/// through the registry; the session is then resolved inside that run: its
/// recorded initial session while that is still attached, the only live
/// session when the initial tab was closed, or a clear error listing the
/// candidates.
///
/// A session ID selects that live session. A run's registry record only
/// stores the session the run started with, so a TUI tab spawned after
/// startup is not on any record. The lookup therefore resolves the ID
/// against the attached sessions of every live run, which is what makes
/// "serve mcp --attach=<spawned-tab-id>" work. An explicitly selected
/// session that is attached nowhere fails clearly instead of being silently
/// redirected to another tab.
pub(crate) async fn resolve_attach_target(
    ctx: &Context,
    runs: &dyn AttachRuns,
    target: &str,
) -> Result<(String, String)> {
    let target = target.trim();
    let target = if target == ATTACH_LATEST { "" } else { target };

    if !attach_target_is_session_id(target) {
        let rec = runs
            .find(target)
            .map_err(|e| CliError::Runtime(e.to_string()))?;
        let session_id = resolve_attach_session(ctx, &rec.addr, &rec.session_id, false)
            .await
            .map_err(CliError::Other)?;
        return Ok((rec.addr, session_id));
    }

    resolve_explicit_attach_session(ctx, runs, target).await
}

/// Go `resolveExplicitAttachSession`: resolves an explicitly named session ID
/// against the live tabs of every discovered run.
///
/// A run's registry record only names the session the run started with, and
/// that ID may contain (or be contained by) another tab's ID, so resolving
/// the record first can silently bind the proxy to the wrong tab. Resolve
/// from the live view in order instead:
///
///  1. a live exact match always wins, so an initial ID that contains a
///     spawned tab's full ID cannot shadow that tab;
///  2. an exactly named recorded initial session whose tab is closed keeps
///     the resolver's clear "tab was closed" error, even when a live tab's
///     ID extends it;
///  3. a partial ID (the same substring match the run registry uses) selects
///     a live tab only when it matches a single live session and every
///     discovered run answered; several matches are reported as ambiguous
///     instead of picking one of them. When a run could not be queried, a
///     partial match is not known to be unique — the unanswered run may
///     host another tab whose ID contains the target — so the lookup asks
///     for the full session ID or a retry instead of binding the proxy.
async fn resolve_explicit_attach_session(
    ctx: &Context,
    runs: &dyn AttachRuns,
    target: &str,
) -> Result<(String, String)> {
    let records = runs
        .list()
        .map_err(|e| CliError::Runtime(format!("listing live runs: {e}")))?;

    // Probe every discovered run concurrently: an unrelated suspended TUI can
    // otherwise consume the full HTTP timeout before a healthy run is queried.
    let probes = probe_attach_sessions(ctx, &records).await;

    let mut sessions: Vec<AttachSession> = Vec::new();
    let mut unreachable: Vec<String> = Vec::new();
    for (rec, probe) in records.iter().zip(probes) {
        if let Some(err) = probe.err {
            // One unreachable run must not hide a tab that lives on another;
            // report it only when nothing matches anywhere. Remember that the
            // live view is incomplete: a partial match can no longer be
            // assumed unique, because the run that did not answer may host a
            // tab whose ID also contains the target.
            unreachable.push(format!("{}: {err}", rec.addr));
            continue;
        }
        for id in probe.ids {
            sessions.push(AttachSession {
                addr: rec.addr.clone(),
                session_id: id,
            });
        }
    }

    let exact: Vec<AttachSession> = sessions
        .iter()
        .filter(|s| s.session_id == target)
        .cloned()
        .collect();
    if exact.len() > 1 {
        return Err(ambiguous_attach_session_error(target, &exact));
    }
    if let Some(sess) = exact.first() {
        return Ok((sess.addr.clone(), sess.session_id.clone()));
    }

    for rec in &records {
        if rec.session_id != target {
            continue;
        }
        let resolved = resolve_recorded_attach_session(ctx, &rec.addr, &rec.session_id).await?;
        return Ok((rec.addr.clone(), resolved));
    }

    let partial: Vec<AttachSession> = sessions
        .iter()
        .filter(|s| s.session_id.contains(target))
        .cloned()
        .collect();
    if partial.len() > 1 {
        return Err(ambiguous_attach_session_error(target, &partial));
    }
    if partial.len() == 1 && !unreachable.is_empty() {
        // The bounded discovery deadline turned this probe into a partial
        // view: the run that did not answer in time may serve another tab
        // whose ID also contains the target, so the match is not known to be
        // unique. Binding the proxy here would let later MCP sends go to the
        // wrong tab.
        return Err(unverified_partial_attach_error(
            target,
            &partial[0],
            &unreachable,
        ));
    }
    if let Some(sess) = partial.first() {
        return Ok((sess.addr.clone(), sess.session_id.clone()));
    }
    Err(no_live_attach_session_error(target, &sessions, &unreachable))
}

/// Go `attachProbe`: the live-session probe of one discovered run.
struct AttachProbe {
    ids: Vec<String>,
    err: Option<String>,
}

/// Go `probeAttachSessions`: queries every discovered run concurrently, under
/// one short overall deadline, and returns the probes in the same order as
/// `records` so callers keep a deterministic view. A run whose TUI is
/// suspended still has a listener that accepts the connection but never
/// answers, so the per-request timeout is what makes a serial scan slow;
/// probing concurrently and bounding the whole discovery at
/// [`ATTACH_DISCOVERY_TIMEOUT`] bounds that wait for every run at once.
async fn probe_attach_sessions(ctx: &Context, records: &[Record]) -> Vec<AttachProbe> {
    let mut set = tokio::task::JoinSet::new();
    for (i, rec) in records.iter().enumerate() {
        let ctx = ctx.clone();
        let addr = rec.addr.clone();
        set.spawn(async move {
            let probe_ctx = ctx.child();
            let probe =
                match tokio::time::timeout(ATTACH_DISCOVERY_TIMEOUT, live_attach_sessions(&probe_ctx, &addr))
                    .await
                {
                    Ok(Ok(ids)) => AttachProbe { ids, err: None },
                    Ok(Err(e)) => AttachProbe {
                        ids: Vec::new(),
                        err: Some(e.to_string()),
                    },
                    Err(_) => {
                        probe_ctx.cancel.cancel();
                        AttachProbe {
                            ids: Vec::new(),
                            err: Some(format!(
                                "discovery timed out after {}s",
                                ATTACH_DISCOVERY_TIMEOUT.as_secs()
                            )),
                        }
                    }
                };
            (i, probe)
        });
    }

    let mut probes: Vec<AttachProbe> = (0..records.len())
        .map(|_| AttachProbe {
            ids: Vec::new(),
            err: Some("probe task failed".to_string()),
        })
        .collect();
    while let Some(joined) = set.join_next().await {
        if let Ok((i, probe)) = joined {
            probes[i] = probe;
        }
    }
    probes
}

/// Go `resolveRecordedAttachSession`: resolves the recorded initial session of
/// the run whose record names the requested target. It is bounded like
/// discovery so a suspended target run cannot reintroduce the long request
/// timeout after the concurrent probe returned.
async fn resolve_recorded_attach_session(
    ctx: &Context,
    addr: &str,
    recorded: &str,
) -> Result<String> {
    let probe_ctx = ctx.child();
    match tokio::time::timeout(
        ATTACH_DISCOVERY_TIMEOUT,
        resolve_attach_session(&probe_ctx, addr, recorded, true),
    )
    .await
    {
        Ok(res) => res.map_err(CliError::Other),
        Err(_) => {
            probe_ctx.cancel.cancel();
            Err(CliError::Runtime(format!(
                "resolving the recorded session of the run at {addr}: discovery timed out after {}s",
                ATTACH_DISCOVERY_TIMEOUT.as_secs()
            )))
        }
    }
}

/// Go `ambiguousAttachSessionError`: reports every live tab a target matches
/// instead of silently selecting one of them.
fn ambiguous_attach_session_error(target: &str, matches: &[AttachSession]) -> CliError {
    let mut matches = matches.to_vec();
    matches.sort_by(|a, b| {
        a.session_id
            .cmp(&b.session_id)
            .then_with(|| a.addr.cmp(&b.addr))
    });
    let options: Vec<String> = matches
        .iter()
        .map(|m| format!("{} (run at {})", m.session_id, m.addr))
        .collect();
    CliError::Runtime(format!(
        "session {target:?} is ambiguous: it matches {}; select one explicitly with --attach=<session-id>",
        options.join(", ")
    ))
}

/// Go `unverifiedPartialAttachError`: reports a partial match that cannot be
/// trusted because at least one discovered run did not answer. A partial ID
/// is only unique across the live tabs the lookup could actually see; ask the
/// caller for the full session ID or a retry instead of starting the proxy on
/// a guess.
fn unverified_partial_attach_error(
    target: &str,
    m: &AttachSession,
    unreachable: &[String],
) -> CliError {
    let mut unreachable = unreachable.to_vec();
    unreachable.sort();
    CliError::Runtime(format!(
        "session {target:?} only partly matches the live tab {} on the run at {}, but not every docker-agent run could be queried: {}; a partial session ID may also occur on a tab of a run that did not answer, so it is not safe to bind: pass the full session ID with --attach=<session-id> or retry",
        m.session_id,
        m.addr,
        unreachable.join(", ")
    ))
}

/// Go `noLiveAttachSessionError`: reports that an explicitly named session is
/// not attached anywhere and lists the live tabs that could be selected
/// instead.
fn no_live_attach_session_error(
    target: &str,
    sessions: &[AttachSession],
    unreachable: &[String],
) -> CliError {
    let mut live: Vec<String> = sessions.iter().map(|s| s.session_id.clone()).collect();
    live.sort();
    let mut msg = format!(
        "session {target} is not attached to any live docker-agent run; live sessions: {}",
        format_live_sessions(&live)
    );
    if !unreachable.is_empty() {
        let mut unreachable = unreachable.to_vec();
        unreachable.sort();
        msg += &format!("; could not query runs: {}", unreachable.join(", "));
    }
    CliError::Runtime(msg)
}

/// Go `formatLiveSessions`.
fn format_live_sessions(ids: &[String]) -> String {
    if ids.is_empty() {
        return "none".to_string();
    }
    ids.join(", ")
}

/// Go `attachTargetIsSessionID`: reports whether a `--attach` value names a
/// session ID explicitly rather than discovering the run by pid, address, or
/// "latest".
fn attach_target_is_session_id(target: &str) -> bool {
    if target.is_empty() || target == ATTACH_LATEST {
        return false;
    }
    if target.parse::<i64>().is_ok() {
        return false;
    }
    !(target.starts_with("http://") || target.starts_with("https://"))
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;