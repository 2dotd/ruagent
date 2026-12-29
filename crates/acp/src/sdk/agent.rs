//! Port of acp-go-sdk `agent.go` + `agent_gen.go` (v0.13.5): the agent-side
//! connection — inbound dispatch of the generated method switch, per-session
//! prompt cancellation, and the typed client calls the agent uses to reach
//! back to its client.
//!
//! Deviations (see `docs/port/acp.md`):
//! - Go dispatches the optional interfaces (`AgentLoader`,
//!   `AgentExperimental`, `ExtensionMethodHandler`) by type assertion,
//!   returning `NewMethodNotFound` when the assertion fails. Rust traits
//!   cannot be asserted on, so those methods are trait defaults returning
//!   `RequestError::method_not_found` — wire-identical.
//! - Go maps arbitrary agent errors with `toReqErr`; the Rust traits take
//!   `RequestError` directly (like `MethodHandler`).
//! - Go `SetLogger` (slog) is not ported: `connection.rs` logs through
//!   `tracing` globally.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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

/// Go `Agent` interface (types_gen.go v0.13.5) plus the optional Go
/// interfaces `AgentLoader`, `AgentExperimental` and
/// `ExtensionMethodHandler` as default methods (see module deviations).
#[async_trait]
pub trait Agent: Send + Sync {
    // --- Go `Agent` (required) ---

    /// Go `Agent.Authenticate` — `authenticate`.
    async fn authenticate(
        &self,
        ctx: Context,
        params: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError>;
    /// Go `Agent.Initialize` — `initialize`.
    async fn initialize(
        &self,
        ctx: Context,
        params: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError>;
    /// Go `Agent.Logout` — `logout`.
    async fn logout(
        &self,
        ctx: Context,
        params: LogoutRequest,
    ) -> Result<LogoutResponse, RequestError>;
    /// Go `Agent.Cancel` — `session/cancel` (notification).
    async fn cancel(&self, ctx: Context, params: CancelNotification) -> Result<(), RequestError>;
    /// Go `Agent.CloseSession` — `session/close`.
    async fn close_session(
        &self,
        ctx: Context,
        params: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError>;
    /// Go `Agent.ListSessions` — `session/list`.
    async fn list_sessions(
        &self,
        ctx: Context,
        params: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError>;
    /// Go `Agent.NewSession` — `session/new`.
    async fn new_session(
        &self,
        ctx: Context,
        params: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError>;
    /// Go `Agent.Prompt` — `session/prompt`. The ctx passed in is cancelled
    /// by a `session/cancel` notification for the same session or when a
    /// newer prompt for that session starts (Go `sessionCancels`).
    async fn prompt(
        &self,
        ctx: Context,
        params: PromptRequest,
    ) -> Result<PromptResponse, RequestError>;
    /// Go `Agent.ResumeSession` — `session/resume`.
    async fn resume_session(
        &self,
        ctx: Context,
        params: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError>;
    /// Go `Agent.SetSessionConfigOption` — `session/set_config_option`.
    async fn set_session_config_option(
        &self,
        ctx: Context,
        params: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError>;
    /// Go `Agent.SetSessionMode` — `session/set_mode`.
    async fn set_session_mode(
        &self,
        ctx: Context,
        params: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError>;

    // --- Go `AgentLoader` (optional) ---

    /// Go `AgentLoader.LoadSession` — `session/load`; default
    /// MethodNotFound mirrors the failed type assertion.
    async fn load_session(
        &self,
        ctx: Context,
        params: LoadSessionRequest,
    ) -> Result<LoadSessionResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_SESSION_LOAD))
    }

    // --- Go `AgentExperimental` (optional) ---

    /// Go `AgentExperimental.UnstableDidChangeDocument` —
    /// `document/didChange` (notification).
    async fn unstable_did_change_document(
        &self,
        ctx: Context,
        params: UnstableDidChangeDocumentNotification,
    ) -> Result<(), RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(
            AGENT_METHOD_DOCUMENT_DID_CHANGE,
        ))
    }
    /// Go `AgentExperimental.UnstableDidCloseDocument` —
    /// `document/didClose` (notification).
    async fn unstable_did_close_document(
        &self,
        ctx: Context,
        params: UnstableDidCloseDocumentNotification,
    ) -> Result<(), RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(
            AGENT_METHOD_DOCUMENT_DID_CLOSE,
        ))
    }
    /// Go `AgentExperimental.UnstableDidFocusDocument` —
    /// `document/didFocus` (notification).
    async fn unstable_did_focus_document(
        &self,
        ctx: Context,
        params: UnstableDidFocusDocumentNotification,
    ) -> Result<(), RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(
            AGENT_METHOD_DOCUMENT_DID_FOCUS,
        ))
    }
    /// Go `AgentExperimental.UnstableDidOpenDocument` —
    /// `document/didOpen` (notification).
    async fn unstable_did_open_document(
        &self,
        ctx: Context,
        params: UnstableDidOpenDocumentNotification,
    ) -> Result<(), RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(
            AGENT_METHOD_DOCUMENT_DID_OPEN,
        ))
    }
    /// Go `AgentExperimental.UnstableDidSaveDocument` —
    /// `document/didSave` (notification).
    async fn unstable_did_save_document(
        &self,
        ctx: Context,
        params: UnstableDidSaveDocumentNotification,
    ) -> Result<(), RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(
            AGENT_METHOD_DOCUMENT_DID_SAVE,
        ))
    }
    /// Go `AgentExperimental.UnstableAcceptNes` — `nes/accept` (notification).
    async fn unstable_accept_nes(
        &self,
        ctx: Context,
        params: UnstableAcceptNesNotification,
    ) -> Result<(), RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_NES_ACCEPT))
    }
    /// Go `AgentExperimental.UnstableCloseNes` — `nes/close`.
    async fn unstable_close_nes(
        &self,
        ctx: Context,
        params: UnstableCloseNesRequest,
    ) -> Result<UnstableCloseNesResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_NES_CLOSE))
    }
    /// Go `AgentExperimental.UnstableRejectNes` — `nes/reject` (notification).
    async fn unstable_reject_nes(
        &self,
        ctx: Context,
        params: UnstableRejectNesNotification,
    ) -> Result<(), RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_NES_REJECT))
    }
    /// Go `AgentExperimental.UnstableStartNes` — `nes/start`.
    async fn unstable_start_nes(
        &self,
        ctx: Context,
        params: UnstableStartNesRequest,
    ) -> Result<UnstableStartNesResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_NES_START))
    }
    /// Go `AgentExperimental.UnstableSuggestNes` — `nes/suggest`.
    async fn unstable_suggest_nes(
        &self,
        ctx: Context,
        params: UnstableSuggestNesRequest,
    ) -> Result<UnstableSuggestNesResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_NES_SUGGEST))
    }
    /// Go `AgentExperimental.UnstableDisableProvider` — `providers/disable`.
    async fn unstable_disable_provider(
        &self,
        ctx: Context,
        params: UnstableDisableProviderRequest,
    ) -> Result<UnstableDisableProviderResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(
            AGENT_METHOD_PROVIDERS_DISABLE,
        ))
    }
    /// Go `AgentExperimental.UnstableListProviders` — `providers/list`.
    async fn unstable_list_providers(
        &self,
        ctx: Context,
        params: UnstableListProvidersRequest,
    ) -> Result<UnstableListProvidersResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_PROVIDERS_LIST))
    }
    /// Go `AgentExperimental.UnstableSetProvider` — `providers/set`.
    async fn unstable_set_provider(
        &self,
        ctx: Context,
        params: UnstableSetProviderRequest,
    ) -> Result<UnstableSetProviderResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_PROVIDERS_SET))
    }
    /// Go `AgentExperimental.UnstableDeleteSession` — `session/delete`.
    async fn unstable_delete_session(
        &self,
        ctx: Context,
        params: UnstableDeleteSessionRequest,
    ) -> Result<UnstableDeleteSessionResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_SESSION_DELETE))
    }
    /// Go `AgentExperimental.UnstableForkSession` — `session/fork`.
    async fn unstable_fork_session(
        &self,
        ctx: Context,
        params: UnstableForkSessionRequest,
    ) -> Result<UnstableForkSessionResponse, RequestError> {
        let _ = (ctx, params);
        Err(RequestError::method_not_found(AGENT_METHOD_SESSION_FORK))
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

/// Go `sessionCancels map[string]context.CancelFunc`: one cancellation token
/// per in-flight prompt session.
type SessionCancels = Mutex<HashMap<String, CancellationToken>>;

/// Go `(*AgentSideConnection).handle` (agent_gen.go): the generated method
/// switch. Wrapped by [`ExtensionsDispatcher`] for `_`-prefixed methods.
struct AgentDispatcher {
    agent: Arc<dyn Agent>,
    session_cancels: SessionCancels,
}

#[async_trait]
impl MethodHandler for AgentDispatcher {
    async fn handle(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        let params = params.as_deref();
        match method {
            AGENT_METHOD_AUTHENTICATE => {
                let p = decode_params::<AuthenticateRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.authenticate(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_DOCUMENT_DID_CHANGE => {
                let p = decode_params::<UnstableDidChangeDocumentNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.agent.unstable_did_change_document(ctx, p).await?;
                Ok(Value::Null)
            }
            AGENT_METHOD_DOCUMENT_DID_CLOSE => {
                let p = decode_params::<UnstableDidCloseDocumentNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.agent.unstable_did_close_document(ctx, p).await?;
                Ok(Value::Null)
            }
            AGENT_METHOD_DOCUMENT_DID_FOCUS => {
                let p = decode_params::<UnstableDidFocusDocumentNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.agent.unstable_did_focus_document(ctx, p).await?;
                Ok(Value::Null)
            }
            AGENT_METHOD_DOCUMENT_DID_OPEN => {
                let p = decode_params::<UnstableDidOpenDocumentNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.agent.unstable_did_open_document(ctx, p).await?;
                Ok(Value::Null)
            }
            AGENT_METHOD_DOCUMENT_DID_SAVE => {
                let p = decode_params::<UnstableDidSaveDocumentNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.agent.unstable_did_save_document(ctx, p).await?;
                Ok(Value::Null)
            }
            AGENT_METHOD_INITIALIZE => {
                let p = decode_params::<InitializeRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.initialize(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_LOGOUT => {
                let p = decode_params::<LogoutRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.logout(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_NES_ACCEPT => {
                let p = decode_params::<UnstableAcceptNesNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.agent.unstable_accept_nes(ctx, p).await?;
                Ok(Value::Null)
            }
            AGENT_METHOD_NES_CLOSE => {
                let p = decode_params::<UnstableCloseNesRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.unstable_close_nes(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_NES_REJECT => {
                let p = decode_params::<UnstableRejectNesNotification>(params)?;
                p.validate().map_err(validate_err)?;
                self.agent.unstable_reject_nes(ctx, p).await?;
                Ok(Value::Null)
            }
            AGENT_METHOD_NES_START => {
                let p = decode_params::<UnstableStartNesRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.unstable_start_nes(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_NES_SUGGEST => {
                let p = decode_params::<UnstableSuggestNesRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.unstable_suggest_nes(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_PROVIDERS_DISABLE => {
                let p = decode_params::<UnstableDisableProviderRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.unstable_disable_provider(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_PROVIDERS_LIST => {
                let p = decode_params::<UnstableListProvidersRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.unstable_list_providers(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_PROVIDERS_SET => {
                let p = decode_params::<UnstableSetProviderRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.unstable_set_provider(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_CANCEL => {
                let p = decode_params::<CancelNotification>(params)?;
                p.validate().map_err(validate_err)?;
                // Go: cancel then delete the session's pending prompt ctx.
                {
                    let mut cancels = self.session_cancels.lock().unwrap();
                    if let Some(token) = cancels.remove(&p.session_id) {
                        token.cancel();
                    }
                }
                self.agent.cancel(ctx, p).await?;
                Ok(Value::Null)
            }
            AGENT_METHOD_SESSION_CLOSE => {
                let p = decode_params::<CloseSessionRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.close_session(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_DELETE => {
                let p = decode_params::<UnstableDeleteSessionRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.unstable_delete_session(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_FORK => {
                let p = decode_params::<UnstableForkSessionRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.unstable_fork_session(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_LIST => {
                let p = decode_params::<ListSessionsRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.list_sessions(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_LOAD => {
                let p = decode_params::<LoadSessionRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.load_session(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_NEW => {
                let p = decode_params::<NewSessionRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.new_session(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_PROMPT => {
                let p = decode_params::<PromptRequest>(params)?;
                p.validate().map_err(validate_err)?;
                // Go: reqCtx, cancel := context.WithCancel(ctx); a previous
                // prompt for the same session is cancelled first.
                let session_id = p.session_id.clone();
                let req_ctx = ctx.child();
                let token = req_ctx.cancel.clone();
                {
                    let mut cancels = self.session_cancels.lock().unwrap();
                    if let Some(prev) = cancels.insert(session_id.clone(), token) {
                        prev.cancel();
                    }
                }
                let result = self.agent.prompt(req_ctx, p).await;
                // Go deletes the entry unconditionally after Prompt returns.
                self.session_cancels.lock().unwrap().remove(&session_id);
                let resp = result?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_RESUME => {
                let p = decode_params::<ResumeSessionRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.resume_session(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_SET_CONFIG_OPTION => {
                let p = decode_params::<SetSessionConfigOptionRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.set_session_config_option(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            AGENT_METHOD_SESSION_SET_MODE => {
                let p = decode_params::<SetSessionModeRequest>(params)?;
                p.validate().map_err(validate_err)?;
                let resp = self.agent.set_session_mode(ctx, p).await?;
                Ok(to_value(&resp)?)
            }
            _ => Err(RequestError::method_not_found(method)),
        }
    }
}

/// Bridges [`Agent::handle_extension_method`] into the
/// [`ExtensionMethodHandler`] slot of [`ExtensionsDispatcher`] (Go: the
/// `a.agent.(ExtensionMethodHandler)` type assertion in
/// `handleWithExtensions`).
struct AgentExtensionBridge(Arc<dyn Agent>);

#[async_trait]
impl ExtensionMethodHandler for AgentExtensionBridge {
    async fn handle_extension_method(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError> {
        self.0.handle_extension_method(ctx, method, params).await
    }
}

/// Go `AgentSideConnection` (agent.go): the agent's view of a connection to
/// a client.
pub struct AgentSideConnection {
    conn: Connection,
    #[allow(dead_code)] // retained for parity with the Go struct
    agent: Arc<dyn Agent>,
    dispatcher: Arc<ExtensionsDispatcher>,
}

impl AgentSideConnection {
    /// Go `NewAgentSideConnection(agent, peerInput, peerOutput)`.
    pub fn new<W, R>(agent: Arc<dyn Agent>, peer_input: W, peer_output: R) -> Self
    where
        W: AsyncWrite + Send + Unpin + 'static,
        R: AsyncRead + Send + Unpin + 'static,
    {
        let dispatcher = Arc::new(ExtensionsDispatcher::new(
            Some(Arc::new(AgentExtensionBridge(agent.clone()))),
            Some(Arc::new(AgentDispatcher {
                agent: agent.clone(),
                session_cancels: Mutex::new(HashMap::new()),
            })),
        ));
        let conn = Connection::new(Some(dispatcher.clone()), peer_input, peer_output);
        Self {
            conn,
            agent,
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

    // --- Typed client calls (agent_gen.go:471-519) ---

    /// Go `(*AgentSideConnection).UnstableCompleteElicitation` (notification).
    pub async fn unstable_complete_elicitation(
        &self,
        ctx: &Context,
        params: UnstableCompleteElicitationNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, CLIENT_METHOD_ELICITATION_COMPLETE, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).UnstableCreateElicitation`.
    pub async fn unstable_create_elicitation(
        &self,
        ctx: &Context,
        params: UnstableCreateElicitationRequest,
    ) -> Result<UnstableCreateElicitationResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_ELICITATION_CREATE, Some(&params))
            .await
    }

    /// A raw request (pkg/acp's elicitation path needs the untouched
    /// response text, like Go's `elicitationReader`).
    pub async fn send_request_raw(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<Box<serde_json::value::RawValue>>,
    ) -> Result<Option<Box<serde_json::value::RawValue>>, RequestError> {
        self.conn.send_request_raw(ctx, method, params).await
    }

    /// Go `(*AgentSideConnection).ReadTextFile`.
    pub async fn read_text_file(
        &self,
        ctx: &Context,
        params: ReadTextFileRequest,
    ) -> Result<ReadTextFileResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_FS_READ_TEXT_FILE, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).WriteTextFile`.
    pub async fn write_text_file(
        &self,
        ctx: &Context,
        params: WriteTextFileRequest,
    ) -> Result<WriteTextFileResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_FS_WRITE_TEXT_FILE, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).UnstableConnectMcp`.
    pub async fn unstable_connect_mcp(
        &self,
        ctx: &Context,
        params: UnstableConnectMcpRequest,
    ) -> Result<UnstableConnectMcpResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_MCP_CONNECT, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).UnstableDisconnectMcp`.
    pub async fn unstable_disconnect_mcp(
        &self,
        ctx: &Context,
        params: UnstableDisconnectMcpRequest,
    ) -> Result<UnstableDisconnectMcpResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_MCP_DISCONNECT, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).RequestPermission`.
    pub async fn request_permission(
        &self,
        ctx: &Context,
        params: RequestPermissionRequest,
    ) -> Result<RequestPermissionResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_SESSION_REQUEST_PERMISSION, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).SessionUpdate` (notification).
    pub async fn session_update(
        &self,
        ctx: &Context,
        params: SessionNotification,
    ) -> Result<(), RequestError> {
        self.conn
            .send_notification(ctx, CLIENT_METHOD_SESSION_UPDATE, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).CreateTerminal`.
    pub async fn create_terminal(
        &self,
        ctx: &Context,
        params: CreateTerminalRequest,
    ) -> Result<CreateTerminalResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_TERMINAL_CREATE, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).KillTerminal`.
    pub async fn kill_terminal(
        &self,
        ctx: &Context,
        params: KillTerminalRequest,
    ) -> Result<KillTerminalResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_TERMINAL_KILL, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).TerminalOutput`.
    pub async fn terminal_output(
        &self,
        ctx: &Context,
        params: TerminalOutputRequest,
    ) -> Result<TerminalOutputResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_TERMINAL_OUTPUT, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).ReleaseTerminal`.
    pub async fn release_terminal(
        &self,
        ctx: &Context,
        params: ReleaseTerminalRequest,
    ) -> Result<ReleaseTerminalResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_TERMINAL_RELEASE, Some(&params))
            .await
    }

    /// Go `(*AgentSideConnection).WaitForTerminalExit`.
    pub async fn wait_for_terminal_exit(
        &self,
        ctx: &Context,
        params: WaitForTerminalExitRequest,
    ) -> Result<WaitForTerminalExitResponse, RequestError> {
        self.conn
            .send_request(ctx, CLIENT_METHOD_TERMINAL_WAIT_FOR_EXIT, Some(&params))
            .await
    }

    // --- Extension methods (extensions.go, agent-side methods) ---

    /// Go `(*AgentSideConnection).CallExtension`.
    pub async fn call_extension(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<&Value>,
    ) -> Result<Value, ExtensionError> {
        call_extension(&self.conn, ctx, method, params).await
    }

    /// Go `(*AgentSideConnection).NotifyExtension`.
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
#[path = "agent_tests.rs"]
mod agent_tests;
