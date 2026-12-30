//! Port of `pkg/codingharness/claudepermissions.go`: for one turn, a
//! loopback MCP server exposes `permission_prompt`, which Claude Code
//! consults (`--permission-prompt-tool`) before a tool that waits for the
//! user; [`super::claudequestions`] answers it through elicitation.
//!
//! Deviation: Go serves the tool with the MCP Go SDK's stateless
//! streamable-HTTP handler; here a minimal JSON-RPC handler answers the
//! four methods the client uses (`initialize`, `notifications/*`,
//! `tools/list`, `tools/call`, plus `ping`) with JSON responses.

use std::path::PathBuf;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use rand::distributions::{Alphanumeric, DistString};
use ruagent_core::elicitation::ElicitationHandler;
use ruagent_core::Context;
use serde_json::{json, Map, Value};

use super::base::{CliProvider, EffortCapabilities, StreamParser, StreamValidator};
use super::claudequestions;

/// Go `claudePermissionServerName`.
pub const SERVER_NAME: &str = "docker-agent-harness";
/// Go `claudePermissionToolName`.
pub const TOOL_NAME: &str = "permission_prompt";
/// Go `claudePermissionTimeout`: without it Claude Code abandons an HTTP
/// tool call after 60 seconds.
const PERMISSION_TIMEOUT: Duration = Duration::from_secs(24 * 3600);

/// Go `claudePermissionServer`: alive for one turn; dropping it stops the
/// server, cancels open questions and removes the config directory.
pub struct PermissionServer {
    cancel: tokio_util::sync::CancellationToken,
    dir: PathBuf,
    pub flags: Vec<String>,
}

impl Drop for PermissionServer {
    fn drop(&mut self) {
        self.cancel.cancel();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Clone)]
struct ServerState {
    token: String,
    turn: Context,
    elicit: ElicitationHandler,
}

/// Go `startClaudePermissionServer`. The bearer token lives in the MCP
/// config file (0600, in a 0700 directory), not on the command line.
pub async fn start(ctx: &Context, elicit: ElicitationHandler) -> std::io::Result<PermissionServer> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let token = Alphanumeric.sample_string(&mut rand::thread_rng(), 32);
    // Cancelled on drop, so a question still open when the CLI exits ends
    // with the turn.
    let turn = ctx.child();
    let cancel = turn.cancel.clone();
    let state = ServerState {
        token: token.clone(),
        turn,
        elicit,
    };
    let app = Router::new().route("/mcp", post(handle)).with_state(state);
    let shutdown = cancel.clone();
    tokio::spawn(async move {
        let serve = axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled().await });
        if let Err(e) = serve.await {
            tracing::warn!(error = %e, "Claude Code permission prompt server stopped");
        }
    });

    let dir = std::env::temp_dir().join(format!(
        "docker-agent-claude-{}",
        Alphanumeric.sample_string(&mut rand::thread_rng(), 12)
    ));
    let mut server = PermissionServer {
        cancel,
        dir: dir.clone(),
        flags: Vec::new(),
    };
    create_private_dir(&dir)?;
    let config = json!({
        "mcpServers": {
            SERVER_NAME: {
                "type": "http",
                "url": format!("http://{addr}/mcp"),
                "headers": {"Authorization": format!("Bearer {token}")},
                "timeout": PERMISSION_TIMEOUT.as_millis() as u64,
            },
        },
    });
    let config_path = dir.join("mcp.json");
    ruagent_support::atomicfile::write(&config_path, config.to_string().as_bytes(), 0o600)?;
    server.flags = vec![
        "--mcp-config".into(),
        config_path.to_string_lossy().into_owned(),
        "--permission-prompt-tool".into(),
        format!("mcp__{SERVER_NAME}__{TOOL_NAME}"),
    ];
    Ok(server)
}

fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(dir)
    }
}

/// Go `requireBearerToken` (constant-time compare) + the MCP handler.
async fn handle(State(st): State<ServerState>, headers: HeaderMap, body: Bytes) -> Response {
    let want = format!("Bearer {}", st.token);
    let got = headers
        .get(axum::http::header::AUTHORIZATION)
        .map(|v| v.as_bytes())
        .unwrap_or_default();
    if !constant_time_eq(got, want.as_bytes()) {
        return (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response();
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return jsonrpc_error(Value::Null, -32700, "parse error");
    };
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let Some(id) = id else {
        // Notifications get no response body.
        return StatusCode::ACCEPTED.into_response();
    };
    let result = match method {
        "initialize" => json!({
            "protocolVersion": req["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER_NAME, "version": ruagent_support::version::VERSION},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": [tool_definition()]}),
        "tools/call" => {
            if req["params"]["name"].as_str() != Some(TOOL_NAME) {
                return jsonrpc_error(id, -32602, "unknown tool");
            }
            let args = req["params"]["arguments"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            let tool_name = args
                .get("tool_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let input = args
                .get("input")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_else(Map::new);
            // Runs under the turn's context; a dropped request drops this future.
            let decision = claudequestions::decide(&st.turn, &st.elicit, &tool_name, input).await;
            let text = serde_json::to_string(&decision).unwrap_or_default();
            json!({"content": [{"type": "text", "text": text}]})
        }
        _ => return jsonrpc_error(id, -32601, "method not found"),
    };
    axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Response {
    axum::Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
        .into_response()
}

fn tool_definition() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "Asks the docker-agent user before a Claude Code tool that needs them.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": {"type": "string"},
                "input": {"type": "object"},
                "tool_use_id": {"type": "string"},
            },
            "required": ["tool_name", "input"],
        },
    })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Go `claudePermissionArgs`: the upstream argv with the permission
/// flags right after the binary (Go `withClaudeFlags`).
pub struct WithPermissionFlags<'a> {
    pub inner: &'a dyn CliProvider,
    pub flags: &'a [String],
}

impl WithPermissionFlags<'_> {
    fn with_flags(&self, mut args: Vec<String>) -> Vec<String> {
        if args.is_empty() {
            return args;
        }
        let rest = args.split_off(1);
        args.extend(self.flags.iter().cloned());
        args.extend(rest);
        args
    }
}

impl CliProvider for WithPermissionFlags<'_> {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn print_args(&self, prompt: &str) -> Vec<String> {
        self.with_flags(self.inner.print_args(prompt))
    }
    fn resume_args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        self.with_flags(self.inner.resume_args(session_id, prompt))
    }
    fn new_parser(&self) -> Box<dyn StreamParser> {
        self.inner.new_parser()
    }
    fn new_stream_validator(&self) -> Option<Box<dyn StreamValidator>> {
        self.inner.new_stream_validator()
    }
    fn effort_capabilities(&self) -> Option<EffortCapabilities> {
        self.inner.effort_capabilities()
    }
}
