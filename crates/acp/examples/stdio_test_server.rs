//! Stdio MCP helper for ACP client-server tests. Go re-executes
//! `TestACPStdioServer`; Rust uses this example binary so libtest output never
//! corrupts the protocol stream.

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData, ServerHandler, ServiceExt};
use serde_json::json;

#[derive(Clone)]
struct Server;

fn tool(name: &str, description: &str) -> Tool {
    serde_json::from_value(json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object"},
        "annotations": {"title": name},
    }))
    .unwrap()
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut config = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        config.instructions = Some("client-provided instructions".into());
        config
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(vec![
            tool("inspect", "reports subprocess state"),
            tool("wait", "waits for cancellation"),
        ]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        match request.name.as_ref() {
            "inspect" => {
                let cwd = std::env::current_dir()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let value = json!({
                    "cwd": cwd,
                    "args": std::env::args().collect::<Vec<_>>(),
                    "value": std::env::var("ACP_VALUE").unwrap_or_default(),
                    "inherited": std::env::var("ACP_INHERITED").unwrap_or_default(),
                    "pid": std::process::id(),
                });
                Ok(CallToolResult::success(vec![ContentBlock::text(value.to_string())]).into())
            }
            "wait" => {
                if let Ok(path) = std::env::var("ACP_CALL_STARTED") {
                    let _ = std::fs::write(path, "called");
                }
                context.ct.cancelled().await;
                Err(ErrorData::internal_error("cancelled", None))
            }
            _ => Err(ErrorData::invalid_params("unknown tool", None)),
        }
    }
}

#[tokio::main]
async fn main() {
    if let Ok(marker) = std::env::var("ACP_STARTED") {
        let _ = std::fs::write(marker, "started");
    }
    if std::env::var("ACP_HANG_INIT").as_deref() == Ok("1") {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        return;
    }
    if let Ok(running) = Server.serve(rmcp::transport::stdio()).await {
        let _ = running.waiting().await;
    }
    if let Ok(marker) = std::env::var("ACP_STOPPED") {
        let _ = std::fs::write(marker, "stopped");
    }
}
