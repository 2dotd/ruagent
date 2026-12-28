//! Wire-level tests for the client side of acp-go-sdk v0.13.5:
//! - every typed `ClientSideConnection` agent call (client_gen.go:207-311)
//!   is exercised against a raw JSON-RPC peer, asserting the emitted method
//!   name and (for requests) a successful round trip;
//! - `Prompt`'s cancel compensation: on error with an already cancelled ctx
//!   the client fires a best-effort `session/cancel` on a background context
//!   (Go client_gen.go `Prompt`).

use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{
    duplex, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf,
};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::sdk::helpers::*;

const WAIT: Duration = Duration::from_secs(2);

/// Raw JSON-RPC peer (same harness shape as `connection_tests.rs`).
struct Peer {
    write: WriteHalf<DuplexStream>,
    lines: UnboundedReceiver<String>,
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

fn raw_pair(client: Arc<dyn Client>) -> (ClientSideConnection, Peer) {
    let (ours, theirs) = duplex(1 << 20);
    let (r, w) = tokio::io::split(ours);
    let conn = ClientSideConnection::new(client, w, r);
    let (tr, tw): (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) = tokio::io::split(theirs);
    let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut br = BufReader::new(tr).lines();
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

/// Unused stub: the agent side of the wire sweep is the raw peer. Zero-value
/// responses mirror Go `clientFuncs{}` with nil funcs.
struct WireClient;

#[async_trait]
impl Client for WireClient {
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

/// Every typed `ClientSideConnection` call emits the right method and the
/// response decodes (client_gen.go:207-311).
#[tokio::test]
async fn typed_client_calls_emit_expected_methods() {
    let (client, mut peer) = raw_pair(Arc::new(WireClient));
    let client = Arc::new(client);

    // --- authenticate ---
    let c = client.clone();
    request_round_trip::<AuthenticateResponse>(
        &mut peer,
        AGENT_METHOD_AUTHENTICATE,
        jv(&AuthenticateResponse::default()),
        async move {
            c.authenticate(
                &Context::background(),
                AuthenticateRequest {
                    method_id: "m".into(),
                    ..Default::default()
                },
            )
            .await
        },
    )
    .await;

    // --- document lifecycle notifications ---
    let c = client.clone();
    notification_round_trip(&mut peer, AGENT_METHOD_DOCUMENT_DID_CHANGE, async move {
        c.unstable_did_change_document(
            &Context::background(),
            UnstableDidChangeDocumentNotification::default(),
        )
        .await
    })
    .await;
    let c = client.clone();
    notification_round_trip(&mut peer, AGENT_METHOD_DOCUMENT_DID_CLOSE, async move {
        c.unstable_did_close_document(
            &Context::background(),
            UnstableDidCloseDocumentNotification::default(),
        )
        .await
    })
    .await;
    let c = client.clone();
    notification_round_trip(&mut peer, AGENT_METHOD_DOCUMENT_DID_FOCUS, async move {
        c.unstable_did_focus_document(
            &Context::background(),
            UnstableDidFocusDocumentNotification::default(),
        )
        .await
    })
    .await;
    let c = client.clone();
    notification_round_trip(&mut peer, AGENT_METHOD_DOCUMENT_DID_OPEN, async move {
        c.unstable_did_open_document(
            &Context::background(),
            UnstableDidOpenDocumentNotification::default(),
        )
        .await
    })
    .await;
    let c = client.clone();
    notification_round_trip(&mut peer, AGENT_METHOD_DOCUMENT_DID_SAVE, async move {
        c.unstable_did_save_document(
            &Context::background(),
            UnstableDidSaveDocumentNotification::default(),
        )
        .await
    })
    .await;

    // --- initialize ---
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_INITIALIZE,
        jv(&InitializeResponse {
            protocol_version: PROTOCOL_VERSION_NUMBER,
            ..Default::default()
        }),
        async move {
            c.initialize(
                &Context::background(),
                InitializeRequest {
                    protocol_version: PROTOCOL_VERSION_NUMBER,
                    ..Default::default()
                },
            )
            .await
        },
    )
    .await;

    // --- logout ---
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_LOGOUT,
        jv(&LogoutResponse::default()),
        async move {
            c.logout(&Context::background(), LogoutRequest::default())
                .await
        },
    )
    .await;

    // --- NES methods ---
    let c = client.clone();
    notification_round_trip(&mut peer, AGENT_METHOD_NES_ACCEPT, async move {
        c.unstable_accept_nes(
            &Context::background(),
            UnstableAcceptNesNotification::default(),
        )
        .await
    })
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_NES_CLOSE,
        jv(&UnstableCloseNesResponse::default()),
        async move {
            c.unstable_close_nes(&Context::background(), UnstableCloseNesRequest::default())
                .await
        },
    )
    .await;
    let c = client.clone();
    notification_round_trip(&mut peer, AGENT_METHOD_NES_REJECT, async move {
        c.unstable_reject_nes(
            &Context::background(),
            UnstableRejectNesNotification::default(),
        )
        .await
    })
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_NES_START,
        jv(&UnstableStartNesResponse::default()),
        async move {
            c.unstable_start_nes(&Context::background(), UnstableStartNesRequest::default())
                .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_NES_SUGGEST,
        jv(&UnstableSuggestNesResponse::default()),
        async move {
            c.unstable_suggest_nes(&Context::background(), UnstableSuggestNesRequest::default())
                .await
        },
    )
    .await;

    // --- providers ---
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_PROVIDERS_DISABLE,
        jv(&UnstableDisableProviderResponse::default()),
        async move {
            c.unstable_disable_provider(
                &Context::background(),
                UnstableDisableProviderRequest::default(),
            )
            .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_PROVIDERS_LIST,
        jv(&UnstableListProvidersResponse::default()),
        async move {
            c.unstable_list_providers(
                &Context::background(),
                UnstableListProvidersRequest::default(),
            )
            .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_PROVIDERS_SET,
        jv(&UnstableSetProviderResponse::default()),
        async move {
            c.unstable_set_provider(
                &Context::background(),
                UnstableSetProviderRequest::default(),
            )
            .await
        },
    )
    .await;

    // --- session/cancel notification ---
    let c = client.clone();
    notification_round_trip(&mut peer, AGENT_METHOD_SESSION_CANCEL, async move {
        c.cancel(
            &Context::background(),
            CancelNotification {
                session_id: "s-1".into(),
                ..Default::default()
            },
        )
        .await
    })
    .await;

    // --- session lifecycle ---
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_CLOSE,
        jv(&CloseSessionResponse::default()),
        async move {
            c.close_session(&Context::background(), CloseSessionRequest::default())
                .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_DELETE,
        jv(&UnstableDeleteSessionResponse::default()),
        async move {
            c.unstable_delete_session(
                &Context::background(),
                UnstableDeleteSessionRequest::default(),
            )
            .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_FORK,
        jv(&UnstableForkSessionResponse {
            session_id: "forked".into(),
            ..Default::default()
        }),
        async move {
            c.unstable_fork_session(
                &Context::background(),
                UnstableForkSessionRequest::default(),
            )
            .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_LIST,
        jv(&ListSessionsResponse::default()),
        async move {
            c.list_sessions(&Context::background(), ListSessionsRequest::default())
                .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_LOAD,
        jv(&LoadSessionResponse::default()),
        async move {
            c.load_session(&Context::background(), LoadSessionRequest::default())
                .await
        },
    )
    .await;
    let c = client.clone();
    let new = request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_NEW,
        jv(&NewSessionResponse {
            session_id: "s-1".into(),
            ..Default::default()
        }),
        async move {
            c.new_session(&Context::background(), NewSessionRequest::default())
                .await
        },
    )
    .await;
    assert_eq!(new.session_id, "s-1");

    // --- prompt ---
    let c = client.clone();
    let resp = request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_PROMPT,
        jv(&PromptResponse {
            stop_reason: StopReason::end_turn(),
            ..Default::default()
        }),
        async move {
            c.prompt(
                &Context::background(),
                PromptRequest {
                    session_id: "s-1".into(),
                    prompt: Some(vec![text_block("hello")]),
                    ..Default::default()
                },
            )
            .await
        },
    )
    .await;
    assert_eq!(resp.stop_reason, StopReason::end_turn());

    // --- resume / config option / mode ---
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_RESUME,
        jv(&ResumeSessionResponse::default()),
        async move {
            c.resume_session(&Context::background(), ResumeSessionRequest::default())
                .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_SET_CONFIG_OPTION,
        jv(&SetSessionConfigOptionResponse::default()),
        async move {
            c.set_session_config_option(
                &Context::background(),
                SetSessionConfigOptionRequest::default(),
            )
            .await
        },
    )
    .await;
    let c = client.clone();
    request_round_trip(
        &mut peer,
        AGENT_METHOD_SESSION_SET_MODE,
        jv(&SetSessionModeResponse::default()),
        async move {
            c.set_session_mode(&Context::background(), SetSessionModeRequest::default())
                .await
        },
    )
    .await;
}

/// Go client_gen.go `Prompt`: on error with an already cancelled ctx, fire a
/// best-effort `session/cancel` on a background context.
#[tokio::test]
async fn prompt_cancel_on_cancelled_ctx_sends_session_cancel() {
    let (client, mut peer) = raw_pair(Arc::new(WireClient));
    let client = Arc::new(client);

    let turn_ctx = Context::background().child();
    let cancel = turn_ctx.cancel.clone();
    let c = client.clone();
    let handle = tokio::spawn(async move {
        c.prompt(
            &turn_ctx,
            PromptRequest {
                session_id: "s-9".into(),
                ..Default::default()
            },
        )
        .await
    });

    // The prompt request goes out; the peer never answers.
    let req = peer.next().await;
    assert_eq!(req["method"], json!(AGENT_METHOD_SESSION_PROMPT));
    assert_eq!(req["params"]["sessionId"], json!("s-9"));

    cancel.cancel();

    // Compensation: session/cancel on a background context, no id, best effort.
    let note = peer.next().await;
    assert_eq!(note["method"], json!(AGENT_METHOD_SESSION_CANCEL));
    assert_eq!(note["params"]["sessionId"], json!("s-9"));
    assert!(note.get("id").is_none());

    let err = tokio::time::timeout(WAIT, handle)
        .await
        .expect("prompt timed out")
        .unwrap();
    assert!(err.is_err(), "cancelled prompt must surface an error");
}
