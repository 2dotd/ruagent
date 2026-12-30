//! The Go `mcpClient` interface from `pkg/tools/mcp/mcp.go`.

use std::any::Any;
use std::sync::Arc;

use async_trait::async_trait;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, GetPromptRequestParams, GetPromptResult,
    InitializeResult, Prompt, Tool,
};
use ruagent_core::Context;
use ruagent_tools::capabilities::OAuthSuccessHandler;
use ruagent_tools::elicitation::ElicitationHandler;
use ruagent_tools::lifecycle;

pub type NotificationHandler = Arc<dyn Fn() + Send + Sync>;

/// One MCP connection (stdio or remote), shared across reconnects: every
/// `initialize` replaces the underlying session. Errors are lifecycle
/// errors so the toolset can classify them.
#[async_trait]
pub trait McpClient: Send + Sync + 'static {
    async fn initialize(&self, ctx: &Context) -> lifecycle::Result<InitializeResult>;
    /// Go returns an `iter.Seq2`; pagination is drained here.
    async fn list_tools(&self, ctx: &Context) -> lifecycle::Result<Vec<Tool>>;
    async fn call_tool(
        &self,
        ctx: &Context,
        params: CallToolRequestParams,
    ) -> lifecycle::Result<CallToolResult>;
    async fn list_prompts(&self, ctx: &Context) -> lifecycle::Result<Vec<Prompt>>;
    async fn get_prompt(
        &self,
        ctx: &Context,
        params: GetPromptRequestParams,
    ) -> lifecycle::Result<GetPromptResult>;
    fn set_elicitation_handler(&self, handler: Option<ElicitationHandler>);
    fn set_oauth_success_handler(&self, handler: Option<OAuthSuccessHandler>);
    fn set_managed_oauth(&self, _managed: bool) {}
    fn set_unmanaged_oauth_redirect_uri(&self, _uri: &str) {}
    fn set_tool_list_changed_handler(&self, handler: Option<NotificationHandler>);
    fn set_prompt_list_changed_handler(&self, handler: Option<NotificationHandler>);
    /// Connection identifier: remote host, or the stdio executable.
    fn server_address(&self) -> String;
    /// Blocks until the server closes the connection; `None` = graceful.
    async fn wait(&self) -> Option<lifecycle::Error>;
    async fn close(&self, ctx: &Context) -> lifecycle::Result<()>;
    /// Go's shutdown type-switches on `*sessionRemoteClient` to force-close a
    /// half-built connection (cancel lifetime + close connection); default no-op.
    fn force_close(&self) {}
    /// Go type switches on `*stdioMCPClient` / `*remoteMCPClient`.
    fn as_any(&self) -> &dyn Any;
    /// The embedded Go `sessionClient`, for the optional extensions Go
    /// reaches by type assertion (`skillCapableClient`, `appClient`,
    /// `eventTools`, `setExperimental*`).
    fn session_client(&self) -> Option<&crate::session_client::SessionClient> {
        None
    }
}
