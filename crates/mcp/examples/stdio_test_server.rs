//! Stdio MCP helper server for the session-owned stdio tests
//! (src/session_stdio_tests.rs). Port of Go `TestSessionStdioHelper`
//! (pkg/tools/mcp/session_stdio_test.go:21-90): Go re-executes its test
//! binary as the server; libtest writes to stdout before a test body runs,
//! which would corrupt the protocol stream, so the helper is this example
//! binary (built by `cargo test`).
//!
//! Environment (Go names): `MCP_MARKER` is a path prefix for the
//! `.started` / `.blocked` / `.stopped` marker files and the
//! `.capabilities` input; `MCP_MODE` is `normal`, `hang-init`,
//! `block-pipe` or `discovery`.

use std::io::{BufRead, Write};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResponse, GetPromptResult, ListPromptsResult, ListToolsResult, PaginatedRequestParams,
    Prompt, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData, ServerHandler, ServiceExt};
use serde_json::{json, Value};

#[derive(Clone)]
struct Server {
    /// `discovery` mode: the single tool/prompt name read from
    /// `<marker>.capabilities`; `None` serves Go's `ping` + `exit`.
    discovered: Option<String>,
}

fn tool(name: &str) -> Tool {
    serde_json::from_value(json!({"name": name, "inputSchema": {"type": "object"}})).unwrap()
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let caps = ServerCapabilities::builder().enable_tools();
        let caps = if self.discovered.is_some() {
            caps.enable_prompts().build()
        } else {
            caps.build()
        };
        ServerConfig::new(caps)
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = match &self.discovered {
            Some(name) => vec![tool(name)],
            None => vec![tool("ping"), tool("exit")],
        };
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        req: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        match req.name.as_ref() {
            "ping" => Ok(CallToolResult::success(vec![ContentBlock::text("pong")]).into()),
            "exit" => std::process::exit(0),
            _ => Ok(CallToolResult::success(Vec::new()).into()),
        }
    }

    async fn list_prompts(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        let prompts: Vec<Prompt> = match &self.discovered {
            Some(name) => vec![serde_json::from_value(json!({"name": name})).unwrap()],
            None => Vec::new(),
        };
        Ok(ListPromptsResult::with_all_items(prompts))
    }

    async fn get_prompt(
        &self,
        _: GetPromptRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        let result: GetPromptResult = serde_json::from_value(json!({"messages": []})).unwrap();
        Ok(result.into())
    }
}

/// Go's `block-pipe` mode: a hand-rolled JSON-RPC loop that answers the
/// handshake and `tools/list`, then stops reading stdin so a large call
/// fills the pipe and blocks the client's write.
fn block_pipe(marker: &str) -> ! {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            std::process::exit(2)
        };
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            std::process::exit(2)
        };
        let Some(id) = req.get("id").cloned() else {
            continue;
        };
        let method = req["method"].as_str().unwrap_or_default().to_string();
        let mut response = json!({"jsonrpc": "2.0", "id": id});
        match method.as_str() {
            "server/discover" => {
                response["error"] = json!({"code": -32601, "message": "not found"});
            }
            "initialize" => {
                let version = req["params"]["protocolVersion"].clone();
                response["result"] = json!({
                    "protocolVersion": version,
                    "serverInfo": {"name": "blocked", "version": "1"},
                    "capabilities": {"tools": {}},
                });
            }
            "tools/list" => {
                response["result"] =
                    json!({"tools": [{"name": "ping", "inputSchema": {"type": "object"}}]});
            }
            _ => response["result"] = json!({}),
        }
        let _ = writeln!(stdout, "{response}");
        let _ = stdout.flush();
        if method == "tools/list" {
            let _ = std::fs::write(format!("{marker}.blocked"), "blocked");
            // Keep the helper alive without reading stdin until the parent kills it.
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
    std::process::exit(2)
}

#[tokio::main]
async fn main() {
    let marker = std::env::var("MCP_MARKER").unwrap_or_default();
    let mode = std::env::var("MCP_MODE").unwrap_or_default();
    let _ = std::fs::write(format!("{marker}.started"), "started");
    if mode == "hang-init" {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0);
    }
    if mode == "block-pipe" {
        block_pipe(&marker);
    }
    let discovered = if mode == "discovery" {
        match std::fs::read_to_string(format!("{marker}.capabilities")) {
            Ok(name) => Some(name),
            Err(_) => std::process::exit(2),
        }
    } else {
        None
    };
    if let Ok(running) = (Server { discovered })
        .serve(rmcp::transport::stdio())
        .await
    {
        let _ = running.waiting().await;
    }
    let _ = std::fs::write(format!("{marker}.stopped"), "stopped");
    std::process::exit(0);
}
