//! Port of `cmd/root/serve.go` and its subcommands (`a2a.go`, `acp.go`,
//! `agui.go`, `ahp.go`, `api.go`, `chat.go`, `mcp.go`): complete flag surface,
//! the validation each RunE performs before starting a server, `serve api`
//! (Go `runAPICommand`), the `serve a2a` wiring into `ruagent-a2a`, and the
//! `serve acp` wiring into `ruagent-acp` (`ruagent_acp::run`). The remaining
//! servers are later-wave crates and report not implemented yet.

use std::io::Write;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Subcommand};
use regex::Regex;
use ruagent_configload::config::sources::{resolve_sources, ResolveOptions};
use ruagent_configload::config::RuntimeConfig as LoaderRuntimeConfig;
use ruagent_core::Context;
use ruagent_fake::recording::{setup_fake_proxy, setup_recording_proxy};
use ruagent_runtime::session::store::{SqliteSessionStore, Store};
use ruagent_server::listen;
use ruagent_server::mcp_apps::with_mcp_apps;
use ruagent_server::routes::Server;
use ruagent_server::session_manager::{
    new_session_manager, with_session_working_dir_root, with_stream_coalesce_window,
};
use ruagent_support::httpsec::validate_listener_auth;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use super::flags::{
    gateway_pre_run, parse_go_duration, session_db_path, validate_session_working_dir_root,
    RuntimeConfig, RuntimeConfigFlags,
};
use super::run::validate_safety_flag;
use super::run_exec::loader_runtime_config;
use super::{Ctx, Stdin};
use crate::compat::path as pathx;
use crate::compat::path::expand_home_dir;
use crate::compat::references::{is_oci_reference, is_url_reference};
use crate::error::{CliError, Result};
use crate::userconfig;
use ruagent_runtime::session::SafetyPolicy;
use ruagent_teamloader::servesafety::Resolved;

pub const ATTACH_LATEST: &str = "latest";

#[derive(Args, Debug)]
#[command(
    about = "Start an agent as a server",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct ServeCmd {
    #[command(subcommand)]
    pub command: ServeSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum ServeSubcommand {
    A2a(A2aCmd),
    Acp(AcpCmd),
    #[command(name = "ag-ui")]
    AgUi(AgUiCmd),
    Ahp(AhpCmd),
    Api(ApiCmd),
    Chat(ChatCmd),
    Mcp(McpCmd),
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Start an agent as an A2A (Agent-to-Agent) server",
    long_about = "Start an A2A server that exposes the agent via the Agent-to-Agent protocol",
    after_help = "Examples:\n  ruagent serve a2a ./agent.yaml\n  ruagent serve a2a myorg/agent:tag --listen 127.0.0.1:9090"
)]
pub struct A2aCmd {
    #[arg(value_name = "agent-file|registry-ref")]
    pub agent_file: String,
    /// Name of the agent to run (defaults to the team's first agent)
    #[arg(
        short = 'a',
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub agent: String,
    /// Address to listen on
    #[arg(
        short = 'l',
        long,
        value_name = "string",
        default_value = "127.0.0.1:8082"
    )]
    pub listen: String,
    /// Path to the session database (default: <data-dir>/session.db)
    #[arg(
        short = 's',
        long = "session-db",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub session_db: String,
    /// Tool safety policy (strict, balanced, restricted, autonomous)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub safety: String,
    /// Bearer token required for all A2A requests
    #[arg(
        long = "auth-token",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub auth_token: String,
    /// Allowed browser origin(s), comma-separated; empty disables CORS
    #[arg(
        long = "cors-origin",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub cors_origin: String,
    /// Allow unauthenticated non-loopback binding (insecure)
    #[arg(long = "insecure-no-auth")]
    pub insecure_no_auth: bool,
    /// Allow push-notification webhooks to loopback/private addresses (disables SSRF guard; enables HTTP(S)_PROXY for webhooks)
    #[arg(long = "push-allow-private")]
    pub push_allow_private: bool,
    /// Let clients approve or reject tool calls out-of-band via the A2A input-required flow (default: deny)
    #[arg(long = "tool-approval")]
    pub tool_approval: bool,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Start an agent as an ACP (Agent Client Protocol) server",
    long_about = "Start an ACP server that exposes the agent via the Agent Client Protocol. Uses the default built-in agent when no agent is specified.",
    after_help = "Examples:\n  ruagent serve acp\n  ruagent serve acp ./agent.yaml\n  ruagent serve acp ./team.yaml\n  ruagent serve acp myorg/agent:tag"
)]
pub struct AcpCmd {
    #[arg(value_name = "agent-file|registry-ref", num_args = 0..=1)]
    pub agent_file: Option<String>,
    /// Path to the session database (default: <data-dir>/session.db)
    #[arg(
        short = 's',
        long = "session-db",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub session_db: String,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Start an agent as an AG-UI server",
    long_about = "Start an HTTP server that exposes the agent through the AG-UI protocol:
POST a RunAgentInput to /ag-ui and the run is streamed back as AG-UI events
over Server-Sent Events, for any AG-UI client SDK to consume.",
    after_help = "Examples:\n  ruagent serve ag-ui ./agent.yaml\n  ruagent serve ag-ui ./team.yaml --agent reviewer\n  ruagent serve ag-ui myorg/agent:tag --listen 127.0.0.1:9090"
)]
pub struct AgUiCmd {
    #[arg(value_name = "agent-file|registry-ref")]
    pub agent_file: String,
    /// Name of the agent to run (defaults to the team's first agent)
    #[arg(
        short = 'a',
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub agent: String,
    /// Address to listen on
    #[arg(
        short = 'l',
        long,
        value_name = "string",
        default_value = "127.0.0.1:8084"
    )]
    pub listen: String,
    /// Path to the session database (default: <data-dir>/session.db)
    #[arg(
        short = 's',
        long = "session-db",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub session_db: String,
    /// Tool safety policy (strict, balanced, restricted, autonomous)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub safety: String,
    /// Bearer token required for all AG-UI requests
    #[arg(
        long = "auth-token",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub auth_token: String,
    /// Allowed browser origin(s), comma-separated; empty disables CORS
    #[arg(
        long = "cors-origin",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub cors_origin: String,
    /// Allow unauthenticated non-loopback binding (insecure)
    #[arg(long = "insecure-no-auth")]
    pub insecure_no_auth: bool,
    /// Let clients approve or reject tool calls through AG-UI interrupts (default: deny)
    #[arg(long = "tool-approval")]
    pub tool_approval: bool,
    /// Let clients answer the agent's MCP elicitations through AG-UI interrupts (default: decline)
    #[arg(long)]
    pub elicitation: bool,
    /// Give the agent the client's shared state, and tools to change it (default: the state is ignored)
    #[arg(long = "shared-state")]
    pub shared_state: bool,
    /// Maximum request body size in bytes; larger requests are rejected with HTTP 413
    #[arg(long = "max-request-size", value_name = "int", default_value_t = 32 << 20, allow_hyphen_values = true)]
    pub max_request_size: i64,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Start an agent as an AHP (Agent Host Protocol) server",
    long_about = "Start a WebSocket server that exposes the agents through the Agent Host
Protocol. Each agent of the team is an agent provider; clients create
sessions and chats, stream turns, and approve tool calls, with state
synchronized across every connected client.",
    after_help = "Examples:\n  ruagent serve ahp ./agent.yaml\n  ruagent serve ahp ./team.yaml --agent reviewer\n  ruagent serve ahp myorg/agent:tag --listen 127.0.0.1:9090 --safety balanced"
)]
pub struct AhpCmd {
    #[arg(value_name = "agent-file|registry-ref")]
    pub agent_file: String,
    /// Name of the agent to serve (all agents if not specified)
    #[arg(
        short = 'a',
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub agent: String,
    /// Address to listen on
    #[arg(
        short = 'l',
        long,
        value_name = "string",
        default_value = "127.0.0.1:8085"
    )]
    pub listen: String,
    /// Tool safety policy (strict, balanced, restricted, autonomous)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub safety: String,
    /// Bearer token required to open a connection
    #[arg(
        long = "auth-token",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub auth_token: String,
    /// Allow unauthenticated non-loopback binding (insecure)
    #[arg(long = "insecure-no-auth")]
    pub insecure_no_auth: bool,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

#[derive(Args, Debug, Clone)]
#[command(about = "Start the API server")]
pub struct ApiCmd {
    #[arg(value_name = "agent-file|agents-dir")]
    pub agents_path: String,
    /// Address to listen on
    #[arg(
        short = 'l',
        long,
        value_name = "string",
        default_value = "127.0.0.1:8080"
    )]
    pub listen: String,
    /// Path to the session database
    #[arg(
        short = 's',
        long = "session-db",
        value_name = "string",
        default_value = "session.db"
    )]
    pub session_db: String,
    /// Auto-pull OCI reference every N minutes (0 = disabled)
    #[arg(long = "pull-interval", value_name = "int", default_value_t = 0)]
    pub pull_interval: i64,
    /// Replay AI responses from cassette file (for testing)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true,
        conflicts_with = "record"
    )]
    pub fake: String,
    /// Record AI API interactions to cassette file
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub record: String,
    /// Bearer token required for API requests (required for non-loopback TCP listeners)
    #[arg(
        long = "auth-token",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub auth_token: String,
    /// Restrict the working_dir of sessions created via POST /api/sessions to this directory and its descendants (empty = no restriction; recommended for multi-user deployments)
    #[arg(
        long = "session-workingdir-root",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub session_workingdir_root: String,
    /// Merge consecutive streaming deltas (text, reasoning, tool-call arguments, tool output) arriving within this window into one SSE event
    #[arg(long = "stream-coalesce-window", value_name = "duration", default_value = "50ms", value_parser = parse_go_duration)]
    pub stream_coalesce_window: Duration,
    /// TCP host:port to expose Go pprof endpoints at /debug/pprof/ (e.g. 127.0.0.1:6060); also set via DOCKER_AGENT_PPROF_ADDR
    #[arg(
        long = "pprof-addr",
        value_name = "string",
        default_value = "",
        hide = true
    )]
    pub pprof_addr: String,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Start an agent as an OpenAI-compatible chat completions server",
    long_about = "Start an HTTP server that exposes the agent through an OpenAI-compatible
API at /v1/chat/completions and /v1/models. This lets tools that already
speak OpenAI's chat protocol (such as Open WebUI) drive a docker-agent
agent without any custom integration.",
    after_help = "Examples:\n  ruagent serve chat ./agent.yaml\n  ruagent serve chat ./team.yaml --agent reviewer\n  ruagent serve chat myorg/agent:tag --listen 127.0.0.1:9090"
)]
pub struct ChatCmd {
    #[arg(value_name = "agent-file|registry-ref")]
    pub agent_file: String,
    /// Name of the agent to expose (all agents if not specified)
    #[arg(
        short = 'a',
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub agent: String,
    /// Address to listen on
    #[arg(
        short = 'l',
        long,
        value_name = "string",
        default_value = "127.0.0.1:8083"
    )]
    pub listen: String,
    /// Allowed CORS origin (e.g. https://example.com); empty disables CORS entirely
    #[arg(
        long = "cors-origin",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub cors_origin: String,
    /// Required Bearer token clients must present (Authorization: Bearer <token>); empty disables auth
    #[arg(
        long = "api-key",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub api_key: String,
    /// Read the API key from this environment variable instead of the command line
    #[arg(
        long = "api-key-env",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub api_key_env: String,
    /// Tool safety policy (strict, balanced, restricted, autonomous)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub safety: String,
    /// Allow unauthenticated non-loopback binding (insecure)
    #[arg(long = "insecure-no-auth")]
    pub insecure_no_auth: bool,
    /// Per-request timeout (covers model + tool calls + streaming)
    #[arg(long = "request-timeout", value_name = "duration", default_value = "5m0s", value_parser = parse_go_duration)]
    pub request_timeout: Duration,
    /// Cache up to N conversations server-side, keyed by X-Conversation-Id (0 disables; clients must resend full history)
    #[arg(long = "conversations-max", value_name = "int", default_value_t = 0)]
    pub conversations_max: i64,
    /// Idle TTL after which a cached conversation is evicted
    #[arg(long = "conversation-ttl", value_name = "duration", default_value = "30m0s", value_parser = parse_go_duration)]
    pub conversation_ttl: Duration,
    /// Maximum number of idle runtimes pooled per agent (0 disables pooling)
    #[arg(long = "max-idle-runtimes", value_name = "int", default_value_t = 4)]
    pub max_idle_runtimes: i64,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Start an agent as an MCP (Model Context Protocol) server",
    long_about = "Start an MCP server that exposes the agent via the Model Context Protocol. By default, uses stdio transport. Use --http to start a streaming HTTP server instead. Use --attach to expose a running TUI's session instead of an agent file.",
    after_help = "Examples:
  ruagent serve mcp ./agent.yaml
  ruagent serve mcp ./team.yaml
  ruagent serve mcp myorg/agent:tag
  ruagent serve mcp ./agent.yaml --http --listen 127.0.0.1:9090
  ruagent serve mcp --attach                              # the most recent TUI run
  ruagent serve mcp --attach=<session-id>                 # a specific TUI tab, including a spawned one"
)]
pub struct McpCmd {
    #[arg(value_name = "agent-file|registry-ref", num_args = 0..=1)]
    pub agent_file: Option<String>,
    /// Name of the agent to run (all agents if not specified)
    #[arg(
        short = 'a',
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub agent: String,
    /// Use streaming HTTP transport instead of stdio
    #[arg(long)]
    pub http: bool,
    /// Address to listen on
    #[arg(
        short = 'l',
        long,
        value_name = "string",
        default_value = "127.0.0.1:8081"
    )]
    pub listen: String,
    /// Attach to a running TUI run by pid, address, or session id, including a tab spawned after the run started; pass a target as --attach=<target>, or --attach alone for the most recent run
    #[arg(long, value_name = "string", num_args = 0..=1, require_equals = true, default_missing_value = ATTACH_LATEST, default_value = "", hide_default_value = true)]
    pub attach: String,
    /// Tool safety policy (strict, balanced, restricted, autonomous); only valid with --http
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub safety: String,
    /// Bearer token required for HTTP MCP requests; only valid with --http
    #[arg(
        long = "auth-token",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub auth_token: String,
    /// Allow unauthenticated non-loopback HTTP binding (insecure); only valid with --http
    #[arg(long = "insecure-no-auth")]
    pub insecure_no_auth: bool,
    /// Override the MCP tool identifier clients call (defaults to agent name); only valid when exposing a single agent
    #[arg(
        long = "tool-name",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub tool_name: String,
    /// Interval between MCP keep-alive pings (e.g. 30s); 0 disables keep-alive; only valid when serving an agent over stdio (not --http or --attach)
    #[arg(long = "mcp-keepalive", value_name = "duration", default_value = "0s", value_parser = parse_go_duration)]
    pub mcp_keepalive: Duration,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

/// Go `isLoopbackListenAddr`.
pub fn is_loopback_listen_addr(addr: &str) -> bool {
    if addr.starts_with("unix://") {
        return true;
    }
    let Some((host, _port)) = split_host_port(addr) else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Go `net.SplitHostPort` (enough for listen addresses).
fn split_host_port(addr: &str) -> Option<(&str, &str)> {
    if let Some(rest) = addr.strip_prefix('[') {
        let end = rest.find(']')?;
        let port = rest[end + 1..].strip_prefix(':')?;
        return Some((&addr[..end + 2], port));
    }
    let (h, p) = addr.rsplit_once(':')?;
    (!h.contains(':')).then_some((h, p))
}

/// Go `httpsec.ParseOrigins`: comma list of literal origins or `~regex`.
pub fn parse_origins(spec: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in spec.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        if let Some(pattern) = entry.strip_prefix('~') {
            Regex::new(pattern)
                .map_err(|e| CliError::usage(format!("invalid CORS regex {pattern:?}: {e}")))?;
        } else {
            validate_origin(entry)?;
        }
        out.push(entry.to_string());
    }
    if out.is_empty() {
        return Err(CliError::usage("no usable CORS origins"));
    }
    Ok(out)
}

fn validate_origin(origin: &str) -> Result<()> {
    if origin == "*" {
        return Ok(());
    }
    let bad = || {
        CliError::usage(format!(
            "invalid CORS origin {origin:?}: must be scheme://host[:port]"
        ))
    };
    let (scheme, rest) = origin.split_once("://").ok_or_else(bad)?;
    if !(scheme == "http" || scheme == "https") || rest.is_empty() || rest.contains(['/', '?', '#'])
    {
        return Err(bad());
    }
    Ok(())
}

fn validate_cors(origin: &str) -> Result<()> {
    if origin.is_empty() {
        return Ok(());
    }
    parse_origins(origin)
        .map(|_| ())
        .map_err(|e| CliError::usage(format!("invalid --cors-origin: {e}")))
}

fn pre_run(rt: &RuntimeConfigFlags) -> Result<RuntimeConfig> {
    let mut rc = RuntimeConfig::from(rt);
    gateway_pre_run(&mut rc, &userconfig::load)?;
    Ok(rc)
}


/// Go `(f *apiFlags) runAPICommand` (cmd/root/api.go).
///
/// Deviations (docs/port/cli.md): telemetry tracking, `os.Stdin = nil`, the
/// pprof server and the fake/record `EvaluatorOptions` transport wrappers
/// have no ruagent counterpart yet; `--max-request-size` (Go hands it to the
/// server's BodyLimit) lands with that slice. Go's cobra context is cancelled
/// by main.go's signal wiring — the cli has no signal→cancel wiring yet
/// (separate ledger row), so Serve blocks until the process is signalled.
async fn run_api_command(ctx: &mut Ctx<'_, '_>, f: ApiCmd, rc: RuntimeConfig) -> Result<()> {
    let mut run_config = loader_runtime_config(&rc)?;

    // Go: setupFakeProxy — the proxy URL becomes the models gateway.
    let fake = setup_fake_proxy(&f.fake, 0)
        .await
        .map_err(|e| CliError::Runtime(format!("starting fake proxy: {e}")))?;
    if let Some(proxy) = &fake {
        run_config.models_gateway = proxy.url().to_string();
    }
    // Go: setupRecordingProxy — the upstream is the gateway as it stands
    // (fake already applied; --fake/--record are mutually exclusive).
    let record = setup_recording_proxy(&f.record, &run_config.models_gateway)
        .await
        .map_err(|e| CliError::Runtime(format!("starting recording proxy: {e}")))?;
    // Go appends EvaluatorOptions (empty gateway + replay/recording
    // transport); the evaluator transport seam is not ported.
    if let Some((_, proxy)) = &record {
        run_config.models_gateway = proxy.url().to_string();
    }

    // Go's deferred proxy cleanups run on every exit path (errors logged),
    // so the body is an inner call and the cleanups follow it — store first
    // (inside the body), then record, then fake (defers unwind in reverse
    // registration order).
    let result = api_command_body(ctx, f, run_config).await;
    if let Some((_, proxy)) = &record {
        if let Err(e) = proxy.cleanup().await {
            tracing::error!(error = %e, "Failed to cleanup recording proxy");
        }
    }
    // The replay proxy has nothing to persist: dropping it stops the server
    // (Go's cleanup closes client connections).
    drop(fake);
    result
}

/// The body of Go `runAPICommand` after the proxy setup: listener, session
/// store, agent sources, server construction and `Serve`.
async fn api_command_body(
    ctx: &mut Ctx<'_, '_>,
    f: ApiCmd,
    run_config: LoaderRuntimeConfig,
) -> Result<()> {
    // Go: pprofAddr → profiling.StartPprofServer — the Go profiling server
    // has no ruagent counterpart; the hidden flag is parsed but not acted on.

    let gctx = Context::background();
    // Go: newListener = Listen + AfterFunc(ln.Close); Serve's graceful
    // shutdown stops accepting on the same signal (server ledger §5).
    let ln = listen::listen(&gctx, &f.listen)
        .await
        .map_err(|e| CliError::Runtime(format!("failed to listen on {}: {e}", f.listen)))?;
    let bound = ln
        .addr_string()
        .map_err(|e| CliError::Runtime(e.to_string()))?;
    let listener_addr = ln
        .listener_addr()
        .map_err(|e| CliError::Runtime(e.to_string()))?;
    if let Err(e) = validate_listener_auth(&listener_addr, &f.auth_token) {
        return Err(CliError::Runtime(e));
    }
    writeln!(ctx.out(), "Listening on {bound}")?;
    tracing::debug!(agents = %f.agents_path, addr = %bound, "Starting server");

    // Go: pathx.ExpandHomeDir(f.sessionDB).
    let session_db = expand_home_dir(&f.session_db).map_err(CliError::Usage)?;
    let store = SqliteSessionStore::open(&session_db)
        .map_err(|e| CliError::Runtime(format!("creating session store: {e}")))?;
    let store: Arc<dyn Store> = Arc::new(store);

    // Go: sources.ResolveSources(agentsPath, f.runConfig.EnvProvider()).
    let sources = resolve_sources(
        &f.agents_path,
        Some(run_config.env_provider()),
        &ResolveOptions::default(),
    )
    .map_err(|e| CliError::Runtime(format!("resolving agent sources: {e}")))?;

    // Go: server.New(ctx, store, &runConfig, refresh, sources, token, opts…)
    // — the refresh interval is --pull-interval in minutes; Go's `New` also
    // applies BodyLimit(maxRequestSize), which lands with that slice.
    let sm = new_session_manager(
        &gctx,
        sources,
        Arc::clone(&store),
        Duration::from_secs(f.pull_interval.max(0) as u64 * 60),
        run_config,
        vec![
            with_session_working_dir_root(f.session_workingdir_root.clone()),
            with_stream_coalesce_window(f.stream_coalesce_window),
            with_mcp_apps(userconfig::get().mcp_apps_enabled()),
        ],
    )
    .await;

    let srv = Server::new_with_manager(sm, f.auth_token.clone());
    let result = srv
        .serve(&gctx, ln)
        .await
        .map_err(|e| CliError::Runtime(e.to_string()));

    // Go's deferred sessionStore.Close() (errors logged): Serve blocks until
    // the process is signalled, so this only runs on early-exit paths.
    if let Err(e) = store.close().await {
        tracing::error!(error = %e, "Failed to close session store");
    }
    result
}

impl A2aCmd {
    pub fn validate(&self) -> Result<()> {
        validate_safety_flag(&self.safety)?;
        validate_cors(&self.cors_origin)?;
        if !is_loopback_listen_addr(&self.listen)
            && self.auth_token.is_empty()
            && !self.insecure_no_auth
        {
            return Err(CliError::usage(
                "non-loopback A2A listeners require --auth-token or --insecure-no-auth",
            ));
        }
        Ok(())
    }

    /// Go `runA2ACommand` body after validation: listen (Go `newListener`),
    /// announce, and run the A2A server until `token` cancels.
    pub(super) async fn serve_async(
        &self,
        token: CancellationToken,
        rc: &RuntimeConfig,
        out: &mut dyn std::io::Write,
    ) -> Result<()> {
        // Deviation: the A2A backend serves TCP only (`ruagent-a2a`'s `run`
        // takes a `TcpListener`; Go's newListener also accepts unix://).
        // Refuse before binding so a rejected config leaves no stale socket
        // file behind.
        if self.listen.starts_with("unix://") {
            return Err(unix_listen_unsupported());
        }
        let listener = ruagent_server::listen::listen(&Context::background(), &self.listen)
            .await
            .map_err(|e| CliError::Runtime(format!("failed to listen on {}: {e}", self.listen)))?;
        let ln = match listener {
            ruagent_server::listen::Listener::Tcp(ln) => ln,
            // Unreachable behind the unix:// guard above; kept exhaustive.
            #[cfg(unix)]
            ruagent_server::listen::Listener::Unix(_) => return Err(unix_listen_unsupported()),
        };
        let addr = ln.local_addr().map_err(CliError::Io)?;
        // Go: out.Println("Listening on", ln.Addr().String())
        writeln!(out, "Listening on {addr}")?;

        let run_config = loader_runtime_config(rc)?;
        // Go passes sessionDBPath(f.sessionDB); the backend expands `~`
        // itself (Go a2a.Run does the same).
        let session_db = session_db_path(&self.session_db)
            .to_string_lossy()
            .into_owned();
        let options = ruagent_a2a::server::RunOptions {
            cli_safety: SafetyPolicy::parse(&self.safety),
            // Deviation: RunOptions' callback must be 'static + Send + Sync,
            // so it writes the process stdout — the same fd the command
            // printer wraps in production — instead of the ctx writer.
            on_safety_policy: Some(Arc::new(|resolved: Resolved| {
                let _ = writeln!(
                    std::io::stdout(),
                    "Tool safety policy: {} (source: {})",
                    resolved.policy.as_str(),
                    resolved.source.as_str()
                );
            })),
            auth_token: self.auth_token.clone(),
            cors_origin: self.cors_origin.clone(),
            push_allow_private_networks: self.push_allow_private,
            tool_approval: self.tool_approval,
            approvals: None,
        };
        ruagent_a2a::server::run(
            token,
            &self.agent_file,
            &self.agent,
            &session_db,
            &run_config,
            ln,
            options,
        )
        .await
        .map_err(|e| CliError::Runtime(format!("{e:#}")))
    }

    /// Go `runA2ACommand`: validation runs before dispatch (`validate`), then
    /// the tokio-runtime + `block_on` pattern of `run_exec` drives
    /// `serve_async`. The SIGINT wiring stands in for Go's `main.go`
    /// `signal.NotifyContext(SIGINT, SIGTERM)` — the CLI has no ctx
    /// plumbing yet (deviation: docs/port/cli.md; SIGTERM is not handled).
    pub(super) fn serve(&self, ctx: &mut Ctx<'_, '_>, rc: &RuntimeConfig) -> Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;
        let token = CancellationToken::new();
        let signal = token.clone();
        runtime.spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                signal.cancel();
            }
        });
        runtime.block_on(self.serve_async(token, rc, ctx.out()))
    }
}

fn unix_listen_unsupported() -> CliError {
    CliError::not_implemented(
        "serve a2a --listen unix://",
        "the A2A server backend accepts TCP listeners only",
    )
}

impl AcpCmd {
    /// Go `runACPCommand`'s CLI half: the agent argument ("" when omitted)
    /// and the tilde-expanded session-db path, resolved before `acp.Run`
    /// (acp.go:45-54).
    pub(super) fn prepare(&self) -> Result<(String, String)> {
        let agent_file = self.agent_file.clone().unwrap_or_default();
        let session_db =
            pathx::expand_home_dir(&session_db_path(&self.session_db).to_string_lossy())
                .map_err(CliError::Runtime)?;
        Ok((agent_file, session_db))
    }

    /// Go `acp.Run(ctx, agentFilename, cmd.InOrStdin(), cmd.OutOrStdout(),
    /// &f.runConfig, sessionDB)` (acp.go:56): drive `ruagent_acp::run` on a
    /// tokio runtime.
    ///
    /// Go hands the sync cobra streams straight to the (sync) backend; the
    /// Rust backend wants `AsyncRead`/`AsyncWrite`, so two scoped helper
    /// threads bridge `Io`'s streams through duplex pipes: stdin EOF drops
    /// the feed end (`DuplexStream`'s drop notifies the peer), which ends
    /// the connection like Go's. SIGINT cancels the backend Context (Go's
    /// `cmd.Context()` is signal-wired), the same pattern as
    /// `A2aCmd::serve`. The scope joins only after both bridges finish, so
    /// every response byte written before the connection closes is drained
    /// to stdout before `serve` returns.
    pub(super) fn serve(
        &self,
        ctx: &mut Ctx<'_, '_>,
        rc: LoaderRuntimeConfig,
        agent_file: String,
        session_db: String,
    ) -> Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;
        let core_ctx = Context::background();
        let cancel = core_ctx.cancel.clone();
        runtime.spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.cancel();
            }
        });

        // Split the process streams out of the command context: the bridge
        // threads each take one (reborrows — the fields stay owned by the
        // caller's Io).
        let stdin: &mut (dyn Stdin + Send + '_) = &mut *ctx.io.stdin;
        let stdout: &mut (dyn Write + Send + '_) = &mut *ctx.io.stdout;
        let (mut feed, backend_in) = tokio::io::duplex(ACP_PIPE_BUF);
        let (backend_out, mut drain) = tokio::io::duplex(ACP_PIPE_BUF);
        let mut outcome = None;
        std::thread::scope(|scope| {
            // stdin -> feed. Blocking reads live on the helper thread; when
            // stdin ends (or errors, like Go's io.Copy), `feed` drops and
            // the backend's read side sees EOF.
            scope.spawn(move || {
                let rt = acp_bridge_runtime();
                let mut buf = [0u8; 8192];
                loop {
                    match stdin.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if rt.block_on(feed.write_all(&buf[..n])).is_err() {
                                break; // backend went away
                            }
                        }
                    }
                }
            });
            // drain -> stdout; the final flush keeps Go's writer parity.
            scope.spawn(move || {
                let rt = acp_bridge_runtime();
                let mut buf = [0u8; 8192];
                loop {
                    match rt.block_on(drain.read(&mut buf)) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if stdout.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = stdout.flush();
            });
            // The backend runs on the caller thread (inside block_on) while
            // the two bridge threads run concurrently.
            outcome = Some(runtime.block_on(ruagent_acp::run::run(
                core_ctx,
                &agent_file,
                backend_in,
                backend_out,
                rc,
                &session_db,
            )));
        });
        outcome
            .expect("thread::scope ran the backend")
            .map_err(CliError::Other)
    }
}

/// Pipe capacity for the ACP stdio bridge (Go's connection scanner caps a
/// line at 10 MiB; the buffer only needs to hold a request while the
/// backend catches up, so 64 KiB of backpressure is plenty).
const ACP_PIPE_BUF: usize = 64 * 1024;

/// Tiny current-thread runtime for a bridge thread's async pipe side:
/// `DuplexStream` has no sync facade, and the helper threads must not
/// borrow the caller's runtime.
fn acp_bridge_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("acp bridge runtime")
}

impl AgUiCmd {
    pub fn validate(&self) -> Result<()> {
        validate_safety_flag(&self.safety)?;
        if self.max_request_size <= 0 {
            return Err(CliError::usage("--max-request-size must be positive"));
        }
        validate_cors(&self.cors_origin)?;
        if !is_loopback_listen_addr(&self.listen)
            && self.auth_token.is_empty()
            && !self.insecure_no_auth
        {
            return Err(CliError::usage(
                "non-loopback AG-UI listeners require --auth-token or --insecure-no-auth",
            ));
        }
        Ok(())
    }

    /// Go `toolApprovalWarning` for the explicitly requested policy.
    pub fn warnings(&self) -> Vec<&'static str> {
        let mut w = Vec::new();
        if self.tool_approval {
            match self.safety.as_str() {
                "restricted" => w.push("Warning: --tool-approval has no effect with the restricted safety policy: calls that need approval are denied, not interrupted. Use --safety balanced or strict."),
                "autonomous" => w.push("Warning: --tool-approval has no effect with the autonomous safety policy: every call runs without approval. Use --safety balanced or strict."),
                _ => {}
            }
        }
        if self.shared_state && !self.tool_approval && self.safety == "strict" {
            w.push("Warning: --shared-state has no effect with the strict safety policy without --tool-approval: every state change asks for approval, and is denied. Add --tool-approval, or use --safety balanced.");
        }
        w
    }
}

impl AhpCmd {
    pub fn validate(&self) -> Result<()> {
        validate_safety_flag(&self.safety)?;
        if !is_loopback_listen_addr(&self.listen)
            && self.auth_token.is_empty()
            && !self.insecure_no_auth
        {
            return Err(CliError::usage(
                "non-loopback AHP listeners require --auth-token or --insecure-no-auth",
            ));
        }
        Ok(())
    }
}

impl ChatCmd {
    pub fn validate(&self) -> Result<()> {
        validate_safety_flag(&self.safety)?;
        let mut api_key = self.api_key.clone();
        if !self.api_key_env.is_empty() {
            api_key = std::env::var(&self.api_key_env).unwrap_or_default();
            if api_key.is_empty() {
                return Err(CliError::usage(format!(
                    "environment variable {:?} is empty or not set",
                    self.api_key_env
                )));
            }
        }
        if !is_loopback_listen_addr(&self.listen) && api_key.is_empty() && !self.insecure_no_auth {
            return Err(CliError::usage(
                "non-loopback chat listeners require --api-key, --api-key-env, or --insecure-no-auth",
            ));
        }
        Ok(())
    }
}

impl ApiCmd {
    pub fn validate(&self) -> Result<()> {
        validate_session_working_dir_root(&self.session_workingdir_root)?;
        if self.pull_interval > 0
            && !is_oci_reference(&self.agents_path)
            && !is_url_reference(&self.agents_path)
        {
            return Err(CliError::usage(
                "--pull-interval flag can only be used with OCI or URL references, not local files",
            ));
        }
        Ok(())
    }
}

impl McpCmd {
    /// Go `runMCPCommand` validation. Returns the effective attach target
    /// (`--attach <id>` is honoured as a positional target, like Go).
    pub fn validate(&mut self) -> Result<()> {
        if !self.attach.is_empty() {
            if self.http
                || !self.safety.is_empty()
                || !self.auth_token.is_empty()
                || self.insecure_no_auth
            {
                return Err(CliError::usage(
                    "--http-only safety and authentication flags cannot be used with --attach",
                ));
            }
            if !self.mcp_keepalive.is_zero() {
                return Err(CliError::usage(
                    "--mcp-keepalive cannot be used with --attach: the attach proxy ignores runtime configuration",
                ));
            }
            if self.attach == ATTACH_LATEST {
                if let Some(target) = self.agent_file.take() {
                    self.attach = target;
                }
            }
            return Ok(());
        }
        if !self.http
            && (!self.safety.is_empty() || !self.auth_token.is_empty() || self.insecure_no_auth)
        {
            return Err(CliError::usage(
                "--safety, --auth-token, and --insecure-no-auth require --http",
            ));
        }
        if self.http && !self.mcp_keepalive.is_zero() {
            return Err(CliError::usage("--mcp-keepalive is not supported with --http: stateless HTTP MCP does not support server-initiated keep-alive pings; use the stdio transport instead"));
        }
        validate_safety_flag(&self.safety)?;
        if self.agent_file.is_none() {
            return Err(CliError::usage("agent file is required (or use --attach)"));
        }
        if self.http
            && !is_loopback_listen_addr(&self.listen)
            && self.auth_token.is_empty()
            && !self.insecure_no_auth
        {
            return Err(CliError::usage(
                "non-loopback MCP HTTP listeners require --auth-token or --insecure-no-auth",
            ));
        }
        Ok(())
    }
}

impl ServeCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        match self.command {
            ServeSubcommand::A2a(c) => {
                let rc = pre_run(&c.runtime)?;
                c.validate()?;
                c.serve(ctx, &rc)
            }
            ServeSubcommand::Acp(c) => {
                let rc = pre_run(&c.runtime)?;
                // Go acp.go resolves the agent arg and the tilde-expanded
                // session-db before acp.Run; the backend's counterpart of
                // Go's &f.runConfig is the loader-shaped RuntimeConfig
                // (same conversion the a2a/mcp backends use).
                let loader_cfg = loader_runtime_config(&rc)?;
                let (agent_file, session_db) = c.prepare()?;
                c.serve(ctx, loader_cfg, agent_file, session_db)
            }
            ServeSubcommand::AgUi(c) => {
                let rc = pre_run(&c.runtime)?;
                c.validate()?;
                let context = ctx.context.clone();
                super::serve_backends::run_agui(&context, ctx.out(), &c, &rc)
            }
            ServeSubcommand::Ahp(c) => {
                let rc = pre_run(&c.runtime)?;
                c.validate()?;
                let context = ctx.context.clone();
                super::serve_backends::run_ahp(&context, ctx.out(), &c, &rc)
            }
            ServeSubcommand::Api(c) => {
                let rc = pre_run(&c.runtime)?;
                c.validate()?;
                // Go's RunE runs inside cobra's (async-free) command loop;
                // the async backend gets a runtime like `run` does.
                let tokio_rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .map_err(CliError::Io)?;
                tokio_rt.block_on(run_api_command(ctx, c, rc))
            }
            ServeSubcommand::Chat(c) => {
                let rc = pre_run(&c.runtime)?;
                c.validate()?;
                let context = ctx.context.clone();
                super::serve_backends::run_chat(&context, ctx.out(), &c, &rc)
            }
            ServeSubcommand::Mcp(mut c) => {
                let rc = pre_run(&c.runtime)?;
                c.validate()?;
                super::mcp::run_mcp(c, rc, &super::mcp::McpWiring::default())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::{build_command, Changed, Io, RootFlags, Stdin};
    use crate::test_support::{lock, EnvGuard};
    use clap::FromArgMatches;
    use std::io::Read;
    use std::sync::Mutex;

    /// Fixed in-memory stdin buffer (Go `cmd.SetIn(strings.NewReader(...))`).
    impl Stdin for std::io::Cursor<Vec<u8>> {}

    fn serve(args: &[&str]) -> std::result::Result<ServeSubcommand, clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "serve"].iter().chain(args))?;
        let s = m.subcommand_matches("serve").unwrap();
        Ok(ServeCmd::from_arg_matches(s)?.command)
    }

    fn mcp(args: &[&str]) -> McpCmd {
        match serve(&[&["mcp"], args].concat()).unwrap() {
            ServeSubcommand::Mcp(c) => c,
            _ => unreachable!(),
        }
    }

    #[test]
    fn is_loopback_listen_addr_rows() {
        for (addr, want) in [
            ("127.0.0.1:8082", true),
            ("[::1]:8082", true),
            ("localhost:8082", true),
            ("unix:///tmp/agent.sock", true),
            ("unix://", true),
            (":8082", false),
            ("0.0.0.0:8082", false),
            ("[::]:8082", false),
            ("192.168.1.1:8082", false),
            ("127.0.0.1", false),
            ("LOCALHOST:1", true),
        ] {
            assert_eq!(is_loopback_listen_addr(addr), want, "{addr}");
        }
    }

    #[test]
    fn acp_args() {
        for (name, args, want_err) in [
            ("default", vec![], false),
            ("builtin", vec!["coder"], false),
            ("file", vec!["agent.yaml"], false),
            ("registry", vec!["myorg/agent:tag"], false),
            ("too many", vec!["agent.yaml", "other.yaml"], true),
        ] {
            let r = serve(&[&["acp"], args.as_slice()].concat());
            assert_eq!(r.is_err(), want_err, "{name}");
        }
    }

    /// Extra (Rust-only, no Go counterpart at this layer — Go covers the
    /// server itself in pkg/a2a): the `serve a2a` CLI half end to end.
    /// Mirrors the a2a crate's `run_stops_on_context_cancel`: bind an
    /// ephemeral 127.0.0.1 port, announce it, serve the agent card, create
    /// the session db, and stop cleanly on cancellation.
    #[tokio::test]
    async fn serve_a2a_binds_serves_and_stops_on_cancel() {
        // Async entry point: the blocking `test_support::lock` shim may not
        // be called from inside a runtime.
        let _lock = crate::test_lock::lock().await;
        // Go `t.Setenv("OPENAI_API_KEY", "DUMMY")`: the loader's
        // required-env check must pass before the team loads.
        let _key = EnvGuard::set("OPENAI_API_KEY", "DUMMY");

        let dir = tempfile::tempdir().unwrap();
        let session_db = dir.path().join("session.db");

        let cmd = match serve(&[
            "a2a",
            "tests/testdata/basic.yaml",
            "-l",
            "127.0.0.1:0",
            "-s",
            session_db.to_str().unwrap(),
        ])
        .unwrap()
        {
            ServeSubcommand::A2a(c) => c,
            _ => unreachable!(),
        };
        let rc = RuntimeConfig::default();

        // Go runs Run in a goroutine; `load_with_config`'s future is not
        // `Send`, so the test mirrors the goroutine with `spawn_local`
        // inside a `LocalSet` (same as the a2a crate's own test).
        let token = CancellationToken::new();
        let out = Arc::new(std::sync::Mutex::new(Vec::new()));
        let served = tokio::task::LocalSet::new();
        served
            .run_until(async move {
                let done = {
                    let mut task_out = SharedOut(out.clone());
                    let cancel = token.clone();
                    tokio::task::spawn_local(async move {
                        cmd.serve_async(cancel, &rc, &mut task_out).await
                    })
                };

                // Wait for the "Listening on 127.0.0.1:<port>" announcement,
                // then poll the agent card so the test exercises a
                // mid-serve shutdown rather than a pre-start one.
                let addr = {
                    let mut announced = None;
                    for _ in 0..1500 {
                        let text = String::from_utf8_lossy(&out.lock().unwrap()).into_owned();
                        if let Some((_, rest)) = text.split_once("Listening on ") {
                            let line = rest.lines().next().unwrap_or("").trim();
                            if !line.is_empty() {
                                announced = Some(line.to_string());
                                break;
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    announced.expect("serve a2a never announced its listen address")
                };
                let card_url = format!("http://{addr}/.well-known/agent-card.json");
                let client = test_client();
                let mut started = false;
                for _ in 0..1500 {
                    if matches!(
                        client.get(&card_url).send().await,
                        Ok(response) if response.status().is_success()
                    ) {
                        started = true;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                assert!(started, "A2A server never started serving");

                token.cancel();
                let result = tokio::time::timeout(Duration::from_secs(30), done)
                    .await
                    .expect("serve_async did not return after cancellation")
                    .expect("serve_async task panicked");
                assert!(
                    result.is_ok(),
                    "serve_async must return Ok on cancellation: {result:?}"
                );
                assert!(session_db.exists(), "session.db must be created at startup");
            })
            .await;
    }

    /// Capture sink for the e2e test above: the announced listen address is
    /// read back from the shared buffer to derive the agent-card URL.
    struct SharedOut(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for SharedOut {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test client")
    }

    /// Extra (Rust-only): the CLI half of Go `runACPCommand` — the agent
    /// argument defaults to "" and the session-db path is tilde-expanded
    /// before the backend runs. Go covers this through `TestACPWithoutAgent`
    /// (ported below as `acp_without_agent`).
    #[test]
    fn acp_prepare_expands_session_db() {
        let _lock = lock();
        let home = tempfile::tempdir().unwrap();
        let _h = EnvGuard::set("HOME", home.path().to_str().unwrap());

        let cmd = match serve(&["acp", "-s", "~/agent/session.db"]).unwrap() {
            ServeSubcommand::Acp(c) => c,
            _ => unreachable!(),
        };
        let (agent_file, session_db) = cmd.prepare().unwrap();
        assert_eq!(agent_file, "", "omitted agent arg resolves to \"\"");
        assert_eq!(
            session_db,
            home.path().join("agent/session.db").to_string_lossy()
        );

        let cmd = match serve(&["acp", "myorg/agent:tag", "-s", "/abs/session.db"]).unwrap() {
            ServeSubcommand::Acp(c) => c,
            _ => unreachable!(),
        };
        let (agent_file, session_db) = cmd.prepare().unwrap();
        assert_eq!(agent_file, "myorg/agent:tag");
        assert_eq!(session_db, "/abs/session.db", "absolute paths pass through");
    }

    /// Go acp_test.go:40 `TestACPWithoutAgent` 1:1: HOME/USERPROFILE point
    /// at empty temp dirs, stdin is empty, `--session-db <tmp>/session.db`.
    /// The run finishes cleanly on stdin EOF and the session database
    /// exists afterwards.
    #[test]
    fn acp_without_agent() {
        let _lock = lock();
        let home = tempfile::tempdir().unwrap();
        let _h = EnvGuard::set("HOME", home.path().to_str().unwrap());
        let _up = EnvGuard::set("USERPROFILE", home.path().to_str().unwrap());
        let db_dir = tempfile::tempdir().unwrap();
        let session_db = db_dir.path().join("session.db");

        let m = build_command()
            .try_get_matches_from([
                "ruagent",
                "serve",
                "acp",
                "--session-db",
                session_db.to_str().unwrap(),
            ])
            .unwrap();
        let s = m.subcommand_matches("serve").unwrap();
        let command = ServeCmd::from_arg_matches(s).unwrap().command;

        let mut stdin = std::io::empty(); // Go: cmd.SetIn(strings.NewReader(""))
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut out,
            stderr: &mut err,
        };
        let mut ctx = Ctx {
            io: &mut io,
            root: RootFlags::default(),
            changed: Changed(Some(&m)),
            context: ruagent_core::Context::background(),
        };
        let result = ServeCmd { command }.run(&mut ctx);
        assert!(result.is_ok(), "Go require.NoError: {result:?}");
        assert!(session_db.exists(), "Go assert.FileExists(t, sessionDB)");
    }

    /// Extra (Rust-only, no Go counterpart at this layer): the full
    /// Stdio stand-ins for the handshake test, mirroring a real client: it
    /// keeps stdin open until the response lands. The watcher thread
    /// releases [`HeldStdin`] once the initialize response line shows up in
    /// the shared stdout buffer. Releasing only after `run` returns would
    /// deadlock — `run` returns when the connection closes, and the
    /// connection closes when stdin hits EOF. (With an immediate EOF the
    /// connection's `done` fires and `run` stops the agent before the
    /// spawned dispatch task ever runs; Go's SDK has the same race — its
    /// tests hold the pipe open.)
    struct HeldStdin {
        data: std::io::Cursor<Vec<u8>>,
        release: Arc<Mutex<bool>>,
    }

    impl HeldStdin {
        fn new(data: Vec<u8>, release: Arc<Mutex<bool>>) -> Self {
            Self {
                data: std::io::Cursor::new(data),
                release,
            }
        }
    }

    impl Read for HeldStdin {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = std::io::Read::read(&mut self.data, buf)?;
            if n > 0 {
                return Ok(n);
            }
            while !*self.release.lock().unwrap() {
                std::thread::yield_now();
            }
            Ok(0)
        }
    }

    impl Stdin for HeldStdin {}

    /// Polls the shared stdout buffer every 10 ms; releases on the response
    /// line or after 30 s so a broken handshake fails the assertions
    /// instead of hanging the suite.
    fn spawn_release_watcher(
        buf: Arc<Mutex<Vec<u8>>>,
        release: Arc<Mutex<bool>>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let responded = {
                    let b = buf.lock().unwrap();
                    String::from_utf8_lossy(&b).lines().any(|l| {
                        serde_json::from_str::<serde_json::Value>(l).is_ok_and(|v| {
                            v["id"] == serde_json::json!(0)
                                && (v.get("result").is_some() || v.get("error").is_some())
                        })
                    })
                };
                if responded || std::time::Instant::now() >= deadline {
                    *release.lock().unwrap() = true;
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        })
    }

    /// `serve acp` wiring over in-memory pipes — an `initialize` request on
    /// stdin comes back as a JSON-RPC result on stdout, proving the Io
    /// bridge, the SDK connection and the agent dispatch work together.
    #[test]
    fn acp_initialize_handshake_over_pipes() {
        let _lock = lock();
        let home = tempfile::tempdir().unwrap();
        let _h = EnvGuard::set("HOME", home.path().to_str().unwrap());
        let _up = EnvGuard::set("USERPROFILE", home.path().to_str().unwrap());
        // The default agent's model chain needs provider credentials to
        // resolve at load; dummy keys keep construction offline (the same
        // pattern the teamloader load tests use).
        let _o = EnvGuard::set("OPENAI_API_KEY", "dummy");
        let _a = EnvGuard::set("ANTHROPIC_API_KEY", "dummy");
        let db_dir = tempfile::tempdir().unwrap();
        let session_db = db_dir.path().join("session.db");

        let m = build_command()
            .try_get_matches_from([
                "ruagent",
                "serve",
                "acp",
                "--session-db",
                session_db.to_str().unwrap(),
            ])
            .unwrap();
        let s = m.subcommand_matches("serve").unwrap();
        let command = ServeCmd::from_arg_matches(s).unwrap().command;

        let request = concat!(
            r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}"#,
            "\n",
        );
        let buf = Arc::new(Mutex::new(Vec::new()));
        let out_buf = Arc::clone(&buf);
        let release = Arc::new(Mutex::new(false));
        let release_after = Arc::clone(&release);
        let watcher = spawn_release_watcher(Arc::clone(&buf), Arc::clone(&release));
        let mut stdin = HeldStdin::new(request.to_string().into_bytes(), release);
        let mut out = SharedOut(buf);
        let mut err = Vec::new();
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut out,
            stderr: &mut err,
        };
        let mut ctx = Ctx {
            io: &mut io,
            root: RootFlags::default(),
            changed: Changed(Some(&m)),
            context: ruagent_core::Context::background(),
        };
        let result = ServeCmd { command }.run(&mut ctx);
        let _ = watcher.join();
        // Safety net: if run returned without a response (watcher timed
        // out), unblock the stdin bridge so the scope join can finish.
        *release_after.lock().unwrap() = true;
        assert!(result.is_ok(), "serve acp: {result:?}");

        // The scope join orders the drain before the return, so the single
        // response line is already in the shared buffer: check the JSON-RPC
        // envelope.
        let text = String::from_utf8(out_buf.lock().unwrap().clone()).unwrap();
        let line = text.lines().next().expect("initialize response line");
        let resp: serde_json::Value = serde_json::from_str(line).expect("valid JSON-RPC");
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], 0);
        let result = &resp["result"];
        assert_eq!(result["protocolVersion"], 1, "initialize result: {resp}");
        assert!(
            result["agentCapabilities"]["loadSession"].is_boolean(),
            "agent capabilities: {resp}"
        );
        assert!(result["authMethods"].is_array(), "auth methods: {resp}");
        assert!(session_db.exists());
    }

    #[test]
    fn exact_args_commands() {
        for sub in ["a2a", "ag-ui", "ahp", "api", "chat"] {
            assert!(serve(&[sub]).is_err(), "{sub} requires one arg");
            assert!(
                serve(&[sub, "a.yaml", "b.yaml"]).is_err(),
                "{sub} rejects two"
            );
            assert!(serve(&[sub, "a.yaml"]).is_ok(), "{sub}");
        }
    }

    #[test]
    fn defaults() {
        match serve(&["api", "a.yaml"]).unwrap() {
            ServeSubcommand::Api(c) => {
                assert_eq!(c.listen, "127.0.0.1:8080");
                assert_eq!(c.session_db, "session.db");
                assert_eq!(c.stream_coalesce_window, Duration::from_millis(50));
            }
            _ => unreachable!(),
        }
        match serve(&["chat", "a.yaml"]).unwrap() {
            ServeSubcommand::Chat(c) => {
                assert_eq!(c.listen, "127.0.0.1:8083");
                assert_eq!(c.request_timeout, Duration::from_secs(300));
                assert_eq!(c.conversation_ttl, Duration::from_secs(1800));
                assert_eq!(c.max_idle_runtimes, 4);
            }
            _ => unreachable!(),
        }
        match serve(&["ag-ui", "a.yaml"]).unwrap() {
            ServeSubcommand::AgUi(c) => assert_eq!(
                (c.listen.as_str(), c.max_request_size),
                ("127.0.0.1:8084", 32 << 20)
            ),
            _ => unreachable!(),
        }
        assert_eq!(mcp(&["a.yaml"]).listen, "127.0.0.1:8081");
    }

    #[test]
    fn api_session_workingdir_root_flag() {
        let cmd = build_command();
        let api = cmd
            .find_subcommand("serve")
            .unwrap()
            .find_subcommand("api")
            .unwrap();
        let arg = api
            .get_arguments()
            .find(|a| a.get_long() == Some("session-workingdir-root"))
            .unwrap();
        assert!(!arg.is_hide_set());
        assert_eq!(arg.get_default_values(), [""]);
        match serve(&[
            "api",
            "a.yaml",
            "--session-workingdir-root",
            "/srv/workspaces",
        ])
        .unwrap()
        {
            ServeSubcommand::Api(c) => assert_eq!(c.session_workingdir_root, "/srv/workspaces"),
            _ => unreachable!(),
        }
    }

    #[test]
    fn api_pull_interval_requires_remote_ref() {
        let ServeSubcommand::Api(c) =
            serve(&["api", "./agent.yaml", "--pull-interval", "5"]).unwrap()
        else {
            unreachable!()
        };
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .contains("--pull-interval"));
        let ServeSubcommand::Api(c) =
            serve(&["api", "myorg/agent:tag", "--pull-interval", "5"]).unwrap()
        else {
            unreachable!()
        };
        assert!(c.validate().is_ok());
        assert!(serve(&["api", "a.yaml", "--fake=a", "--record=b"]).is_err());
    }

    /// Go `TestMCPHTTPSafetyAndAuthenticationFlagsRequireHTTP` (all 4 rows:
    /// the three non-attach flags plus the `--attach` conflict row).
    #[test]
    fn mcp_http_safety_and_authentication_flags_require_http() {
        for (args, want) in [
            (vec!["a.yaml", "--safety", "strict"], "require --http"),
            (vec!["a.yaml", "--auth-token", "t"], "require --http"),
            (vec!["a.yaml", "--insecure-no-auth"], "require --http"),
            (vec!["--attach", "--safety", "strict"], "--http-only"),
        ] {
            let err = mcp(&args).validate().unwrap_err().to_string();
            assert!(err.contains(want), "{want:?} not in: {err}");
        }
        assert!(mcp(&["a.yaml", "--http", "--safety", "strict"])
            .validate()
            .is_ok());
    }

    #[test]
    fn mcp_keepalive() {
        assert!(
            mcp(&["a.yaml", "--mcp-keepalive", "30s"])
                .validate()
                .is_ok(),
            "accepted for stdio"
        );
        let err = mcp(&["a.yaml", "--http", "--mcp-keepalive", "30s"])
            .validate()
            .unwrap_err()
            .to_string();
        assert!(err.contains("--mcp-keepalive is not supported with --http"));
        let err = mcp(&["--attach", "--mcp-keepalive", "30s"])
            .validate()
            .unwrap_err()
            .to_string();
        assert!(err.contains("--mcp-keepalive cannot be used with --attach"));
    }

    #[test]
    fn mcp_attach() {
        let mut c = mcp(&["--attach"]);
        c.validate().unwrap();
        assert_eq!(c.attach, ATTACH_LATEST);
        let mut c = mcp(&["--attach", "sess-123"]);
        c.validate().unwrap();
        assert_eq!(
            c.attach, "sess-123",
            "space-separated value selects the named tab"
        );
        let mut c = mcp(&["--attach=abc"]);
        c.validate().unwrap();
        assert_eq!(c.attach, "abc");
        let err = mcp(&["--attach", "--http"])
            .validate()
            .unwrap_err()
            .to_string();
        assert!(err.contains("cannot be used with --attach"));
    }

    #[test]
    fn mcp_requires_agent_file_and_auth_for_public_http() {
        assert!(mcp(&[])
            .validate()
            .unwrap_err()
            .to_string()
            .contains("agent file is required"));
        let err = mcp(&["a.yaml", "--http", "--listen", "0.0.0.0:9000"])
            .validate()
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "non-loopback MCP HTTP listeners require --auth-token or --insecure-no-auth"
        );
        assert!(mcp(&[
            "a.yaml",
            "--http",
            "-l",
            "0.0.0.0:9000",
            "--auth-token",
            "t"
        ])
        .validate()
        .is_ok());
    }

    #[test]
    fn chat_validation() {
        let _g = lock();
        let ServeSubcommand::Chat(c) = serve(&["chat", "a.yaml", "-l", "0.0.0.0:1"]).unwrap()
        else {
            unreachable!()
        };
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .contains("non-loopback chat listeners require --api-key"));
        let _e = EnvGuard::set("RUAGENT_TEST_CHAT_KEY", "");
        let ServeSubcommand::Chat(c) =
            serve(&["chat", "a.yaml", "--api-key-env", "RUAGENT_TEST_CHAT_KEY"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(
            c.validate().unwrap_err().to_string(),
            r#"environment variable "RUAGENT_TEST_CHAT_KEY" is empty or not set"#
        );
        let _e2 = EnvGuard::set("RUAGENT_TEST_CHAT_KEY", "k");
        let ServeSubcommand::Chat(c) = serve(&[
            "chat",
            "a.yaml",
            "-l",
            "0.0.0.0:1",
            "--api-key-env",
            "RUAGENT_TEST_CHAT_KEY",
        ])
        .unwrap() else {
            unreachable!()
        };
        assert!(c.validate().is_ok());
    }

    #[test]
    fn ahp_validation() {
        let ServeSubcommand::Ahp(c) = serve(&["ahp", "a.yaml", "--safety", "nope"]).unwrap() else {
            unreachable!()
        };
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .contains("invalid --safety value"));
        let ServeSubcommand::Ahp(c) = serve(&["ahp", "a.yaml", "-l", "0.0.0.0:1"]).unwrap() else {
            unreachable!()
        };
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .contains("non-loopback AHP listeners"));
    }

    #[test]
    fn agui_validation_and_warnings() {
        let ServeSubcommand::AgUi(c) =
            serve(&["ag-ui", "a.yaml", "--max-request-size", "0"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(
            c.validate().unwrap_err().to_string(),
            "--max-request-size must be positive"
        );
        let ServeSubcommand::AgUi(c) =
            serve(&["ag-ui", "a.yaml", "--cors-origin", "not-an-origin"]).unwrap()
        else {
            unreachable!()
        };
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .starts_with("invalid --cors-origin"));
        let ServeSubcommand::AgUi(c) = serve(&["ag-ui", "a.yaml", "--cors-origin", ",,"]).unwrap()
        else {
            unreachable!()
        };
        assert!(c.validate().is_err());
        let ServeSubcommand::AgUi(c) = serve(&[
            "ag-ui",
            "a.yaml",
            "--tool-approval",
            "--safety",
            "autonomous",
        ])
        .unwrap() else {
            unreachable!()
        };
        assert!(c.warnings()[0].contains("autonomous safety policy"));
        let ServeSubcommand::AgUi(c) =
            serve(&["ag-ui", "a.yaml", "--shared-state", "--safety", "strict"]).unwrap()
        else {
            unreachable!()
        };
        assert!(c.warnings()[0].contains("--shared-state has no effect"));
        let ServeSubcommand::AgUi(c) =
            serve(&["ag-ui", "a.yaml", "-l", "0.0.0.0:1", "--insecure-no-auth"]).unwrap()
        else {
            unreachable!()
        };
        assert!(c.validate().is_ok());
    }

    #[test]
    fn a2a_validation() {
        let ServeSubcommand::A2a(c) = serve(&["a2a", "a.yaml", "-l", "0.0.0.0:1"]).unwrap() else {
            unreachable!()
        };
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .contains("non-loopback A2A listeners"));
        let ServeSubcommand::A2a(c) = serve(&[
            "a2a",
            "a.yaml",
            "--cors-origin",
            "https://a.example.com, ~^https://.*\\.example\\.com$",
        ])
        .unwrap() else {
            unreachable!()
        };
        assert!(c.validate().is_ok());
        let ServeSubcommand::A2a(c) = serve(&["a2a", "a.yaml", "--cors-origin", "~("]).unwrap()
        else {
            unreachable!()
        };
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .contains("invalid CORS regex"));
    }
}
