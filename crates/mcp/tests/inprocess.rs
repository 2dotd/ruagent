//! End-to-end tests against an in-process rmcp server over `tokio::io::duplex`
//! (Go uses `mcp.NewInMemoryTransports`).

use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ElicitRequestParams,
    GetPromptRequestParams, GetPromptResult, InitializeResult, ListToolsResult,
    PaginatedRequestParams, Prompt, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData, Peer, ServerHandler, ServiceExt};
use ruagent_core::tools::{NoopRuntime, ToolCall};
use ruagent_core::Context;
use ruagent_mcp::client::{McpClient, NotificationHandler};
use ruagent_mcp::session_client::SessionClient;
use ruagent_mcp::Toolset;
use ruagent_tools::capabilities::OAuthSuccessHandler;
use ruagent_tools::elicitation::{
    with_handler_scope, ElicitationAction, ElicitationHandler, ElicitationResult, HandlerScope,
};
use ruagent_tools::lifecycle::{self, Policy};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
struct Server {
    peer: Arc<Mutex<Option<Peer<RoleServer>>>>,
    calls: Arc<AtomicUsize>,
    tools: Arc<Mutex<Vec<&'static str>>>,
}

fn tool(name: &str) -> Tool {
    serde_json::from_value(
        serde_json::json!({"name": name, "description": "d", "inputSchema": {"type": "object"}}),
    )
    .unwrap()
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
        .with_instructions("hello from server")
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        *self.peer.lock().unwrap() = Some(ctx.peer.clone());
        let names = self.tools.lock().unwrap().clone();
        Ok(ListToolsResult::with_all_items(
            names.into_iter().map(tool).collect(),
        ))
    }

    async fn call_tool(
        &self,
        req: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.calls.fetch_add(1, SeqCst);
        match req.name.as_ref() {
            "echo" => {
                let args = serde_json::to_string(&req.arguments).unwrap();
                Ok(CallToolResult::success(vec![ContentBlock::text(args)]).into())
            }
            "ask" => {
                let params: ElicitRequestParams = serde_json::from_value(serde_json::json!({
                    "mode": "form", "message": "Choose",
                    "requestedSchema": {"type": "object", "properties": {}}
                }))
                .unwrap();
                let r = ctx
                    .peer
                    .create_elicitation(params)
                    .await
                    .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
                Ok(
                    CallToolResult::success(vec![ContentBlock::text(format!("{:?}", r.action))])
                        .into(),
                )
            }
            "slow" => {
                ctx.ct.cancelled().await;
                Err(ErrorData::internal_error("cancelled", None))
            }
            other => Err(ErrorData::invalid_params(
                format!("unknown tool {other}"),
                None,
            )),
        }
    }
}

/// An `McpClient` whose every `initialize` spins up a fresh in-process server.
struct Duplex {
    session: SessionClient,
    server: Server,
}

#[async_trait]
impl McpClient for Duplex {
    async fn initialize(&self, _: &Context) -> lifecycle::Result<InitializeResult> {
        let (c, s) = tokio::io::duplex(1 << 20);
        let server = self.server.clone();
        tokio::spawn(async move {
            if let Ok(running) = server.serve(s).await {
                let _ = running.waiting().await;
            }
        });
        self.session.connect(c).await
    }
    async fn list_tools(&self, ctx: &Context) -> lifecycle::Result<Vec<Tool>> {
        self.session.list_tools(ctx).await
    }
    async fn call_tool(
        &self,
        ctx: &Context,
        p: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult> {
        self.session.call_tool(ctx, p).await
    }
    async fn list_prompts(&self, ctx: &Context) -> lifecycle::Result<Vec<Prompt>> {
        self.session.list_prompts(ctx).await
    }
    async fn get_prompt(
        &self,
        ctx: &Context,
        p: GetPromptRequestParams,
    ) -> lifecycle::Result<GetPromptResult> {
        self.session.get_prompt(ctx, p).await
    }
    fn set_elicitation_handler(&self, h: Option<ElicitationHandler>) {
        self.session.set_elicitation_handler(h);
    }
    fn set_oauth_success_handler(&self, h: Option<OAuthSuccessHandler>) {
        self.session.set_oauth_success_handler(h);
    }
    fn set_tool_list_changed_handler(&self, h: Option<NotificationHandler>) {
        self.session.set_tool_list_changed_handler(h);
    }
    fn set_prompt_list_changed_handler(&self, h: Option<NotificationHandler>) {
        self.session.set_prompt_list_changed_handler(h);
    }
    fn server_address(&self) -> String {
        "duplex".into()
    }
    async fn wait(&self) -> Option<lifecycle::Error> {
        self.session.wait().await
    }
    async fn close(&self, _: &Context) -> lifecycle::Result<()> {
        self.session.close().await
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn setup(tools: &[&'static str]) -> (Arc<Toolset>, Server) {
    let server = Server::default();
    *server.tools.lock().unwrap() = tools.to_vec();
    let client = Arc::new(Duplex {
        session: SessionClient::new("duplex"),
        server: server.clone(),
    });
    (
        Toolset::with_client("srv", "duplex", "mcp(test)", client, Policy::default()),
        server,
    )
}

fn ctx() -> Context {
    Context::background()
}

#[tokio::test]
async fn lists_and_calls_tools_end_to_end() {
    let (ts, server) = setup(&["echo"]);
    ts.start(&ctx()).await.unwrap();
    assert_eq!(ts.instructions(), "hello from server");
    let tools = ts.list_tools(&ctx()).await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "srv_echo");
    assert_eq!(tools[0].description, "d");
    let h = tools[0].handler.clone().unwrap();
    let r = h
        .call(
            &ctx(),
            &ToolCall::function("1", "srv_echo", r#"{"id": 9007199254740993, "drop": null}"#),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert_eq!(r.output, r#"{"id":9007199254740993}"#);
    assert_eq!(server.calls.load(SeqCst), 1);
    ts.stop(&ctx()).await.unwrap();
    assert!(!ts.is_started());
}

#[tokio::test]
async fn server_error_surfaces_as_call_failure() {
    let (ts, _) = setup(&["echo"]);
    ts.start(&ctx()).await.unwrap();
    let e = ts
        .call_tool(&ctx(), &ToolCall::function("1", "srv_nope", "{}"))
        .await
        .unwrap_err();
    assert!(e.to_string().starts_with("failed to call tool:"), "{e}");
    ts.stop(&ctx()).await.unwrap();
}

#[tokio::test]
async fn tool_list_changed_notification_refreshes_cache() {
    let (ts, server) = setup(&["echo"]);
    ts.start(&ctx()).await.unwrap();
    assert_eq!(ts.list_tools(&ctx()).await.unwrap().len(), 1);
    let changed = Arc::new(tokio::sync::Notify::new());
    let n = changed.clone();
    let _u = ts.subscribe_tools_changed(Arc::new(move || n.notify_one()));
    server.tools.lock().unwrap().push("ask");
    let peer = server.peer.lock().unwrap().clone().unwrap();
    peer.notify_tool_list_changed().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), changed.notified())
        .await
        .expect("refresh after notification");
    let names: Vec<String> = ts
        .list_tools(&ctx())
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(names, ["srv_echo", "srv_ask"]);
    ts.stop(&ctx()).await.unwrap();
}

#[tokio::test]
async fn elicitation_is_routed_to_the_owning_call_scope() {
    let (ts, _) = setup(&["ask"]);
    ts.start(&ctx()).await.unwrap();
    // The runtime installs the scoped dispatcher; the scope supplies the handler.
    ts.client().set_elicitation_handler(Some(Arc::new(|c, p| {
        Box::pin(async move { ruagent_tools::elicitation::scoped_elicitation_handler(&c, p).await })
    })));
    let scope = HandlerScope {
        elicitation: Some(Arc::new(|_, p| {
            Box::pin(async move {
                assert_eq!(p.message, "Choose");
                Ok(ElicitationResult {
                    action: ElicitationAction::Decline,
                    ..Default::default()
                })
            })
        })),
        ..Default::default()
    };
    let call_ctx = with_handler_scope(&ctx(), scope);
    let r = ts
        .call_tool(&call_ctx, &ToolCall::function("1", "srv_ask", "{}"))
        .await
        .unwrap();
    assert_eq!(r.output, "Decline");
    ts.stop(&ctx()).await.unwrap();
}

// Port of TestMCPServerElicitationCanceledWithOwningToolCall.
#[tokio::test]
async fn elicitation_cancelled_with_owning_call() {
    let (ts, _) = setup(&["ask"]);
    ts.start(&ctx()).await.unwrap();
    ts.client().set_elicitation_handler(Some(Arc::new(|c, p| {
        Box::pin(async move { ruagent_tools::elicitation::scoped_elicitation_handler(&c, p).await })
    })));
    let (entered, finished) = (CancellationToken::new(), CancellationToken::new());
    let (e2, f2) = (entered.clone(), finished.clone());
    let scope = HandlerScope {
        elicitation: Some(Arc::new(move |c: Context, _| {
            let (e2, f2) = (e2.clone(), f2.clone());
            Box::pin(async move {
                e2.cancel();
                c.cancelled().await;
                f2.cancel();
                Err(ruagent_core::Error::Cancelled)
            })
        })),
        ..Default::default()
    };
    let call_ctx = with_handler_scope(&ctx(), scope).child();
    let ts2 = ts.clone();
    let c2 = call_ctx.clone();
    let called = tokio::spawn(async move {
        ts2.call_tool(&c2, &ToolCall::function("1", "srv_ask", "{}"))
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered.cancelled())
        .await
        .expect("handler entered");
    call_ctx.cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), finished.cancelled())
        .await
        .expect("nested elicitation outlived owning call");
    assert!(called.await.unwrap().is_err());
    ts.stop(&ctx()).await.unwrap();
}

#[tokio::test]
async fn call_cancellation_returns_promptly() {
    let (ts, _) = setup(&["slow"]);
    ts.start(&ctx()).await.unwrap();
    let c = ctx().child();
    let c2 = c.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        c2.cancel.cancel();
    });
    let e = tokio::time::timeout(
        Duration::from_secs(5),
        ts.call_tool(&c, &ToolCall::function("1", "srv_slow", "{}")),
    )
    .await
    .expect("cancel must end the call")
    .unwrap_err();
    assert!(matches!(e, ruagent_core::Error::Cancelled), "{e}");
    ts.stop(&ctx()).await.unwrap();
}

#[tokio::test]
async fn large_results_pass_through() {
    let (ts, _) = setup(&["echo"]);
    ts.start(&ctx()).await.unwrap();
    let big = "x".repeat(2 * 1024 * 1024);
    let args = serde_json::json!({ "blob": big }).to_string();
    let r = ts
        .call_tool(&ctx(), &ToolCall::function("1", "srv_echo", &args))
        .await
        .unwrap();
    assert!(r.output.len() > 2 * 1024 * 1024);
    ts.stop(&ctx()).await.unwrap();
}
