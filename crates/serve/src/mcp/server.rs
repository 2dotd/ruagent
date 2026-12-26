//! Port of docker-agent `pkg/mcp/server.go`: serve an agent (or a whole
//! team) as an MCP server over stdio or stateless HTTP.
//!
//! Go leans on the go-sdk's reflection (`mcp.AddTool` with typed
//! `ToolInput`/`ToolOutput` + `tools.MustSchemaFor`); rmcp has no equivalent,
//! so the tool schemas are hand-written [`JsonObject`]s that mirror the
//! generated shape, and `tools/call` arguments are validated by deserializing
//! into [`ToolInput`] manually (the go-sdk reports schema failures as
//! `validating "arguments": ...` tool errors; see [`call_tool`]).
//!
//! OTel instrumentation (`otelmcp.StartServer`, `otelhttp.NewHandler`) is
//! skipped: the `ruagent-telemetry` crate is not ported yet.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData as McpError,
    Implementation, ListToolsResult, PaginatedRequestParams, ServerConfig, ServerCapabilities,
    Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, serve_server};
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::Context;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::Runtime;
use ruagent_runtime::session::{SafetyPolicy, Session, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_support::version::VERSION;
use serde::{Deserialize, Serialize};

use ruagent_support::httpsec;
use crate::mcp::serveteam::{self, TeamLoader};

/// Go `mcp.ToolInput`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolInput {
    pub message: String,
}

/// Go `mcp.ToolOutput`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolOutput {
    pub response: String,
}

/// Go `mcp.HTTPOptions`.
#[derive(Default)]
pub struct HTTPOptions {
    /// Go `CLISafety`: the `--safety` flag value ("" = unset).
    pub cli_safety: String,
    /// Go `AuthToken`: bearer token guarding the HTTP endpoint ("" = open).
    pub auth_token: String,
    /// Go `Out`: where the "listening on" line is printed (None = silent).
    pub out: Option<Box<dyn Write + Send>>,
    /// Go `OnSafetyPolicy`: resolved-policy callback.
    pub on_safety_policy: Option<Arc<dyn Fn(ruagent_teamloader::servesafety::Resolved) + Send + Sync>>,
}

/// The agent MCP server: one tool per exposed agent. Go builds an
/// `*mcp.Server` with one registered handler closure per agent; rmcp servers
/// are single handlers, so the per-agent closures collapse into
/// [`agent_for_tool`] plus the shared run state.
#[derive(Clone)]
pub struct AgentMcpServer {
    team: Arc<Team>,
    safety: SafetyPolicy,
    working_dir: String,
    tools: Vec<Tool>,
    /// Tool name → agent name (the two differ when `--tool-name` is set).
    agent_for_tool: BTreeMap<String, String>,
}

impl std::fmt::Debug for AgentMcpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentMcpServer")
            .field("agents", &self.team.agent_names())
            .field("safety", &self.safety)
            .field("working_dir", &self.working_dir)
            .field("tools", &self.tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>())
            .finish()
    }
}

impl ServerHandler for AgentMcpServer {
    /// Go `mcp.NewServer(&mcp.Implementation{Name: "docker agent",
    /// Version: version.Version}, ...)`.
    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::default();
        capabilities.tools = Some(rmcp::model::ToolsCapability::default());
        ServerConfig::new(capabilities).with_server_info(Implementation::new("docker agent", VERSION))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    /// Go `mcp.AddTool` dispatch: unknown tool → JSON-RPC invalid params;
    /// argument schema failure → tool error result; handler error → tool
    /// error result; success → JSON-encoded [`ToolOutput`] as both the text
    /// content and `structuredContent`.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, McpError> {
        let tool_name = request.name.as_ref();
        let Some(agent_name) = self.agent_for_tool.get(tool_name) else {
            // Go SDK: jsonrpc.Error{CodeInvalidParams, "unknown tool %q"}.
            return Err(McpError::invalid_params(
                format!("unknown tool {tool_name:?}"),
                None,
            ));
        };

        // Go SDK validates `params.arguments` against the input schema before
        // unmarshaling; rmcp does no validation, so deserialize manually.
        let input = match &request.arguments {
            Some(args) => match serde_json::from_value::<ToolInput>(serde_json::Value::Object(
                args.clone(),
            )) {
                Ok(input) => input,
                Err(e) => {
                    return Ok(CallToolResponse::Complete(tool_error(format!(
                        "validating \"arguments\": {e}"
                    ))));
                }
            },
            // Go: nil arguments leave the zero-value input in place.
            None => ToolInput {
                message: String::new(),
            },
        };

        match self
            .run_agent(&context, agent_name, &input.message)
            .await
        {
            Ok(response) => {
                let out = ToolOutput { response };
                let out_json = serde_json::to_value(&out).expect("ToolOutput serializes");
                let text = serde_json::to_string(&out_json).expect("JSON re-serializes");
                let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
                result.structured_content = Some(out_json);
                Ok(CallToolResponse::Complete(result))
            }
            Err(e) => Ok(CallToolResponse::Complete(tool_error(e.to_string()))),
        }
    }
}

/// Go `createToolHandler`'s body: run the agent on a fresh MCP tool-call
/// session and return its last assistant message.
impl AgentMcpServer {
    async fn run_agent(
        &self,
        context: &RequestContext<RoleServer>,
        agent_name: &str,
        message: &str,
    ) -> Result<String> {
        let agent = self
            .team
            .agent(agent_name)
            .map_err(|e| anyhow!("failed to get agent: {e}"))?;

        let session = new_tool_call_session(
            &agent,
            message,
            self.safety,
            &self.working_dir,
        );

        let runtime = ruagent_runtime::runtime::LocalRuntime::builder((*self.team).clone())
            .with_current_agent(agent_name)
            .build()
            .map_err(|e| anyhow!("failed to create runtime: {e}"))?;

        // Go passes the MCP request ctx into rt.Run; ruagent_core::Context
        // cannot be built from rmcp's cancellation token, so cancellation is
        // raced here instead (the run future is dropped on cancel).
        let run_ctx = Context::background();
        tokio::select! {
            r = runtime.run(&run_ctx, session.clone()) => {
                r.map_err(|e| anyhow!("agent execution failed: {e}"))?;
            }
            _ = context.ct.cancelled() => {
                return Err(anyhow!("agent execution failed: request cancelled"));
            }
        }

        let last = session
            .read()
            .expect("session lock poisoned")
            .get_last_assistant_message_content();
        // Go `cmp.Or(sess.GetLastAssistantMessageContent(), "No response from agent")`.
        Ok(if last.is_empty() {
            "No response from agent".to_string()
        } else {
            last
        })
    }
}

/// Go `createToolHandler`'s error wrapping: a regular handler error becomes a
/// tool error result (`CallToolResult.SetError`), not a protocol error.
fn tool_error(message: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

/// Go `StartMCPServer`: create the server (full team load, autonomous
/// policy) and serve it over stdio until the transport closes.
///
/// `loader` is the [`TeamLoader`] seam standing in for Go's
/// `teamloader.Load`; the production CLI supplies the real loader.
pub async fn start_mcp_server(
    ctx: &Context,
    agent_filename: &str,
    agent_name: &str,
    run_config: &RuntimeConfig,
    loader: &dyn TeamLoader,
) -> Result<()> {
    let (server, mut loaded) =
        create_mcp_server(ctx, agent_filename, agent_name, run_config, loader).await?;

    let running = match serve_server(server, rmcp::transport::io::stdio()).await {
        Ok(running) => running,
        Err(e) => {
            loaded.stop(ctx);
            return Err(anyhow!("MCP server error: {e}"));
        }
    };
    let quit = running
        .waiting()
        .await
        .map_err(|e| anyhow!("MCP server error: {e}"))?;
    loaded.stop(ctx);
    // Go surfaces a transport/server failure as "MCP server error: %w"; a
    // clean transport close (or cancellation) is not an error.
    match quit {
        rmcp::service::QuitReason::JoinError(e) => {
            Err(anyhow!("MCP server error: {e}"))
        }
        _ => Ok(()),
    }
}

/// Go `StartHTTPServer`: fail fast on keep-alive, load the team through
/// [`serveteam::load`] (safety resolution + callback), then serve the
/// stateless streamable-HTTP handler (optionally bearer-guarded) on
/// `listener` until `ctx` is cancelled.
pub async fn start_http_server(
    ctx: &Context,
    agent_filename: &str,
    agent_name: &str,
    run_config: &RuntimeConfig,
    listener: std::net::TcpListener,
    options: HTTPOptions,
    loader: &dyn TeamLoader,
) -> Result<()> {
    // Go: reject nonzero keep-alive BEFORE any config or team loading — the
    // stateless transport rejects server-initiated requests such as ping.
    if !run_config.mcp_keep_alive.is_zero() {
        bail!("MCP keep-alive is not supported over stateless HTTP; use the stdio transport instead");
    }

    let addr = listener
        .local_addr()
        .context("reading listener address")?;
    let mut loaded = serveteam::load(
        ctx,
        agent_filename,
        agent_name,
        run_config,
        &options.cli_safety,
        options.on_safety_policy.as_deref(),
        loader,
    )
    .await
    .map_err(|e| anyhow!(e))?;

    let server = create_mcp_server_for_team(
        ctx,
        loaded.team.clone(),
        agent_filename,
        agent_name,
        run_config,
        loaded.safety.policy,
    )
    .await?;

    if let Some(mut out) = options.out {
        // Go `fmt.Fprintf(options.Out, ...)` — write errors are ignored.
        let _ = writeln!(out, "MCP HTTP server listening on http://{addr}");
        let _ = out.flush();
    }

    let mut app = new_streamable_http_handler(server);
    if !options.auth_token.is_empty() {
        // Go wraps the handler in httpsec.BearerAuth; the check runs before
        // the MCP service sees the request.
        app = app.layer(httpsec::bearer_auth(&options.auth_token));
    }

    // Go: ctx.Done() → graceful shutdown (bounded); serve error (other than
    // ErrServerClosed) → return it. axum's graceful shutdown covers both.
    let incoming = tokio::net::TcpListener::from_std(listener)
        .context("converting listener")?;
    let serve = axum::serve(incoming, app).with_graceful_shutdown({
        let ctx = ctx.clone();
        async move {
            ctx.cancelled().await;
        }
    });
    let result = serve.await.context("HTTP MCP server error");
    loaded.stop(ctx);
    result
}

/// Go `newStreamableHTTPHandler`: the stateless streamable-HTTP router around
/// a server. Never assigns sessions (GET/DELETE are rejected with 405 and
/// server-initiated requests such as ping are off), so keep-alive cannot work.
pub(crate) fn new_streamable_http_handler(server: AgentMcpServer) -> axum::Router {
    let service = rmcp::transport::StreamableHttpService::new(
        move || Ok::<_, std::io::Error>(server.clone()),
        Arc::new(rmcp::transport::streamable_http_server::session::never::NeverSessionManager::default()),
        rmcp::transport::StreamableHttpServerConfig::default().with_legacy_session_mode(false),
    );
    axum::Router::new().fallback_service(service)
}

/// Go `createMCPServer`: resolve the source, load the team, build the server
/// with the autonomous policy (the stdio path never resolves CLI safety).
/// Returns the server plus the loaded team so the caller can stop toolsets.
pub async fn create_mcp_server(
    ctx: &Context,
    agent_filename: &str,
    agent_name: &str,
    run_config: &RuntimeConfig,
    loader: &dyn TeamLoader,
) -> Result<(AgentMcpServer, serveteam::LoadedTeam)> {
    let source = ruagent_configload::config::sources::resolve(agent_filename, None, &Default::default())
        .map_err(|e| anyhow!(e))?;
    let mut loaded = loader
        .load(ctx, source, run_config)
        .await
        .map_err(|e| anyhow!("failed to load agents: {e}"))?;

    match create_mcp_server_for_team(
        ctx,
        loaded.team.clone(),
        agent_filename,
        agent_name,
        run_config,
        SafetyPolicy::Autonomous,
    )
    .await
    {
        Ok(server) => Ok((server, loaded)),
        Err(e) => {
            // Go: cleanup() on the error path.
            loaded.stop(ctx);
            Err(e)
        }
    }
}

/// Go `createMCPServerForTeam`: validate the agent selection, capture the
/// working dir, and build one tool per exposed agent.
pub async fn create_mcp_server_for_team(
    ctx: &Context,
    team: Arc<Team>,
    agent_filename: &str,
    agent_name: &str,
    run_config: &RuntimeConfig,
    safety: SafetyPolicy,
) -> Result<AgentMcpServer> {
    let mut agent_names = team.agent_names();
    if !agent_name.is_empty() {
        if !agent_names.iter().any(|n| n == agent_name) {
            bail!("agent {agent_name} not found in {agent_filename}");
        }
        agent_names = vec![agent_name.to_string()];
    }

    if !run_config.mcp_tool_name.is_empty() && agent_names.len() > 1 {
        bail!("--tool-name can only be used when exactly one agent is exposed");
    }

    let working_dir = capture_local_working_dir(&run_config.working_dir)?;

    let mut tools = Vec::new();
    let mut agent_for_tool = BTreeMap::new();
    for name in &agent_names {
        let ag = team
            .agent(name)
            .map_err(|e| anyhow!("failed to get agent {name}: {e}"))?;

        // Go `cmp.Or(ag.Description(), fmt.Sprintf("Run the %s agent", agentName))`.
        let description = if ag.description().is_empty() {
            format!("Run the {name} agent")
        } else {
            ag.description().to_string()
        };

        let mut annotations = agent_tool_annotations(ctx, &ag)
            .await
            .map_err(|e| anyhow!("failed to compute annotations for agent {name}: {e}"))?;
        // Go sets annotations.Title = description after computing hints.
        annotations.title = Some(description.clone());

        let tool_name = if run_config.mcp_tool_name.is_empty() {
            name.clone()
        } else {
            run_config.mcp_tool_name.clone()
        };
        agent_for_tool.insert(tool_name.clone(), name.clone());
        let mut tool = Tool::new(tool_name, description, Arc::new(tool_input_schema()));
        tool.output_schema = Some(Arc::new(tool_output_schema()));
        tool.annotations = Some(annotations);
        tools.push(tool);
    }

    Ok(AgentMcpServer {
        team,
        safety,
        working_dir,
        tools,
        agent_for_tool,
    })
}

/// Go `agentToolAnnotations`: derive aggregate MCP hints from the agent's
/// tools. `None` destructive/open-world hints default to true (MCP spec);
/// only the spec default is emitted explicitly when no tool trips it.
pub async fn agent_tool_annotations(
    ctx: &Context,
    ag: &Agent,
) -> Result<ToolAnnotations> {
    let all_tools = ag.tools(ctx).await?;

    let mut read_only = true;
    let mut destructive = false;
    let mut idempotent = true;
    let mut open_world = false;

    for tool in &all_tools {
        let a = &tool.annotations;
        // Go plain bools: zero value (None here) means false.
        if !a.read_only_hint.unwrap_or(false) || tool.delegation {
            read_only = false;
        }
        if !a.idempotent_hint.unwrap_or(false) || tool.delegation {
            idempotent = false;
        }
        // *bool hints default to true per the MCP spec; None means "assumed true".
        if a.destructive_hint.unwrap_or(true) {
            destructive = true;
        }
        if a.open_world_hint.unwrap_or(true) {
            open_world = true;
        }
    }

    let mut annotations = ToolAnnotations::default();
    annotations.read_only_hint = Some(read_only);
    annotations.idempotent_hint = Some(idempotent);
    // Only set the *bool fields explicitly when they differ from the spec
    // default (true), so None keeps its "default" semantics on the wire.
    if !destructive {
        annotations.destructive_hint = Some(false);
    }
    if !open_world {
        annotations.open_world_hint = Some(false);
    }
    Ok(annotations)
}

/// Go `newToolCallSession`: a fresh, unpinned, pre-approved session for one
/// tool call.
pub(crate) fn new_tool_call_session(
    ag: &Agent,
    message: &str,
    safety: SafetyPolicy,
    working_dir: &str,
) -> SharedSession {
    let mut session = Session::new()
        .with_title("MCP tool call")
        .with_max_iterations(ag.max_iterations())
        .with_max_consecutive_tool_calls(ag.max_consecutive_tool_calls())
        .with_max_old_tool_call_tokens(ag.max_old_tool_call_tokens())
        .with_max_tool_result_tokens(ag.max_tool_result_tokens())
        .with_user_message(message)
        .with_tools_approved(true)
        .with_non_interactive(true)
        .with_working_dir(working_dir);
    session.set_safety_policy(safety);
    session.shared()
}

/// Go `session.CaptureLocalWorkingDir`: trim; empty → the cleaned cwd,
/// otherwise the cleaned absolute path. Errors are wrapped
/// "capturing workspace root: %w".
pub(crate) fn capture_local_working_dir(working_dir: &str) -> Result<String> {
    let trimmed = working_dir.trim();
    let path = if trimmed.is_empty() {
        std::env::current_dir().map_err(|e| anyhow!("capturing workspace root: {e}"))?
    } else {
        let p = std::path::Path::new(trimmed);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| anyhow!("capturing workspace root: {e}"))?
                .join(p)
        }
    };
    Ok(ruagent_support::paths::clean(path).display().to_string())
}

/// Go `tools.MustSchemaFor[ToolInput]()`: hand-written to mirror the
/// jsonschema-tag output (`message` required, described).
fn tool_input_schema() -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_str(
        r#"{
            "type": "object",
            "properties": {
                "message": {
                    "type": "string",
                    "description": "the message to send to the agent"
                }
            },
            "required": ["message"]
        }"#,
    )
    .expect("valid JSON schema")
}

/// Go `tools.MustSchemaFor[ToolOutput]()`.
fn tool_output_schema() -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_str(
        r#"{
            "type": "object",
            "properties": {
                "response": {
                    "type": "string",
                    "description": "the response from the agent"
                }
            },
            "required": ["response"]
        }"#,
    )
    .expect("valid JSON schema")
}
