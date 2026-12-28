//! Ports of the acp-go-sdk `acp_test.go` cases covering the agent side:
//! `TestConnectionHandlesInitialize` (885),
//! `TestPromptCancellationSendsCancelAndAllowsNewSession` (958),
//! `TestPromptWaitsForSessionUpdatesComplete` (1059),
//! `TestAgentDispatch_AllowsPartialUnstableMethodImplementation` (407),
//! `TestExtensionMethods_*` (1291-1460), plus wire sweeps for the typed
//! `AgentSideConnection` client calls (agent_gen.go:471-519).
//!
//! Deviations (see `docs/port/acp.md`):
//! - Go `agentFuncs`/`clientFuncs` are closure structs; the Rust stubs are
//!   concrete structs with direct trait impls (`#[async_trait]` cannot
//!   process `macro_rules!`-generated methods — attribute macros see the
//!   unexpanded call).
//! - Unobserved stub methods fail loudly (`stub_err`) where Go's zero-value
//!   funcs are unobservable in the ported assertions.
//! - `TestExtensionMethods_UnknownNotification_DoesNotLog` asserts on a
//!   slog buffer; `SetLogger` is not ported (connection logs via `tracing`),
//!   so only the observable part (handler invoked, NotifyExtension returns
//!   Ok) is asserted.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{duplex, AsyncBufReadExt, AsyncWriteExt};

use super::*;
use crate::sdk::client::{Client, ClientSideConnection};
use crate::sdk::connection::MethodHandler;
use crate::sdk::extensions::ExtensionError;
use crate::sdk::helpers::*;

const WAIT: Duration = Duration::from_secs(2);

fn stub_err() -> RequestError {
    RequestError::internal("stub method not used in test")
}

/// Go `agentFuncs` with `InitializeFunc`/`NewSessionFunc`/`LoadSessionFunc`/
/// `AuthenticateFunc`/`PromptFunc`/`CancelFunc` set (acp_test.go:885-950);
/// unset funcs return Go zero values.
struct InitEchoAgent;

#[async_trait]
impl Agent for InitEchoAgent {
    async fn authenticate(
        &self,
        _: Context,
        _: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        Ok(Default::default())
    }
    async fn initialize(
        &self,
        _: Context,
        p: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        Ok(InitializeResponse {
            protocol_version: p.protocol_version,
            agent_capabilities: AgentCapabilities {
                load_session: true,
                ..Default::default()
            },
            auth_methods: vec![AuthMethod::Agent(AuthMethodAgent {
                id: "oauth".into(),
                name: "OAuth".into(),
                description: Some("Authenticate with OAuth".into()),
                ..Default::default()
            })],
            ..Default::default()
        })
    }
    async fn logout(&self, _: Context, _: LogoutRequest) -> Result<LogoutResponse, RequestError> {
        Err(stub_err())
    }
    async fn cancel(&self, _: Context, _: CancelNotification) -> Result<(), RequestError> {
        Ok(())
    }
    async fn close_session(
        &self,
        _: Context,
        _: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        Err(stub_err())
    }
    async fn list_sessions(
        &self,
        _: Context,
        _: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        Err(stub_err())
    }
    async fn new_session(
        &self,
        _: Context,
        _: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        Ok(NewSessionResponse {
            session_id: "test-session".into(),
            ..Default::default()
        })
    }
    async fn prompt(&self, _: Context, _: PromptRequest) -> Result<PromptResponse, RequestError> {
        Ok(PromptResponse {
            stop_reason: StopReason::end_turn(),
            ..Default::default()
        })
    }
    async fn load_session(
        &self,
        _: Context,
        _: LoadSessionRequest,
    ) -> Result<LoadSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn resume_session(
        &self,
        _: Context,
        _: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        Err(stub_err())
    }
    async fn set_session_config_option(
        &self,
        _: Context,
        _: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        Err(stub_err())
    }
    async fn set_session_mode(
        &self,
        _: Context,
        _: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        Err(stub_err())
    }
}

/// Go `agentNoExtensions` (acp_test.go:1247): zero-value responses, no
/// extension hook, so the trait default `MethodNotFound` applies.
struct BareAgent;

#[async_trait]
impl Agent for BareAgent {
    async fn authenticate(
        &self,
        _: Context,
        _: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        Ok(Default::default())
    }
    async fn initialize(
        &self,
        _: Context,
        _: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        Ok(Default::default())
    }
    async fn logout(&self, _: Context, _: LogoutRequest) -> Result<LogoutResponse, RequestError> {
        Ok(Default::default())
    }
    async fn cancel(&self, _: Context, _: CancelNotification) -> Result<(), RequestError> {
        Ok(())
    }
    async fn close_session(
        &self,
        _: Context,
        _: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn list_sessions(
        &self,
        _: Context,
        _: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        Ok(Default::default())
    }
    async fn new_session(
        &self,
        _: Context,
        _: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn prompt(&self, _: Context, _: PromptRequest) -> Result<PromptResponse, RequestError> {
        Ok(Default::default())
    }
    async fn resume_session(
        &self,
        _: Context,
        _: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn set_session_config_option(
        &self,
        _: Context,
        _: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn set_session_mode(
        &self,
        _: Context,
        _: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        Ok(Default::default())
    }
}

/// Go `TestPromptCancellationSendsCancelAndAllowsNewSession` agent side
/// (acp_test.go:966-996): Prompt waits for ctx cancellation; Cancel records
/// the sessionId.
struct CancelWaitAgent {
    cancel_tx: tokio::sync::mpsc::Sender<String>,
    prompt_done: tokio::sync::mpsc::Sender<()>,
}

#[async_trait]
impl Agent for CancelWaitAgent {
    async fn authenticate(
        &self,
        _: Context,
        _: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        Ok(Default::default())
    }
    async fn initialize(
        &self,
        _: Context,
        _: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        Ok(InitializeResponse {
            protocol_version: PROTOCOL_VERSION_NUMBER,
            ..Default::default()
        })
    }
    async fn logout(&self, _: Context, _: LogoutRequest) -> Result<LogoutResponse, RequestError> {
        Err(stub_err())
    }
    async fn close_session(
        &self,
        _: Context,
        _: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        Err(stub_err())
    }
    async fn list_sessions(
        &self,
        _: Context,
        _: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        Err(stub_err())
    }
    async fn new_session(
        &self,
        _: Context,
        _: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        Ok(NewSessionResponse {
            session_id: "s-1".into(),
            ..Default::default()
        })
    }
    async fn load_session(
        &self,
        _: Context,
        _: LoadSessionRequest,
    ) -> Result<LoadSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn prompt(&self, ctx: Context, _: PromptRequest) -> Result<PromptResponse, RequestError> {
        ctx.cancel.cancelled().await;
        let _ = self.prompt_done.try_send(());
        Ok(PromptResponse {
            stop_reason: StopReason::cancelled(),
            ..Default::default()
        })
    }
    async fn cancel(&self, _: Context, p: CancelNotification) -> Result<(), RequestError> {
        let _ = self.cancel_tx.try_send(p.session_id);
        Ok(())
    }
    async fn resume_session(
        &self,
        _: Context,
        _: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        Err(stub_err())
    }
    async fn set_session_config_option(
        &self,
        _: Context,
        _: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        Err(stub_err())
    }
    async fn set_session_mode(
        &self,
        _: Context,
        _: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        Err(stub_err())
    }
}

/// Go `TestPromptWaitsForSessionUpdatesComplete` agent side (acp_test.go:
/// 1096-1131): Prompt sends `numUpdates` SessionUpdate notifications, then
/// responds.
const NUM_UPDATES: usize = 10;

struct UpdateAgent {
    conn: Arc<OnceLock<Arc<AgentSideConnection>>>,
    done_tx: tokio::sync::mpsc::Sender<()>,
}

#[async_trait]
impl Agent for UpdateAgent {
    async fn authenticate(
        &self,
        _: Context,
        _: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        Ok(Default::default())
    }
    async fn initialize(
        &self,
        _: Context,
        _: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        Ok(InitializeResponse {
            protocol_version: PROTOCOL_VERSION_NUMBER,
            agent_capabilities: AgentCapabilities {
                load_session: false,
                ..Default::default()
            },
            auth_methods: vec![],
            ..Default::default()
        })
    }
    async fn logout(&self, _: Context, _: LogoutRequest) -> Result<LogoutResponse, RequestError> {
        Err(stub_err())
    }
    async fn cancel(&self, _: Context, _: CancelNotification) -> Result<(), RequestError> {
        Ok(())
    }
    async fn close_session(
        &self,
        _: Context,
        _: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        Err(stub_err())
    }
    async fn list_sessions(
        &self,
        _: Context,
        _: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        Err(stub_err())
    }
    async fn new_session(
        &self,
        _: Context,
        _: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        Ok(NewSessionResponse {
            session_id: "test-session".into(),
            ..Default::default()
        })
    }
    async fn load_session(
        &self,
        _: Context,
        _: LoadSessionRequest,
    ) -> Result<LoadSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn prompt(&self, ctx: Context, p: PromptRequest) -> Result<PromptResponse, RequestError> {
        let conn = self.conn.get().expect("connection wired");
        for _ in 0..NUM_UPDATES {
            let _ = conn
                .session_update(
                    &ctx,
                    SessionNotification {
                        session_id: p.session_id.clone(),
                        update: SessionUpdate::AgentMessageChunk(SessionUpdateAgentMessageChunk {
                            content: text_block("chunk"),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
                .await;
        }
        // Small delay to ensure notifications are queued (Go: 10ms).
        tokio::time::sleep(Duration::from_millis(10)).await;
        let _ = self.done_tx.try_send(());
        Ok(PromptResponse {
            stop_reason: StopReason::end_turn(),
            ..Default::default()
        })
    }
    async fn resume_session(
        &self,
        _: Context,
        _: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        Err(stub_err())
    }
    async fn set_session_config_option(
        &self,
        _: Context,
        _: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        Err(stub_err())
    }
    async fn set_session_mode(
        &self,
        _: Context,
        _: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        Err(stub_err())
    }
}

/// Go `forkOnlyUnstableAgent` (acp_test.go:354): only the fork method is
/// implemented; everything else is a Go zero value.
struct ForkOnlyAgent {
    called: AtomicBool,
}

#[async_trait]
impl Agent for ForkOnlyAgent {
    async fn authenticate(
        &self,
        _: Context,
        _: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        Ok(Default::default())
    }
    async fn initialize(
        &self,
        _: Context,
        _: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        Ok(Default::default())
    }
    async fn logout(&self, _: Context, _: LogoutRequest) -> Result<LogoutResponse, RequestError> {
        Ok(Default::default())
    }
    async fn cancel(&self, _: Context, _: CancelNotification) -> Result<(), RequestError> {
        Ok(())
    }
    async fn close_session(
        &self,
        _: Context,
        _: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn list_sessions(
        &self,
        _: Context,
        _: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        Ok(Default::default())
    }
    async fn new_session(
        &self,
        _: Context,
        _: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn prompt(&self, _: Context, _: PromptRequest) -> Result<PromptResponse, RequestError> {
        Ok(Default::default())
    }
    async fn resume_session(
        &self,
        _: Context,
        _: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn set_session_config_option(
        &self,
        _: Context,
        _: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn set_session_mode(
        &self,
        _: Context,
        _: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        Ok(Default::default())
    }
    async fn unstable_fork_session(
        &self,
        _: Context,
        _: UnstableForkSessionRequest,
    ) -> Result<UnstableForkSessionResponse, RequestError> {
        self.called.store(true, Ordering::SeqCst);
        Ok(UnstableForkSessionResponse {
            session_id: "forked-session".into(),
            ..Default::default()
        })
    }
}

/// `extEchoParams` / `extEchoResult` (acp_test.go:1239-1245).
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
struct ExtEchoParams {
    msg: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
struct ExtEchoResult {
    msg: String,
}

fn echo_error(got: &str, expected: &str) -> RequestError {
    RequestError::internal_error(Some(json!({"expected": expected, "got": got})))
}

/// Go `agentFuncs.HandleExtensionMethodFunc` echo (acp_test.go:1293-1307).
struct ExtEchoAgent;

#[async_trait]
impl Agent for ExtEchoAgent {
    async fn authenticate(
        &self,
        _: Context,
        _: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        Ok(Default::default())
    }
    async fn initialize(
        &self,
        _: Context,
        _: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        Ok(Default::default())
    }
    async fn logout(&self, _: Context, _: LogoutRequest) -> Result<LogoutResponse, RequestError> {
        Ok(Default::default())
    }
    async fn cancel(&self, _: Context, _: CancelNotification) -> Result<(), RequestError> {
        Ok(())
    }
    async fn close_session(
        &self,
        _: Context,
        _: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn list_sessions(
        &self,
        _: Context,
        _: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        Ok(Default::default())
    }
    async fn new_session(
        &self,
        _: Context,
        _: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn prompt(&self, _: Context, _: PromptRequest) -> Result<PromptResponse, RequestError> {
        Ok(Default::default())
    }
    async fn resume_session(
        &self,
        _: Context,
        _: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn set_session_config_option(
        &self,
        _: Context,
        _: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn set_session_mode(
        &self,
        _: Context,
        _: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        Ok(Default::default())
    }
    async fn handle_extension_method(
        &self,
        _: Context,
        method: &str,
        params: Option<Box<serde_json::value::RawValue>>,
    ) -> Result<Value, RequestError> {
        if method != "_vendor.test/echo" {
            return Err(echo_error(method, "_vendor.test/echo"));
        }
        let raw = params.ok_or_else(|| RequestError::invalid_params(None))?;
        let p: ExtEchoParams = serde_json::from_str(raw.get()).map_err(RequestError::internal)?;
        serde_json::to_value(ExtEchoResult { msg: p.msg }).map_err(RequestError::internal)
    }
}

/// Go `agentFuncs.HandleExtensionMethodFunc` that signals `done` then
/// returns MethodNotFound (acp_test.go:1355-1360).
struct ExtNotifyAgent {
    done: tokio::sync::mpsc::Sender<()>,
}

#[async_trait]
impl Agent for ExtNotifyAgent {
    async fn authenticate(
        &self,
        _: Context,
        _: AuthenticateRequest,
    ) -> Result<AuthenticateResponse, RequestError> {
        Ok(Default::default())
    }
    async fn initialize(
        &self,
        _: Context,
        _: InitializeRequest,
    ) -> Result<InitializeResponse, RequestError> {
        Ok(Default::default())
    }
    async fn logout(&self, _: Context, _: LogoutRequest) -> Result<LogoutResponse, RequestError> {
        Ok(Default::default())
    }
    async fn cancel(&self, _: Context, _: CancelNotification) -> Result<(), RequestError> {
        Ok(())
    }
    async fn close_session(
        &self,
        _: Context,
        _: CloseSessionRequest,
    ) -> Result<CloseSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn list_sessions(
        &self,
        _: Context,
        _: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, RequestError> {
        Ok(Default::default())
    }
    async fn new_session(
        &self,
        _: Context,
        _: NewSessionRequest,
    ) -> Result<NewSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn prompt(&self, _: Context, _: PromptRequest) -> Result<PromptResponse, RequestError> {
        Ok(Default::default())
    }
    async fn resume_session(
        &self,
        _: Context,
        _: ResumeSessionRequest,
    ) -> Result<ResumeSessionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn set_session_config_option(
        &self,
        _: Context,
        _: SetSessionConfigOptionRequest,
    ) -> Result<SetSessionConfigOptionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn set_session_mode(
        &self,
        _: Context,
        _: SetSessionModeRequest,
    ) -> Result<SetSessionModeResponse, RequestError> {
        Ok(Default::default())
    }
    async fn handle_extension_method(
        &self,
        _: Context,
        method: &str,
        _: Option<Box<serde_json::value::RawValue>>,
    ) -> Result<Value, RequestError> {
        let _ = self.done.try_send(());
        Err(RequestError::method_not_found(method))
    }
}

/// Go `clientFuncs{}` (all nil funcs → zero-value responses).
struct NoopClient;

#[async_trait]
impl Client for NoopClient {
    async fn read_text_file(
        &self,
        _: Context,
        _: ReadTextFileRequest,
    ) -> Result<ReadTextFileResponse, RequestError> {
        Ok(Default::default())
    }
    async fn write_text_file(
        &self,
        _: Context,
        _: WriteTextFileRequest,
    ) -> Result<WriteTextFileResponse, RequestError> {
        Ok(Default::default())
    }
    async fn request_permission(
        &self,
        _: Context,
        _: RequestPermissionRequest,
    ) -> Result<RequestPermissionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn session_update(&self, _: Context, _: SessionNotification) -> Result<(), RequestError> {
        Ok(())
    }
    async fn create_terminal(
        &self,
        _: Context,
        _: CreateTerminalRequest,
    ) -> Result<CreateTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn kill_terminal(
        &self,
        _: Context,
        _: KillTerminalRequest,
    ) -> Result<KillTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn terminal_output(
        &self,
        _: Context,
        _: TerminalOutputRequest,
    ) -> Result<TerminalOutputResponse, RequestError> {
        Ok(Default::default())
    }
    async fn release_terminal(
        &self,
        _: Context,
        _: ReleaseTerminalRequest,
    ) -> Result<ReleaseTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn wait_for_terminal_exit(
        &self,
        _: Context,
        _: WaitForTerminalExitRequest,
    ) -> Result<WaitForTerminalExitResponse, RequestError> {
        Ok(Default::default())
    }
}

/// Go `clientFuncs.SessionUpdateFunc` tracking execution (acp_test.go:1082).
struct CountingClient {
    started: Arc<AtomicBool>,
    completed: Arc<std::sync::atomic::AtomicU64>,
}

#[async_trait]
impl Client for CountingClient {
    async fn read_text_file(
        &self,
        _: Context,
        _: ReadTextFileRequest,
    ) -> Result<ReadTextFileResponse, RequestError> {
        Ok(ReadTextFileResponse {
            content: "test".into(),
            ..Default::default()
        })
    }
    async fn write_text_file(
        &self,
        _: Context,
        _: WriteTextFileRequest,
    ) -> Result<WriteTextFileResponse, RequestError> {
        Ok(Default::default())
    }
    async fn request_permission(
        &self,
        _: Context,
        _: RequestPermissionRequest,
    ) -> Result<RequestPermissionResponse, RequestError> {
        Ok(RequestPermissionResponse {
            outcome: RequestPermissionOutcome::Selected(RequestPermissionOutcomeSelected {
                option_id: "allow".into(),
                ..Default::default()
            }),
            ..Default::default()
        })
    }
    async fn session_update(&self, _: Context, _: SessionNotification) -> Result<(), RequestError> {
        self.started.store(true, Ordering::SeqCst);
        // Simulate processing time (Go: 50ms).
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.completed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn create_terminal(
        &self,
        _: Context,
        _: CreateTerminalRequest,
    ) -> Result<CreateTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn kill_terminal(
        &self,
        _: Context,
        _: KillTerminalRequest,
    ) -> Result<KillTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn terminal_output(
        &self,
        _: Context,
        _: TerminalOutputRequest,
    ) -> Result<TerminalOutputResponse, RequestError> {
        Ok(Default::default())
    }
    async fn release_terminal(
        &self,
        _: Context,
        _: ReleaseTerminalRequest,
    ) -> Result<ReleaseTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn wait_for_terminal_exit(
        &self,
        _: Context,
        _: WaitForTerminalExitRequest,
    ) -> Result<WaitForTerminalExitResponse, RequestError> {
        Ok(Default::default())
    }
}

/// Go `clientFuncs.HandleExtensionMethodFunc` echo on the client side
/// (acp_test.go:1393-1402).
struct ExtClient;

#[async_trait]
impl Client for ExtClient {
    async fn read_text_file(
        &self,
        _: Context,
        _: ReadTextFileRequest,
    ) -> Result<ReadTextFileResponse, RequestError> {
        Ok(Default::default())
    }
    async fn write_text_file(
        &self,
        _: Context,
        _: WriteTextFileRequest,
    ) -> Result<WriteTextFileResponse, RequestError> {
        Ok(Default::default())
    }
    async fn request_permission(
        &self,
        _: Context,
        _: RequestPermissionRequest,
    ) -> Result<RequestPermissionResponse, RequestError> {
        Ok(Default::default())
    }
    async fn session_update(&self, _: Context, _: SessionNotification) -> Result<(), RequestError> {
        Ok(())
    }
    async fn create_terminal(
        &self,
        _: Context,
        _: CreateTerminalRequest,
    ) -> Result<CreateTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn kill_terminal(
        &self,
        _: Context,
        _: KillTerminalRequest,
    ) -> Result<KillTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn terminal_output(
        &self,
        _: Context,
        _: TerminalOutputRequest,
    ) -> Result<TerminalOutputResponse, RequestError> {
        Ok(Default::default())
    }
    async fn release_terminal(
        &self,
        _: Context,
        _: ReleaseTerminalRequest,
    ) -> Result<ReleaseTerminalResponse, RequestError> {
        Ok(Default::default())
    }
    async fn wait_for_terminal_exit(
        &self,
        _: Context,
        _: WaitForTerminalExitRequest,
    ) -> Result<WaitForTerminalExitResponse, RequestError> {
        Ok(Default::default())
    }
    async fn handle_extension_method(
        &self,
        _: Context,
        method: &str,
        params: Option<Box<serde_json::value::RawValue>>,
    ) -> Result<Value, RequestError> {
        if method != "_vendor.test/echo" {
            return Err(echo_error(method, "_vendor.test/echo"));
        }
        let raw = params.ok_or_else(|| RequestError::invalid_params(None))?;
        let p: ExtEchoParams = serde_json::from_str(raw.get()).map_err(RequestError::internal)?;
        serde_json::to_value(ExtEchoResult { msg: p.msg }).map_err(RequestError::internal)
    }
}

/// Two connections wired back to back over duplices: the client writes on
/// `c2a` and reads from `a2c`; the agent is the reverse.
fn wired_pair(
    agent: Arc<dyn Agent>,
    client: Arc<dyn Client>,
) -> (Arc<ClientSideConnection>, Arc<AgentSideConnection>) {
    // One duplex call = one connected pair of endpoints (tokio mem.rs).
    let (c2a, a2c) = duplex(1 << 20);
    let (c2a_r, c2a_w) = tokio::io::split(c2a);
    let (a2c_r, a2c_w) = tokio::io::split(a2c);
    let client_conn = Arc::new(ClientSideConnection::new(client, c2a_w, c2a_r));
    let agent_conn = Arc::new(AgentSideConnection::new(agent, a2c_w, a2c_r));
    (client_conn, agent_conn)
}

/// Go `TestConnectionHandlesInitialize` (acp_test.go:885).
#[tokio::test]
async fn connection_handles_initialize() {
    let (client, _agent) = wired_pair(Arc::new(InitEchoAgent), Arc::new(NoopClient));

    let resp = client
        .initialize(
            &Context::background(),
            InitializeRequest {
                protocol_version: PROTOCOL_VERSION_NUMBER,
                client_capabilities: ClientCapabilities {
                    fs: FileSystemCapabilities {
                        read_text_file: false,
                        write_text_file: false,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .expect("initialize error");
    assert_eq!(resp.protocol_version, PROTOCOL_VERSION_NUMBER);
    assert!(
        resp.agent_capabilities.load_session,
        "expected loadSession true"
    );
    assert_eq!(
        resp.auth_methods.len(),
        1,
        "unexpected authMethods: {:?}",
        resp.auth_methods
    );
    match &resp.auth_methods[0] {
        AuthMethod::Agent(a) => assert_eq!(a.id, "oauth"),
        other => panic!("unexpected authMethod: {other:?}"),
    }
}

/// Go `TestPromptCancellationSendsCancelAndAllowsNewSession` (acp_test.go:958).
#[tokio::test]
async fn prompt_cancellation_sends_cancel_and_allows_new_session() {
    let (cancel_tx, mut cancel_rx) = tokio::sync::mpsc::channel::<String>(1);
    let (prompt_done_tx, mut prompt_done_rx) = tokio::sync::mpsc::channel::<()>(1);
    let (client, _agent) = wired_pair(
        Arc::new(CancelWaitAgent {
            cancel_tx,
            prompt_done: prompt_done_tx,
        }),
        Arc::new(NoopClient),
    );

    let bg = Context::background();
    client
        .initialize(
            &Context::background(),
            InitializeRequest {
                protocol_version: PROTOCOL_VERSION_NUMBER,
                ..Default::default()
            },
        )
        .await
        .expect("initialize");
    let sess = client
        .new_session(
            &Context::background(),
            NewSessionRequest {
                cwd: "/".into(),
                mcp_servers: Some(vec![McpServer::default()]),
                ..Default::default()
            },
        )
        .await
        .expect("newSession");

    // Start a prompt with a cancelable context, then cancel it.
    let turn_ctx = bg.child();
    let session_id = sess.session_id.clone();
    let prompt_session_id = session_id.clone();
    let client_for_prompt = client.clone();
    let turn_ctx_spawn = turn_ctx.clone();
    let prompt_handle = tokio::spawn(async move {
        client_for_prompt
            .prompt(
                &turn_ctx_spawn,
                PromptRequest {
                    session_id: prompt_session_id,
                    prompt: Some(vec![text_block("hello")]),
                    ..Default::default()
                },
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(50)).await;
    turn_ctx.cancel.cancel();

    // Expect a session/cancel notification on the agent side.
    let sid = tokio::time::timeout(WAIT, cancel_rx.recv())
        .await
        .expect("timeout waiting for session/cancel")
        .expect("channel closed");
    assert!(
        sid == session_id || sid == "s-1",
        "unexpected cancel session id: {sid:?}"
    );

    // The agent's prompt should have finished due to ctx cancellation.
    tokio::time::timeout(WAIT, prompt_done_rx.recv())
        .await
        .expect("timeout waiting for prompt to finish after cancel")
        .expect("channel closed");
    let _ = prompt_handle.await;

    // Connection remains usable: create another session.
    client
        .new_session(
            &Context::background(),
            NewSessionRequest {
                cwd: "/".into(),
                mcp_servers: Some(vec![McpServer::default()]),
                ..Default::default()
            },
        )
        .await
        .expect("newSession after cancel");
}

/// Go `TestPromptWaitsForSessionUpdatesComplete` (acp_test.go:1059).
#[tokio::test]
async fn prompt_waits_for_session_updates_complete() {
    let started = Arc::new(AtomicBool::new(false));
    let completed = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (done_tx, mut done_rx) = tokio::sync::mpsc::channel::<()>(1);
    let conn_slot: Arc<OnceLock<Arc<AgentSideConnection>>> = Arc::new(OnceLock::new());

    // One duplex call = one connected pair of endpoints (tokio mem.rs).
    let (c2a, a2c) = duplex(1 << 20);
    let (c2a_r, c2a_w) = tokio::io::split(c2a);
    let (a2c_r, a2c_w) = tokio::io::split(a2c);
    let client = Arc::new(ClientSideConnection::new(
        Arc::new(CountingClient {
            started: started.clone(),
            completed: completed.clone(),
        }),
        c2a_w,
        c2a_r,
    ));
    let agent = Arc::new(UpdateAgent {
        conn: conn_slot.clone(),
        done_tx,
    });
    let agent_conn: Arc<AgentSideConnection> =
        Arc::new(AgentSideConnection::new(agent, a2c_w, a2c_r));
    // OnceLock's error type is Arc<AgentSideConnection> (no Debug); set exactly once.
    conn_slot.set(agent_conn).ok();

    client
        .initialize(
            &Context::background(),
            InitializeRequest {
                protocol_version: PROTOCOL_VERSION_NUMBER,
                ..Default::default()
            },
        )
        .await
        .expect("initialize");
    let sess = client
        .new_session(
            &Context::background(),
            NewSessionRequest {
                cwd: "/".into(),
                mcp_servers: Some(vec![McpServer::default()]),
                ..Default::default()
            },
        )
        .await
        .expect("newSession");

    client
        .prompt(
            &Context::background(),
            PromptRequest {
                session_id: sess.session_id,
                prompt: Some(vec![text_block("test")]),
                ..Default::default()
            },
        )
        .await
        .expect("prompt");

    // Agent's PromptFunc finished sending updates (Go: wg.Wait()).
    tokio::time::timeout(WAIT, done_rx.recv())
        .await
        .expect("timeout waiting for agent prompt completion")
        .expect("channel closed");

    // When Prompt() returns, all SessionUpdate notifications sent before the
    // PromptResponse must have been fully processed.
    assert!(started.load(Ordering::SeqCst), "no SessionUpdate handled");
    assert_eq!(
        completed.load(Ordering::SeqCst),
        NUM_UPDATES as u64,
        "Prompt() returned with only {}/{} SessionUpdate handlers completed",
        completed.load(Ordering::SeqCst),
        NUM_UPDATES
    );
}

/// Go `TestAgentDispatch_AllowsPartialUnstableMethodImplementation`
/// (acp_test.go:407): dispatch reaches the one implemented unstable method.
#[tokio::test]
async fn agent_dispatch_allows_partial_unstable_method_implementation() {
    let agent = Arc::new(ForkOnlyAgent {
        called: AtomicBool::new(false),
    });
    let dispatcher = AgentDispatcher {
        agent: agent.clone(),
        session_cancels: Mutex::new(HashMap::new()),
    };

    let params = serde_json::to_string(&UnstableForkSessionRequest {
        cwd: "/tmp".into(),
        session_id: "source-session".into(),
        ..Default::default()
    })
    .unwrap();
    let raw = serde_json::value::RawValue::from_string(params).unwrap();

    let result = dispatcher
        .handle(Context::background(), AGENT_METHOD_SESSION_FORK, Some(raw))
        .await
        .expect("unexpected request error");
    assert!(
        agent.called.load(Ordering::SeqCst),
        "expected UnstableForkSession to be invoked"
    );
    assert_eq!(result["sessionId"], json!("forked-session"));
}

/// Go `TestExtensionMethods_ClientToAgentRequest` (acp_test.go:1291).
#[tokio::test]
async fn extension_methods_client_to_agent_request() {
    let (client, _agent) = wired_pair(Arc::new(ExtEchoAgent), Arc::new(NoopClient));

    let resp = client
        .call_extension(
            &Context::background(),
            "_vendor.test/echo",
            Some(&serde_json::to_value(ExtEchoParams { msg: "hi".into() }).unwrap()),
        )
        .await
        .expect("CallExtension");
    let parsed: ExtEchoResult = serde_json::from_value(resp).unwrap();
    assert_eq!(parsed.msg, "hi");
}

/// Go `TestExtensionMethods_UnknownRequest_ReturnsMethodNotFound`
/// (acp_test.go:1330).
#[tokio::test]
async fn extension_methods_unknown_request_returns_method_not_found() {
    let (client, _agent) = wired_pair(Arc::new(BareAgent), Arc::new(NoopClient));

    let err = client
        .call_extension(
            &Context::background(),
            "_vendor.test/missing",
            Some(&serde_json::to_value(ExtEchoParams { msg: "hi".into() }).unwrap()),
        )
        .await
        .expect_err("expected error");
    match err {
        ExtensionError::Request(re) => assert_eq!(
            re.code, -32601,
            "expected method not found, got {}",
            re.code
        ),
        other => panic!("expected ExtensionError::Request, got {other:?}"),
    }
}

/// Go `TestExtensionMethods_UnknownNotification_DoesNotLog` (acp_test.go:1353).
/// Deviation: the slog log-buffer assertion is dropped (`SetLogger` not
/// ported); the handler invocation and Ok return are asserted.
#[tokio::test]
async fn extension_methods_unknown_notification_handler_is_invoked() {
    let (done_tx, mut done_rx) = tokio::sync::mpsc::channel::<()>(1);
    let (client, _agent) = wired_pair(
        Arc::new(ExtNotifyAgent { done: done_tx }),
        Arc::new(NoopClient),
    );

    client
        .notify_extension(
            &Context::background(),
            "_vendor.test/notify",
            Some(&json!({"hello": "world"})),
        )
        .await
        .expect("NotifyExtension");

    tokio::time::timeout(WAIT, done_rx.recv())
        .await
        .expect("timeout waiting for notification handler")
        .expect("channel closed");
}

/// Go `TestExtensionMethods_AgentToClientRequest` (acp_test.go:1390).
#[tokio::test]
async fn extension_methods_agent_to_client_request() {
    let (_client, agent) = wired_pair(Arc::new(BareAgent), Arc::new(ExtClient));

    let resp = agent
        .call_extension(
            &Context::background(),
            "_vendor.test/echo",
            Some(&serde_json::to_value(ExtEchoParams { msg: "hi".into() }).unwrap()),
        )
        .await
        .expect("CallExtension");
    let parsed: ExtEchoResult = serde_json::from_value(resp).unwrap();
    assert_eq!(parsed.msg, "hi");
}

// --- Typed AgentSideConnection client calls (agent_gen.go:471-519) ---

/// Raw JSON-RPC peer standing in for the client (harness shape from
/// `connection_tests.rs`).
struct Peer {
    write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    lines: tokio::sync::mpsc::UnboundedReceiver<String>,
}

impl Peer {
    async fn send(&mut self, line: &str) {
        self.write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        let l = tokio::time::timeout(WAIT, self.lines.recv())
            .await
            .expect("timed out")
            .expect("closed");
        serde_json::from_str(&l).unwrap()
    }
}

fn raw_pair(agent: Arc<dyn Agent>) -> (AgentSideConnection, Peer) {
    let (ours, theirs) = duplex(1 << 20);
    let (r, w) = tokio::io::split(ours);
    let conn = AgentSideConnection::new(agent, w, r);
    let (tr, tw): (
        tokio::io::ReadHalf<tokio::io::DuplexStream>,
        tokio::io::WriteHalf<tokio::io::DuplexStream>,
    ) = tokio::io::split(theirs);
    let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut br = tokio::io::BufReader::new(tr).lines();
        while let Ok(Some(l)) = br.next_line().await {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    (conn, Peer { write: tw, lines })
}

fn jv<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap()
}

/// Run a typed request call, assert the emitted method, answer with
/// `result`, and assert the decoded response.
async fn request_round_trip<T: serde::de::DeserializeOwned + Send + 'static>(
    peer: &mut Peer,
    method: &str,
    result: Value,
    fut: impl std::future::Future<Output = Result<T, RequestError>> + Send + 'static,
) -> T {
    let handle = tokio::spawn(fut);
    let req = peer.next().await;
    assert_eq!(
        req["method"],
        json!(method),
        "unexpected method on the wire"
    );
    let id = req["id"].clone();
    peer.send(
        &serde_json::to_string(&json!({"jsonrpc": "2.0", "id": id, "result": result})).unwrap(),
    )
    .await;
    let out = tokio::time::timeout(WAIT, handle)
        .await
        .expect("typed call timed out")
        .unwrap();
    out.expect("typed call failed")
}

/// Run a typed notification call and assert the emitted notification line.
async fn notification_round_trip(
    peer: &mut Peer,
    method: &str,
    fut: impl std::future::Future<Output = Result<(), RequestError>> + Send + 'static,
) {
    let handle = tokio::spawn(fut);
    let req = peer.next().await;
    assert_eq!(
        req["method"],
        json!(method),
        "unexpected method on the wire"
    );
    assert!(req.get("id").is_none(), "notification must not carry an id");
    tokio::time::timeout(WAIT, handle)
        .await
        .expect("notification timed out")
        .unwrap()
        .expect("notification failed");
}

/// Every typed `AgentSideConnection` call emits the right method and the
/// response decodes (agent_gen.go:471-519); `call_extension` /
/// `notify_extension` are covered by the extension tests above.
#[tokio::test]
async fn typed_agent_calls_emit_expected_methods() {
    let (agent, mut peer) = raw_pair(Arc::new(BareAgent));
    let agent = Arc::new(agent);

    // --- elicitation/complete notification ---
    let a = agent.clone();
    notification_round_trip(&mut peer, CLIENT_METHOD_ELICITATION_COMPLETE, async move {
        a.unstable_complete_elicitation(
            &Context::background(),
            UnstableCompleteElicitationNotification::default(),
        )
        .await
    })
    .await;

    // --- elicitation/create request (union response) ---
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_ELICITATION_CREATE,
        jv(&UnstableCreateElicitationResponse::default()),
        async move {
            a.unstable_create_elicitation(
                &Context::background(),
                UnstableCreateElicitationRequest::default(),
            )
            .await
        },
    )
    .await;

    // --- fs ---
    let a = agent.clone();
    let read = request_round_trip(
        &mut peer,
        CLIENT_METHOD_FS_READ_TEXT_FILE,
        jv(&ReadTextFileResponse {
            content: "data".into(),
            ..Default::default()
        }),
        async move {
            a.read_text_file(
                &Context::background(),
                ReadTextFileRequest {
                    path: "/f".into(),
                    ..Default::default()
                },
            )
            .await
        },
    )
    .await;
    assert_eq!(read.content, "data");
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_FS_WRITE_TEXT_FILE,
        jv(&WriteTextFileResponse::default()),
        async move {
            a.write_text_file(&Context::background(), WriteTextFileRequest::default())
                .await
        },
    )
    .await;

    // --- mcp ---
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_MCP_CONNECT,
        jv(&UnstableConnectMcpResponse::default()),
        async move {
            a.unstable_connect_mcp(&Context::background(), UnstableConnectMcpRequest::default())
                .await
        },
    )
    .await;
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_MCP_DISCONNECT,
        jv(&UnstableDisconnectMcpResponse::default()),
        async move {
            a.unstable_disconnect_mcp(
                &Context::background(),
                UnstableDisconnectMcpRequest::default(),
            )
            .await
        },
    )
    .await;

    // --- permission ---
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_SESSION_REQUEST_PERMISSION,
        jv(&RequestPermissionResponse::default()),
        async move {
            a.request_permission(&Context::background(), RequestPermissionRequest::default())
                .await
        },
    )
    .await;

    // --- session/update notification ---
    let a = agent.clone();
    notification_round_trip(&mut peer, CLIENT_METHOD_SESSION_UPDATE, async move {
        a.session_update(
            &Context::background(),
            SessionNotification {
                session_id: "s-1".into(),
                update: update_agent_message_text("hi"),
                ..Default::default()
            },
        )
        .await
    })
    .await;

    // --- terminal ---
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_TERMINAL_CREATE,
        jv(&CreateTerminalResponse::default()),
        async move {
            a.create_terminal(&Context::background(), CreateTerminalRequest::default())
                .await
        },
    )
    .await;
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_TERMINAL_KILL,
        jv(&KillTerminalResponse::default()),
        async move {
            a.kill_terminal(&Context::background(), KillTerminalRequest::default())
                .await
        },
    )
    .await;
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_TERMINAL_OUTPUT,
        jv(&TerminalOutputResponse::default()),
        async move {
            a.terminal_output(&Context::background(), TerminalOutputRequest::default())
                .await
        },
    )
    .await;
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_TERMINAL_RELEASE,
        jv(&ReleaseTerminalResponse::default()),
        async move {
            a.release_terminal(&Context::background(), ReleaseTerminalRequest::default())
                .await
        },
    )
    .await;
    let a = agent.clone();
    request_round_trip(
        &mut peer,
        CLIENT_METHOD_TERMINAL_WAIT_FOR_EXIT,
        jv(&WaitForTerminalExitResponse::default()),
        async move {
            a.wait_for_terminal_exit(
                &Context::background(),
                WaitForTerminalExitRequest::default(),
            )
            .await
        },
    )
    .await;
}
