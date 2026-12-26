//! Port of docker-agent `pkg/mcp/attach.go`: an MCP server that drives a
//! running ruagent session through its HTTP control plane (`send` +
//! `transcript` tools), plus the session-ID resolution used by `--attach`.
//!
//! The Go client (`pkg/runtime/remote`) is the [`remote::ControlPlane`] seam
//! in `crate::mcp::remote`; production uses [`remote::HttpClient`].

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData as McpError,
    Implementation, ListToolsResult, PaginatedRequestParams, ServerConfig, ServerCapabilities,
    Tool,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, serve_server};
use ruagent_core::Context;
use ruagent_server::api::Message;
use ruagent_support::version::VERSION;
use serde::{Deserialize, Serialize};

use crate::mcp::remote::{self, ControlPlane};

/// Go `mcp.SendInput`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SendInput {
    pub message: String,
    /// Go `followup,omitempty`: queue as end-of-turn follow-up instead of
    /// mid-turn steer.
    #[serde(default)]
    pub followup: bool,
}

/// Go `mcp.SendOutput`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SendOutput {
    pub status: String,
}

/// Go `mcp.TranscriptInput`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct TranscriptInput {
    /// Go `limit,omitempty`: max number of recent messages (0 = all).
    #[serde(default)]
    pub limit: i32,
}

/// Go `mcp.TranscriptOutput`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TranscriptOutput {
    pub title: String,
    pub messages: Vec<TranscriptM>,
}

/// Go `mcp.TranscriptM`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TranscriptM {
    pub role: String,
    pub content: String,
}

/// The attach server: Go `AttachServer`'s `*mcp.Server` with the two
/// registered tool closures collapsed into one [`ServerHandler`] dispatch.
#[derive(Clone)]
pub struct AttachMcpServer {
    client: Arc<dyn ControlPlane>,
    session_id: String,
}

impl std::fmt::Debug for AttachMcpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachMcpServer")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

impl AttachMcpServer {
    fn tools(&self) -> Vec<Tool> {
        let mut send = Tool::new(
            "send",
            format!(
                "Send a message to the running docker-agent session {}.",
                self.session_id
            ),
            Arc::new(send_input_schema()),
        );
        send.output_schema = Some(Arc::new(send_output_schema()));
        let mut transcript = Tool::new(
            "transcript",
            format!(
                "Read the transcript of the running docker-agent session {}.",
                self.session_id
            ),
            Arc::new(transcript_input_schema()),
        );
        transcript.output_schema = Some(Arc::new(transcript_output_schema()));
        vec![send, transcript]
    }
}

impl ServerHandler for AttachMcpServer {
    /// Go `mcp.NewServer(&mcp.Implementation{Name: "docker-agent (attached)", ...})`.
    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::default();
        capabilities.tools = Some(rmcp::model::ToolsCapability::default());
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("docker-agent (attached)", VERSION))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, McpError> {
        let tool_name = request.name.as_ref();
        match tool_name {
            "send" => {
                let input = match validate::<SendInput>(&request) {
                    Ok(input) => input,
                    Err(message) => {
                        return Ok(CallToolResponse::Complete(tool_error(message)))
                    }
                };
                let ctx = Context::background();
                let msgs = vec![Message {
                    // Go `api.Message{Content: in.Message}`: zero-value role.
                    role: Default::default(),
                    content: input.message,
                    multi_content: Vec::new(),
                }];
                let result = if input.followup {
                    self.client.follow_up_session(&ctx, &self.session_id, msgs).await
                } else {
                    self.client.steer_session(&ctx, &self.session_id, msgs).await
                };
                Ok(CallToolResponse::Complete(match result {
                    Ok(()) => success_result(&SendOutput {
                        status: "queued".to_string(),
                    }),
                    Err(e) => tool_error(e),
                }))
            }
            "transcript" => {
                let input = match validate::<TranscriptInput>(&request) {
                    Ok(input) => input,
                    Err(message) => {
                        return Ok(CallToolResponse::Complete(tool_error(message)))
                    }
                };
                let ctx = Context::background();
                match self.client.get_session(&ctx, &self.session_id).await {
                    Ok(sess) => {
                        let mut messages = sess.messages;
                        if input.limit > 0 && messages.len() > input.limit as usize {
                            messages = messages.split_off(messages.len() - input.limit as usize);
                        }
                        let out = TranscriptOutput {
                            title: sess.title,
                            messages: messages
                                .iter()
                                .map(|m| TranscriptM {
                                    // Go `string(m.Message.Role)`.
                                    role: serde_json::to_value(m.message.role)
                                        .ok()
                                        .and_then(|v| v.as_str().map(str::to_string))
                                        .unwrap_or_default(),
                                    content: m.message.content.clone(),
                                })
                                .collect(),
                        };
                        Ok(CallToolResponse::Complete(success_result(&out)))
                    }
                    Err(e) => Ok(CallToolResponse::Complete(tool_error(e))),
                }
            }
            other => Err(McpError::invalid_params(
                format!("unknown tool {other:?}"),
                None,
            )),
        }
    }
}

/// Deserialize `params.arguments` into `T` the way the go-sdk validates them:
/// failure is the `validating "arguments": ...` tool-error text (the caller
/// wraps it in a [`CallToolResult`]); nil arguments leave the zero value in
/// place (Go skips unmarshaling when `params.Arguments` is nil).
fn validate<T: Default + for<'de> serde::Deserialize<'de>>(
    request: &CallToolRequestParams,
) -> std::result::Result<T, String> {
    match &request.arguments {
        Some(args) => serde_json::from_value::<T>(serde_json::Value::Object(args.clone()))
            .map_err(|e| format!("validating \"arguments\": {e}")),
        None => Ok(T::default()),
    }
}

/// Go SDK success encoding: the marshaled output object as the text content
/// and as `structuredContent`.
fn success_result<T: Serialize>(out: &T) -> CallToolResult {
    let out_json = serde_json::to_value(out).expect("output serializes");
    let text = serde_json::to_string(&out_json).expect("JSON re-serializes");
    let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
    result.structured_content = Some(out_json);
    result
}

/// Go `CallToolResult.SetError`: `isError` + the error text as content.
fn tool_error(message: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

/// Go `AttachServer`: wire the server to the run at `addr`. Fails fast when
/// `addr` or `sessionID` is empty. No I/O happens here (Go `remote.NewClient`
/// only parses the URL).
pub fn attach_server(ctx: &Context, addr: &str, session_id: &str) -> Result<AttachMcpServer> {
    if addr.is_empty() || session_id.is_empty() {
        bail!("attach: addr and sessionID are required");
    }
    let client = remote::new_client(addr).map_err(|e| anyhow!("client for {addr}: {e}"))?;
    // Go logs "MCP attach server ready" once wired.
    tracing::debug!(addr, session_id, "MCP attach server ready");
    let _ = ctx;
    Ok(AttachMcpServer {
        client: Arc::new(client),
        session_id: session_id.to_string(),
    })
}

/// Go `ResolveAttachSession`: the session ID an attach client should drive
/// for the run at `addr`. `recorded` is the session ID from the run's
/// discovery record; `explicit` reports whether the caller named it.
pub async fn resolve_attach_session(
    ctx: &Context,
    addr: &str,
    recorded: &str,
    explicit: bool,
) -> Result<String> {
    let live = live_attach_sessions(ctx, addr).await?;
    decide_attach_session(addr, recorded, explicit, live)
}

/// Testable core of [`resolve_attach_session`]: everything except building
/// the HTTP client. The sandbox blocks TCP loopback, so tests inject a fake
/// [`ControlPlane`] instead of a live control plane.
pub async fn resolve_attach_session_with(
    ctx: &Context,
    addr: &str,
    recorded: &str,
    explicit: bool,
    client: &dyn ControlPlane,
) -> Result<String> {
    let live = live_attach_sessions_with(ctx, addr, client).await?;
    decide_attach_session(addr, recorded, explicit, live)
}

/// Go `ResolveAttachSession`'s decision table, split out so the client seam
/// and the decision share one implementation.
fn decide_attach_session(
    addr: &str,
    recorded: &str,
    explicit: bool,
    live: Vec<String>,
) -> Result<String> {
    if live.iter().any(|s| s == recorded) {
        return Ok(recorded.to_string());
    }

    if explicit {
        bail!("session {recorded} is no longer attached to the run at {addr} (its tab was closed); live sessions: {}", format_session_ids(&live));
    }
    match live.len() {
        0 => bail!("the run at {addr} has no attached session: its initial session {recorded} was closed and no other tab is open"),
        1 => Ok(live[0].clone()),
        _ => bail!("the run's initial session {recorded} is no longer attached and the run has several live sessions; select one explicitly with --attach=<session-id>: {}", format_session_ids(&live)),
    }
}

/// Go `LiveAttachSessions`: the IDs of the sessions currently attached to
/// the run serving at `addr` (`GET /api/sessions?active=true`).
pub async fn live_attach_sessions(ctx: &Context, addr: &str) -> Result<Vec<String>> {
    let client = remote::new_client(addr).map_err(|e| anyhow!("client for {addr}: {e}"))?;
    live_attach_sessions_with(ctx, addr, &client).await
}

/// Testable core of [`live_attach_sessions`]: the listing decision without
/// the HTTP client construction (see [`resolve_attach_session_with`]).
pub async fn live_attach_sessions_with(
    ctx: &Context,
    addr: &str,
    client: &dyn ControlPlane,
) -> Result<Vec<String>> {
    let active = client
        .get_active_sessions(ctx)
        .await
        .map_err(|e| anyhow!("listing attached sessions of {addr}: {e}"))?;
    Ok(active.iter().map(|sess| sess.id.clone()).collect())
}

/// Go `formatSessionIDs`.
fn format_session_ids(ids: &[String]) -> String {
    if ids.is_empty() {
        return "none".to_string();
    }
    ids.join(", ")
}

/// Go `StartAttachStdio`: run the attach server over stdio.
pub async fn start_attach_stdio(ctx: &Context, addr: &str, session_id: &str) -> Result<()> {
    let server = attach_server(ctx, addr, session_id)?;
    let running = serve_server(server, rmcp::transport::io::stdio())
        .await
        .map_err(|e| anyhow!(e))?;
    let _ = running.waiting().await;
    Ok(())
}

/// Go SDK schema for `SendInput` (`followup` omitempty → not required).
fn send_input_schema() -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_str(
        r#"{
            "type": "object",
            "properties": {
                "message": {
                    "type": "string",
                    "description": "the message to send"
                },
                "followup": {
                    "type": "boolean",
                    "description": "queue as end-of-turn follow-up instead of mid-turn steer"
                }
            },
            "required": ["message"]
        }"#,
    )
    .expect("valid JSON schema")
}

/// Go SDK schema for `SendOutput`.
fn send_output_schema() -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_str(
        r#"{
            "type": "object",
            "properties": {
                "status": {
                    "type": "string"
                }
            },
            "required": ["status"]
        }"#,
    )
    .expect("valid JSON schema")
}

/// Go SDK schema for `TranscriptInput` (`limit` omitempty → not required).
fn transcript_input_schema() -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_str(
        r#"{
            "type": "object",
            "properties": {
                "limit": {
                    "type": "integer",
                    "description": "max number of recent messages to return (0 = all)"
                }
            }
        }"#,
    )
    .expect("valid JSON schema")
}

/// Go SDK schema for `TranscriptOutput`.
fn transcript_output_schema() -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_str(
        r#"{
            "type": "object",
            "properties": {
                "title": {
                    "type": "string"
                },
                "messages": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "role": {
                                "type": "string"
                            },
                            "content": {
                                "type": "string"
                            }
                        },
                        "required": ["role", "content"]
                    }
                }
            },
            "required": ["title", "messages"]
        }"#,
    )
    .expect("valid JSON schema")
}
