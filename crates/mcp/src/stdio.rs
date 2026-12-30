//! Port of `pkg/tools/mcp/stdio.go` over rmcp's `TokioChildProcess`.

use std::any::Any;
use std::sync::{Arc, Mutex, RwLock};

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

use crate::cancellable_parent::cancellable_parent_from_context;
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
    /// Go `sessionOwned` (stdio.go:24): the setup handshake follows the
    /// caller's cancellation while the process outlives it.
    session_owned: bool,
    /// Go `processCancel` (stdio.go:26): kills the session-owned child.
    /// A field, not a method, so tests can wrap it (Go's swap in
    /// session_stdio_test.go:242).
    pub(crate) process_cancel: Mutex<Option<ProcessCancel>>,
}

/// Go `context.CancelFunc` for the child's lifetime.
pub(crate) type ProcessCancel = Arc<dyn Fn() + Send + Sync>;

impl StdioMcpClient {
    pub fn new(command: &str, args: Vec<String>, env: Vec<String>, cwd: &str) -> Self {
        Self {
            // The executable stands in for a server address in logs.
            session: SessionClient::new(command),
            command: command.to_string(),
            args: RwLock::new(args),
            env,
            cwd: cwd.to_string(),
            session_owned: false,
            process_cancel: Mutex::new(None),
        }
    }

    /// Go `newStdioCmdClient` + `client.sessionOwned = true`
    /// (mcp.go:286-287).
    pub fn new_session_owned(
        command: &str,
        args: Vec<String>,
        env: Vec<String>,
        cwd: &str,
    ) -> Self {
        Self {
            session_owned: true,
            ..Self::new(command, args, env, cwd)
        }
    }

    /// Go `cancelProcess` (stdio.go:179-186).
    pub(crate) fn cancel_process(&self) {
        let cancel = self.process_cancel.lock().unwrap().clone();
        if let Some(cancel) = cancel {
            cancel();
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
        // Go stdio.go:119-132: an owned session connects under the caller's
        // (cancellable parent) context, and its process lifetime is detached
        // from it — cancelled only through `processCancel`. Dropping the
        // rmcp transport kills the child, so the lifetime token here is the
        // service's own cancellation.
        let connect_ctx = if self.session_owned {
            let connect_ctx = cancellable_parent_from_context(ctx).unwrap_or_else(|| ctx.clone());
            if connect_ctx.is_cancelled() {
                return Err(lifecycle::Error::canceled());
            }
            connect_ctx
        } else {
            ctx.clone()
        };
        let transport = TokioChildProcess::new(self.command()).map_err(lifecycle::Error::from)?;
        if !self.session_owned {
            return tokio::select! {
                r = self.session.connect(transport) => r,
                _ = connect_ctx.cancelled() => Err(lifecycle::Error::canceled()),
            };
        }
        let lifetime = tokio_util::sync::CancellationToken::new();
        {
            let session = self.session.clone();
            let lifetime = lifetime.clone();
            *self.process_cancel.lock().unwrap() = Some(Arc::new(move || {
                lifetime.cancel();
                session.force_close_session();
            }));
        }
        tokio::select! {
            r = self.session.connect_with_ct(transport, lifetime.child_token()) => {
                // Go stdio.go:149-153: setup cancelled as the handshake won.
                if r.is_ok() && (connect_ctx.is_cancelled() || lifetime.is_cancelled()) {
                    self.session.force_close_session();
                    return Err(lifecycle::Error::canceled());
                }
                r
            }
            _ = connect_ctx.cancelled() => Err(lifecycle::Error::canceled()),
            _ = lifetime.cancelled() => Err(lifecycle::Error::canceled()),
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

    /// Go `Toolset.shutdown`'s stdio `forceClose` (mcp.go:589-590).
    fn force_close(&self) {
        self.cancel_process();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn session_client(&self) -> Option<&SessionClient> {
        Some(&self.session)
    }
}

#[cfg(test)]
#[path = "session_stdio_tests.rs"]
mod session_stdio_tests;
