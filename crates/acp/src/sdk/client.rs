//! Port of acp-go-sdk `client.go` + `client_gen.go` (v0.13.5): the
//! client-side connection — inbound dispatch of the generated method switch
//! and the typed agent calls the client uses (including the prompt-cancel
//! compensation in `Prompt`).
//!
//! Deviations: same as `agent.rs` — optional Go interfaces
//! (`ClientExperimental`, `ExtensionMethodHandler`) are trait defaults
//! returning `RequestError::method_not_found`; traits take `RequestError`
//! directly instead of Go's `toReqErr` mapping; `SetLogger` (slog) is not
//! ported (`connection.rs` logs through `tracing`).

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;
use serde_json::{value::RawValue, Value};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::sync::CancellationToken;

use super::connection::{Connection, MethodHandler};
use super::errors::RequestError;
use super::extensions::{
    call_extension, notify_extension, ExtensionError, ExtensionMethodHandler, ExtensionsDispatcher,
};
use super::types_gen::*;
use super::{decode_params, to_value, validate_err};

/// Go `Client` interface (types_gen.go v0.13.5) plus the optional Go
/// interfaces `ClientExperimental` and `ExtensionMethodHandler` as default
/// methods (see module deviations).
#[async_trait]
pub trait Client: Send + Sync {
    // --- Go `Client` (required) ---

    /// Go `Client.ReadTextFile` — `fs/read_text_file`.
    async fn read_text_file(
        &self,
        ctx: Context,
        params: ReadTextFileRequest,
    ) -> Result<ReadTextFileResponse, RequestError>;
    /// Go `Client.WriteTextFile` — `fs/write_text_file`.
    async fn write_text_file(
        &self,
        ctx: Context,
        params: WriteTextFileRequest,
    ) -> Result<WriteTextFileResponse, RequestError>;
    /// Go `Client.RequestPermission` — `session/request_permission`.
    async fn request_permission(
        &self,
        ctx: Context,
        params: RequestPermissionRequest,
    ) -> Result<RequestPermissionResponse, RequestError>;
    /// Go `Client.SessionUpdate` — `session/update` (notification).
    async fn session_update(
        &self,
        ctx: Context,
        params: SessionNotification,
    ) -> Result<(), RequestError>;
    /// Go `Client.CreateTerminal` — `terminal/create`.
    async fn create_terminal(
        &self,
        ctx: Context,
        params: CreateTerminalRequest,
    ) -> Result<CreateTerminalResponse, RequestError>;
    /// Go `Client.KillTerminal` — `terminal/kill`.
    async fn kill_terminal(
        &self,
        ctx: Context,
        params: KillTerminalRequest,
    ) -> Result<KillTerminalResponse, RequestError>;
    /// Go `Client.TerminalOutput` — `terminal/output`.
    async fn terminal_output(
        &self,
        ctx: Context,
        params: TerminalOutputRequest,
    ) -> Result<TerminalOutputResponse, RequestError>;
    /// Go `Client.ReleaseTerminal` — `terminal/release`.
    async fn release_terminal(
        &self,
        ctx: Context,
        params: ReleaseTerminalRequest,
    ) -> Result<ReleaseTerminalResponse, RequestError>;
    /// Go `Client.WaitForTerminalExit` — `terminal/wait_for_exit`.
    async fn wait_for_terminal_exit(
        &self,
        ctx: Context,
        params: WaitForTerminalExitRequest,
    ) -> Result<WaitForTerminalExitResponse, RequestError>;

    // --- Go `ClientExperimental` (optional) ---

    /// Go `ClientExperimental.UnstableCompleteElicitation` —
    /// `elicitation/complete` (notification); default MethodNotFound mirrors
    /// the failed type assertion.
    async fn unstable_complete_elicitation(
        &self,
        ctx: Context,
        params: UnstableCompleteElicitationNotification,
    ) -> Result<(), RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(
            CLIENT_METHOD_ELICITATION_COMPLETE,
        ))
    }
    /// Go `ClientExperimental.UnstableCreateElicitation` —
    /// `elicitation/create`.
    async fn unstable_create_elicitation(
        &self,
        ctx: Context,
        params: UnstableCreateElicitationRequest,
    ) -> Result<UnstableCreateElicitationResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(
            CLIENT_METHOD_ELICITATION_CREATE,
        ))
    }
    /// Go `ClientExperimental.UnstableConnectMcp` — `mcp/connect`.
    async fn unstable_connect_mcp(
        &self,
        ctx: Context,
        params: UnstableConnectMcpRequest,
    ) -> Result<UnstableConnectMcpResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(CLIENT_METHOD_MCP_CONNECT))
    }
    /// Go `ClientExperimental.UnstableDisconnectMcp` — `mcp/disconnect`.
    async fn unstable_disconnect_mcp(
        &self,
        ctx: Context,
        params: UnstableDisconnectMcpRequest,
    ) -> Result<UnstableDisconnectMcpResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(CLIENT_METHOD_MCP_DISCONNECT))
    }

    // --- Go `ExtensionMethodHandler` (optional) ---

    /// Go `ExtensionMethodHandler.HandleExtensionMethod` (`_`-prefixed
    /// methods); default MethodNotFound mirrors the failed type assertion in
    /// `handleWithExtensions`.
    async fn handle_extension_method(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        let _ = (ctx, method, params);
        Err(RequestError::method_not_found(method))
    }
}

/// Go `(*ClientSideConnection).handle` (client_gen.go): the generated method
/// switch. Wrapped by [`ExtensionsDispatcher`] for `_`-prefixed methods.
struct ClientDispatcher {
    client: Arc<dyn Client>,
}

#[async_trait]
impl MethodHandler for ClientDispatcher {
    async fn handle(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        let params = params.as_deref();
        match method {
            CLIENT_METHOD_ELICITATION_COMPLETE => {
                let p = decode_params::<UnstableCompleteElicitationNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.client.unstable_complete_elicitation(ctx, p).await?;
                Ok(Value::Null)
            }
            CLIENT_METHOD_ELICITATION_CREATE => {
                let p = decode_params::<UnstableCreateElicitationRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.unstable_create_elicitation(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_FS_READ_TEXT_FILE => {
                let p = decode_params::<ReadTextFileRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.read_text_file(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_FS_WRITE_TEXT_FILE => {
                let p = decode_params::<WriteTextFileRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.write_text_file(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_MCP_CONNECT => {
                let p = decode_params::<UnstableConnectMcpRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.unstable_connect_mcp(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_MCP_DISCONNECT => {
                let p = decode_params::<UnstableDisconnectMcpRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.unstable_disconnect_mcp(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_SESSION_REQUEST_PERMISSION => {
                let p = decode_params::<RequestPermissionRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.request_permission(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_SESSION_UPDATE => {
                let p = decode_params::<SessionNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.client.session_update(ctx, p).await?;
                Ok(Value::Null)
            }
            CLIENT_METHOD_TERMINAL_CREATE => {
                let p = decode_params::<CreateTerminalRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.create_terminal(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_TERMINAL_KILL => {
                let p = decode_params::<KillTerminalRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.kill_terminal(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_TERMINAL_OUTPUT => {
                let p = decode_params::<TerminalOutputRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.terminal_output(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_TERMINAL_RELEASE => {
                let p = decode_params::<ReleaseTerminalRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.release_terminal(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            CLIENT_METHOD_TERMINAL_WAIT_FOR_EXIT => {
                let p = decode_params::<WaitForTerminalExitRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.client.wait_for_terminal_exit(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            _ => Err(RequestError::method_not_found(method)),
        }
    }
}

/// Bridges [`Client::handle_extension_method`] into the
/// [`ExtensionMethodHandler`] slot of [`ExtensionsDispatcher`] (Go: the
/// `c.client.(ExtensionMethodHandler)` type assertion in
/// `handleWithExtensions`).
struct ClientExtensionBridge(Arc<dyn Client>);

#[async_trait]
impl ExtensionMethodHandler for ClientExtensionBridge {
    async fn handle_extension_method(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        self.0.handle_extension_method(ctx, method, params).await
    }
}

/// Go `ClientSideConnection` (client.go): the client's view of the
/// connection; implements the agent-side calls.
pub struct ClientSideConnection {
    conn: Connection,
    #[allow(dead_code)] // retained for parity with the Go struct
    client: Arc<dyn Client>,
    dispatcher: Arc<ExtensionsDispatcher>,
}

impl ClientSideConnection {
    /// Go `NewClientSideConnection(client, peerInput, peerOutput)`.
    pub fn new<W, R>(client: Arc<dyn Client>, peer_input: W, peer_output: R) -> Self
    where
        W: AsyncWrite + Send + Unpin + 'static,
        R: AsyncRead + Send + Unpin + 'static,
    {
        let dispatcher = Arc::new(ExtensionsDispatcher::new(
            Some(Arc::new(ClientExtensionBridge(client.clone()))),
            Some(Arc::new(ClientDispatcher {
                client: client.clone(),
            })),
        ));
        let conn = Connection::new(Some(dispatcher.clone()), peer_input, peer_output);
        Self {
            conn,
            client,
            dispatcher,
        }
    }

    /// Go `Done`: closes when the peer disconnects.
    pub fn done(&self) -> CancellationToken {
        self.conn.done()
    }

    /// The composed inbound handler (extension routing + generated dispatch).
    /// Go tests call `handle` directly on the struct; this exposes the same
    /// entry point in-crate.
    #[allow(dead_code)] // used by in-crate tests; plain lib build sees none
    pub(crate) fn handler(&self) -> &Arc<ExtensionsDispatcher> {
        &self.dispatcher
    }

    // --- Typed agent calls (client_gen.go:207-311) ---

    /// Go `(*ClientSideConnection).Authenticate`.
    pub async fn authenticate(
        &self,
        ctx: &Context,
        params: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_AUTHENTICATE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableDidChangeDocument` (notification).
    pub async fn unstable_did_change_document(
        &self,
        ctx: &Context,
        params: UnstableDidChangeDocumentNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, AGENT_METHOD_DOCUMENT_DID_CHANGE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableDidCloseDocument` (notification).
    pub async fn unstable_did_close_document(
        &self,
        ctx: &Context,
        params: UnstableDidCloseDocumentNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, AGENT_METHOD_DOCUMENT_DID_CLOSE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableDidFocusDocument` (notification).
    pub async fn unstable_did_focus_document(
        &self,
        ctx: &Context,
        params: UnstableDidFocusDocumentNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, AGENT_METHOD_DOCUMENT_DID_FOCUS, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableDidOpenDocument` (notification).
    pub async fn unstable_did_open_document(
        &self,
        ctx: &Context,
        params: UnstableDidOpenDocumentNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, AGENT_METHOD_DOCUMENT_DID_OPEN, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableDidSaveDocument` (notification).
    pub async fn unstable_did_save_document(
        &self,
        ctx: &Context,
        params: UnstableDidSaveDocumentNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, AGENT_METHOD_DOCUMENT_DID_SAVE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).Initialize`.
    pub async fn initialize(
        &self,
        ctx: &Context,
        params: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_INITIALIZE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).Logout`.
    pub async fn logout(
        &self,
        ctx: &Context,
        params: LogoutRequest,
    ) -> Result<LogoutResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_LOGOUT, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableAcceptNes` (notification).
    pub async fn unstable_accept_nes(
        &self,
        ctx: &Context,
        params: UnstableAcceptNesNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, AGENT_METHOD_NES_ACCEPT, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableCloseNes`.
    pub async fn unstable_close_nes(
        &self,
        ctx: &Context,
        params: UnstableCloseNesRequest,
    ) -> Result<UnstableCloseNesResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_NES_CLOSE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableRejectNes` (notification).
    pub async fn unstable_reject_nes(
        &self,
        ctx: &Context,
        params: UnstableRejectNesNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, AGENT_METHOD_NES_REJECT, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableStartNes`.
    pub async fn unstable_start_nes(
        &self,
        ctx: &Context,
        params: UnstableStartNesRequest,
    ) -> Result<UnstableStartNesResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_NES_START, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableSuggestNes`.
    pub async fn unstable_suggest_nes(
        &self,
        ctx: &Context,
        params: UnstableSuggestNesRequest,
    ) -> Result<UnstableSuggestNesResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_NES_SUGGEST, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableDisableProvider`.
    pub async fn unstable_disable_provider(
        &self,
        ctx: &Context,
        params: UnstableDisableProviderRequest,
    ) -> Result<UnstableDisableProviderResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_PROVIDERS_DISABLE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableListProviders`.
    pub async fn unstable_list_providers(
        &self,
        ctx: &Context,
        params: UnstableListProvidersRequest,
    ) -> Result<UnstableListProvidersResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_PROVIDERS_LIST, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableSetProvider`.
    pub async fn unstable_set_provider(
        &self,
        ctx: &Context,
        params: UnstableSetProviderRequest,
    ) -> Result<UnstableSetProviderResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_PROVIDERS_SET, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).Cancel` (notification).
    pub async fn cancel(
        &self,
        ctx: &Context,
        params: CancelNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, AGENT_METHOD_SESSION_CANCEL, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).CloseSession`.
    pub async fn close_session(
        &self,
        ctx: &Context,
        params: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_CLOSE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableDeleteSession`.
    pub async fn unstable_delete_session(
        &self,
        ctx: &Context,
        params: UnstableDeleteSessionRequest,
    ) -> Result<UnstableDeleteSessionResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_DELETE, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).UnstableForkSession`.
    pub async fn unstable_fork_session(
        &self,
        ctx: &Context,
        params: UnstableForkSessionRequest,
    ) -> Result<UnstableForkSessionResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_FORK, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).ListSessions`.
    pub async fn list_sessions(
        &self,
        ctx: &Context,
        params: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_LIST, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).LoadSession`.
    pub async fn load_session(
        &self,
        ctx: &Context,
        params: LoadSessionRequest,
    ) -> Result<LoadSessionResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_LOAD, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).NewSession`.
    pub async fn new_session(
        &self,
        ctx: &Context,
        params: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_NEW, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).Prompt`. On error with an already
    /// cancelled ctx, Go fires a best-effort `session/cancel` for the
    /// session on a background context (errors ignored) so the agent stops
    /// the orphaned turn.
    pub async fn prompt(
        &self,
        ctx: &Context,
        params: PromptRequest,
    ) -> Result<PromptResponse, RequestError> {
        let result = self
            .conn
            .send_request(ctx, AGENT_METHOD_SESSION_PROMPT, Some(&params))
            .await;
        if result.is_err() && ctx.is_cancelled() {
            let _ = self
                .cancel(
                    &Context::background(),
                    CancelNotification {
                        session_id: params.session_id,
                        ..Default::default()
                    },
                )
                .await;
        }
        result
    }

    /// Go `(*ClientSideConnection).ResumeSession`.
    pub async fn resume_session(
        &self,
        ctx: &Context,
        params: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_RESUME, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).SetSessionConfigOption`.
    pub async fn set_session_config_option(
        &self,
        ctx: &Context,
        params: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_SET_CONFIG_OPTION, Some(&params))
            .await
    }

    /// Go `(*ClientSideConnection).SetSessionMode`.
    pub async fn set_session_mode(
        &self,
        ctx: &Context,
        params: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        self.conn
            .send_request(ctx, AGENT_METHOD_SESSION_SET_MODE, Some(&params))
            .await
    }

    // --- Extension methods (extensions.go, client-side methods) ---

    /// Go `(*ClientSideConnection).CallExtension`.
    pub async fn call_extension(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<&Value>,
    ) -> Result<Value, ExtensionError> {
        call_extension(&self.conn, ctx, method, params).await
    }

    /// Go `(*ClientSideConnection).NotifyExtension`.
    pub async fn notify_extension(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<&Value>,
    ) -> Result<(), ExtensionError> {
        notify_extension(&self.conn, ctx, method, params).await
    }
}
#[cfg(test)]
#[path = "client_tests.rs"]
mod client_tests;
