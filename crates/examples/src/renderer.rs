//! Port of docker-agent `examples/golibrary/renderer`: an in-process MCP
//! server (`search_repositories`) attached as a remote toolset named
//! `github`, plus a custom renderer for the prefixed tool.
//!
//! Deviation: Go hands the renderer to `tui.New(..., tui.WithToolRenderers)`
//! and runs a bubbletea program. `ruagent_tui` has no public top-level
//! program constructor yet (its `with_tool_renderers` is internal to the
//! chat page), so [`render_repo_search`] renders plain text and the example
//! prints it from the runtime event stream. Ledgered as blocked in
//! `docs/port/examples.md`.

use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::tower::{
    StreamableHttpServerConfig, StreamableHttpService,
};
use rmcp::{ErrorData, ServerHandler};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default, Deserialize)]
pub struct SearchInput {
    #[serde(default)]
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Repo {
    pub name: String,
    pub stars: i64,
    pub description: String,
}

fn repo(name: &str, stars: i64, description: &str) -> Repo {
    Repo {
        name: name.into(),
        stars,
        description: description.into(),
    }
}

pub fn repo_index() -> Vec<Repo> {
    vec![
        repo(
            "docker/cagent",
            4200,
            "Build and run multi-agent systems from simple config",
        ),
        repo(
            "docker/compose",
            35000,
            "Define and run multi-container applications with Docker",
        ),
        repo(
            "moby/moby",
            69000,
            "The Moby Project — a framework to assemble container systems",
        ),
        repo(
            "docker/buildx",
            3700,
            "Docker CLI plugin for extended build capabilities with BuildKit",
        ),
        repo(
            "kubernetes/kubernetes",
            112000,
            "Production-Grade Container Scheduling and Management",
        ),
    ]
}

/// Go `searchRepositories` minus the simulated latency: case-insensitive
/// match on name or description, most stars first; empty query matches all.
pub fn search(query: &str) -> Vec<Repo> {
    let q = query.trim().to_lowercase();
    let mut hits: Vec<Repo> = repo_index()
        .into_iter()
        .filter(|r| {
            q.is_empty()
                || r.name.to_lowercase().contains(&q)
                || r.description.to_lowercase().contains(&q)
        })
        .collect();
    hits.sort_by_key(|r| std::cmp::Reverse(r.stars));
    hits
}

/// The in-process MCP server (Go `gomcp.NewServer` + `AddTool`).
#[derive(Clone)]
pub struct RepoServer {
    /// Go sleeps 3s so the in-flight render is visible; zero in tests.
    pub latency: Duration,
}

impl ServerHandler for RepoServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tool: Tool = serde_json::from_value(json!({
            "name": "search_repositories",
            "description": "Search GitHub-like repositories by keyword. Returns name, stars, and description.",
            "annotations": {"readOnlyHint": true},
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string", "description": "the repository search query"}},
                "required": ["query"],
                "additionalProperties": false
            },
            "outputSchema": {
                "type": "object",
                "properties": {"repositories": {"type": ["null", "array"], "items": {
                    "type": "object",
                    "properties": {"name": {"type": "string"}, "stars": {"type": "integer"}, "description": {"type": "string"}},
                    "required": ["name", "stars", "description"],
                    "additionalProperties": false
                }}},
                "required": ["repositories"],
                "additionalProperties": false
            }
        }))
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(ListToolsResult::with_all_items(vec![tool]))
    }

    async fn call_tool(
        &self,
        req: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if req.name != "search_repositories" {
            return Err(ErrorData::invalid_params(
                format!("unknown tool {}", req.name),
                None,
            ));
        }
        tokio::time::sleep(self.latency).await;
        let input: SearchInput = req
            .arguments
            .map(|a| serde_json::from_value(serde_json::Value::Object(a)))
            .transpose()
            .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?
            .unwrap_or_default();
        let hits = search(&input.query);
        // Returned as JSON text: the runtime surfaces it as the tool result
        // text, which the custom renderer parses.
        let payload = serde_json::to_string(&hits).unwrap_or_else(|_| "[]".into());
        let mut result = CallToolResult::success(vec![ContentBlock::text(payload)]);
        result.structured_content = Some(json!({"repositories": hits}));
        Ok(result.into())
    }
}

/// A running local MCP server; dropping it shuts the listener down.
pub struct McpHttpServer {
    pub url: String,
    stop: CancellationToken,
}

impl Drop for McpHttpServer {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// Go `startMCPServer`: mounts the server on a loopback HTTP listener.
pub async fn start_mcp_server(latency: Duration) -> std::io::Result<McpHttpServer> {
    let stop = CancellationToken::new();
    let service = StreamableHttpService::new(
        move || Ok(RepoServer { latency }),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(stop.child_token()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/mcp", listener.local_addr()?);
    let app = axum::Router::new().nest_service("/mcp", service);
    let shutdown = stop.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown.cancelled().await })
            .await;
    });
    Ok(McpHttpServer { url, stop })
}

/// Go `renderRepoSearch` as plain text (see the module deviation note).
/// `content` is the tool result ("" while in flight).
pub fn render_repo_search(arguments: &str, content: &str, width: usize) -> String {
    let args: SearchInput = serde_json::from_str(arguments).unwrap_or_default();
    let title = "⌬ GitHub repository search  ·  custom MCP renderer";
    let sub = format!("query: {}", args.query);
    let body = if content.is_empty() {
        "searching…".to_string()
    } else {
        match serde_json::from_str::<Vec<Repo>>(content) {
            Err(_) => content.to_string(), // not JSON — show raw
            Ok(repos) if repos.is_empty() => "no repositories found".to_string(),
            Ok(repos) => repos
                .iter()
                .map(|r| format!("{}  ★ {}\n  {}", r.name, r.stars, r.description))
                .collect::<Vec<_>>()
                .join("\n"),
        }
    };
    let inner = width.saturating_sub(4).max(24);
    let rule = "─".repeat(inner);
    format!("╭{rule}╮\n{title}\n{sub}\n\n{body}\n╰{rule}╯")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use ruagent_core::tools::{ToolCall, ToolSet};
    use ruagent_core::Context;
    use ruagent_mcp::toolset::Toolset;
    use std::collections::BTreeMap;

    // ---- Port of TestEmbeddedMCPExposesPrefixedTool (main_test.go) ----
    #[tokio::test]
    async fn embedded_mcp_exposes_prefixed_tool() {
        let ctx = Context::background();
        let srv = start_mcp_server(Duration::ZERO).await.unwrap();
        let ts = Toolset::new_remote(
            "github",
            &srv.url,
            "streamable",
            BTreeMap::new(),
            true,
            None,
            None,
            None,
        );
        ts.start(&ctx).await.unwrap();

        let got = ts.tools(&ctx).await.unwrap();
        let names: Vec<&str> = got.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"github_search_repositories"), "{names:?}");

        // Extra: the prefixed tool round-trips to the in-process server.
        let tool = got
            .iter()
            .find(|t| t.name == "github_search_repositories")
            .unwrap();
        let call = ToolCall::function("1", "github_search_repositories", r#"{"query":"docker"}"#);
        let res = tool
            .handler
            .as_ref()
            .unwrap()
            .call(&ctx, &call, &ruagent_core::tools::NoopRuntime)
            .await
            .unwrap();
        let repos: Vec<Repo> = serde_json::from_str(&res.output).unwrap();
        assert_eq!(repos[0].name, "docker/compose");
        let _ = ts.stop(&ctx).await;
    }

    #[test]
    fn search_sorts_by_stars_and_matches_description() {
        let names: Vec<String> = search("DOCKER").into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["docker/compose", "docker/cagent", "docker/buildx"]);
        assert_eq!(search("").len(), 5);
        assert!(search("nothing-matches").is_empty());
    }

    #[test]
    fn render_states() {
        let args = r#"{"query":"docker"}"#;
        assert!(render_repo_search(args, "", 80).contains("searching…"));
        assert!(render_repo_search(args, "[]", 80).contains("no repositories found"));
        assert!(render_repo_search(args, "oops", 80).contains("\noops\n"));
        let out = render_repo_search(args, r#"[{"name":"a/b","stars":3,"description":"d"}]"#, 10);
        assert!(out.contains("a/b  ★ 3\n  d"));
        assert!(out.contains("query: docker"));
        // Width floor: max(width-4, 24).
        assert!(out.starts_with(&format!("╭{}╮", "─".repeat(24))));
    }
}
