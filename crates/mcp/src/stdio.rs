//! Port of `pkg/tools/mcp/stdio.go` over rmcp's `TokioChildProcess`.

use std::any::Any;
use std::sync::RwLock;

use async_trait::async_trait;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, GetPromptRequestParams, GetPromptResult,
    InitializeResult, Prompt, Tool,
};
use rmcp::transport::TokioChildProcess;
use ruagent_core::Context;
use ruagent_tools::capabilities::OAuthSuccessHandler;
use ruagent_tools::elicitation::ElicitationHandler;
use ruagent_tools::lifecycle;

use crate::client::{McpClient, NotificationHandler};
use crate::session_client::SessionClient;

/// Go `stdioMCPClient`.
pub struct StdioMcpClient {
    session: SessionClient,
    pub(crate) command: String,
    args: RwLock<Vec<String>>,
    /// `KEY=VALUE` entries; the child gets exactly these (Go `cmd.Env`).
    env: Vec<String>,
    pub(crate) cwd: String,
}

impl StdioMcpClient {
    pub fn new(command: &str, args: Vec<String>, env: Vec<String>, cwd: &str) -> Self {
        Self {
            // The executable stands in for a server address in logs.
            session: SessionClient::new(command),
            command: command.to_string(),
            args: RwLock::new(args),
            env,
            cwd: cwd.to_string(),
        }
    }

    /// Gateway toolsets rewrite args before reconnecting.
    pub fn set_args(&self, args: Vec<String>) {
        *self.args.write().unwrap() = args;
    }

    pub(crate) fn args(&self) -> Vec<String> {
        self.args.read().unwrap().clone()
    }

    fn command(&self) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.command);
        cmd.args(self.args());
        // Go sets cmd.Env when non-nil; an empty list inherits the host env.
        if !self.env.is_empty() {
            cmd.env_clear();
            for kv in &self.env {
                if let Some((k, v)) = kv.split_once('=') {
                    cmd.env(k, v);
                }
            }
        }
        if !self.cwd.is_empty() {
            cmd.current_dir(&self.cwd);
        }
        cmd
    }
}

#[async_trait]
impl McpClient for StdioMcpClient {
    async fn initialize(&self, ctx: &Context) -> lifecycle::Result<InitializeResult> {
        // Deviation: Go checks that Docker Desktop runs before spawning `docker`
        // (desktop package not ported); the spawn error is reported instead.
        let transport = TokioChildProcess::new(self.command()).map_err(lifecycle::Error::from)?;
        tokio::select! {
            r = self.session.connect(transport) => r,
            _ = ctx.cancelled() => Err(lifecycle::Error::canceled()),
        }
    }

    async fn list_tools(&self, ctx: &Context) -> lifecycle::Result<Vec<Tool>> {
        self.session.list_tools(ctx).await
    }

    async fn call_tool(
        &self,
        ctx: &Context,
        params: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult> {
        self.session.call_tool(ctx, params).await
    }

    async fn list_prompts(&self, ctx: &Context) -> lifecycle::Result<Vec<Prompt>> {
        self.session.list_prompts(ctx).await
    }

    async fn get_prompt(
        &self,
        ctx: &Context,
        params: GetPromptRequestParams,
    ) -> lifecycle::Result<GetPromptResult> {
        self.session.get_prompt(ctx, params).await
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
        self.session.server_address()
    }

    async fn wait(&self) -> Option<lifecycle::Error> {
        self.session.wait().await
    }

    async fn close(&self, _ctx: &Context) -> lifecycle::Result<()> {
        self.session.close().await
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
