//! 1:1 port of docker-agent `pkg/embeddedchat/embeddedchat_test.go`
//! (25 funcs), `embeddedchat_defaults_test.go` (1 func, blocked on the
//! teamloader seam) and `mcp_apps_test.go` (1 func, blocked on the runtime
//! MCPApps seam).
//!
//! Wire-level mappings:
//! - Go `synctest.Test` (deterministic fake-clock scheduling) →
//!   `#[tokio::test(start_paused = true)]`; `synctest.Wait()` has no Rust
//!   counterpart, but every Go assertion behind it is on state set
//!   synchronously by `Close`/`Restart`, so direct asserts carry over.
//! - Go `fakeRuntime` (one buffered channel, closed in place) →
//!   [`FakeRuntime`]: a fresh unbounded channel per run plus a closed flag,
//!   so a run started after `close_events` gets a pre-closed stream exactly
//!   like Go's closed channel returned by `RunStream`.
//! - Go `t.Context()` / `context.WithCancel` → [`Context::background`] /
//!   `ctx.cancel.cancel()` (`Context::child` links cancellation like
//!   `context.WithCancel`).
//! - Go `t.TempDir()` → `tempfile::tempdir()`.
//! - Go `require.ErrorIs(err, ErrX)` → downcast to [`Error`].
//! - Go `require.Same` on sessions → `Arc::ptr_eq`; on events (values, not
//!   pointers, in Rust) → discriminant+payload match.

use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_core::Context;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::{
    ElicitationAction, Event as RuntimeEvent, ResumeRequest, ResumeType,
};
use ruagent_runtime::session::{Message, Session as RuntimeSession, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_runtime::testutil::FakeProvider;
use tokio::sync::mpsc;

use super::embeddedchat::{
    empty_for_test, for_test, new, translate_runtime_event, with_working_dir, AgentSource,
    Config, Error, Event, RuntimeRunner,
};

/// Go `agent_ctx`-style helper: `newAgentContext(name)` with a live clock.
fn agent_ctx(name: &str) -> AgentContext {
    AgentContext {
        agent_name: name.into(),
        timestamp: chrono::Utc::now(),
    }
}

/// Go `newCodeBuiltTeam`: assembles a minimal team in code, the way embedders
/// that avoid the YAML loader (and its full registries) do. Go `stubProvider`
/// satisfies the model validation; these tests never run a completion, so
/// `FakeProvider::failing` stands in (same id, same error text).
fn new_code_built_team() -> Team {
    let root = Agent::builder("root", "Be helpful.")
        .with_model(FakeProvider::failing(
            "test/stub-model",
            "stub provider cannot complete",
        ))
        .with_welcome_message("Hello from a code-built team.")
        .build();
    Team::new(vec![root])
}

/// Go `TestNewRequiresAgentSource`.
#[test]
fn new_requires_agent_source() {
    let result = new(&Context::background(), Config::default());
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(
            err.downcast_ref::<Error>(),
            Some(Error::AgentSourceRequired)
        ),
        "{err:#}"
    );
}

/// Go `TestNewRequiresRegistriesForAgentSource`.
#[test]
fn new_requires_registries_for_agent_source() {
    let cfg = Config {
        agent_source: Some(AgentSource::bytes_source("agent.yaml", b"agents:".to_vec())),
        ..Config::default()
    };
    let result = new(&Context::background(), cfg);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<Error>(), Some(Error::RegistriesRequired)),
        "{err:#}"
    );
}

/// Go `TestNewFromCodeBuiltTeam`.
#[test]
fn new_from_code_built_team() {
    let s = new(
        &Context::background(),
        Config {
            team: Some(Arc::new(new_code_built_team())),
            ..Config::default()
        },
    )
    .expect("code-built team must load");
    assert_eq!(s.welcome_message(), "Hello from a code-built team.");
    assert!(s.runtime().is_some(), "Runtime() must be non-nil");
    assert!(s.conversation().is_some(), "Conversation() must be non-nil");
    s.close().unwrap();
}

/// Go `TestConversationsCarryWorkspaceProvenance`.
#[test]
fn conversations_carry_workspace_provenance() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().display().to_string();

    let mut runtime_config = RuntimeConfig::default();
    runtime_config.config.working_dir = root_path.clone();
    let s = new(
        &Context::background(),
        Config {
            team: Some(Arc::new(new_code_built_team())),
            runtime_config: Some(runtime_config),
            ..Config::default()
        },
    )
    .expect("must load");

    assert_eq!(
        s.conversation().unwrap().read().unwrap().working_dir,
        root_path
    );

    s.restart().unwrap();
    assert_eq!(
        s.conversation().unwrap().read().unwrap().working_dir,
        root_path,
        "restarted conversations must keep the workspace root"
    );
    s.close().unwrap();
}

/// Go `TestSessionOptionsOverrideCapturedWorkingDir`.
#[test]
fn session_options_override_captured_working_dir() {
    let configured = tempfile::tempdir().unwrap();
    let override_dir = tempfile::tempdir().unwrap();

    let mut runtime_config = RuntimeConfig::default();
    runtime_config.config.working_dir = configured.path().display().to_string();
    let s = new(
        &Context::background(),
        Config {
            team: Some(Arc::new(new_code_built_team())),
            runtime_config: Some(runtime_config),
            session_options: vec![with_working_dir(
                override_dir.path().display().to_string(),
            )],
            ..Config::default()
        },
    )
    .expect("must load");

    assert_eq!(
        s.conversation().unwrap().read().unwrap().working_dir,
        override_dir.path().display().to_string()
    );
    s.close().unwrap();
}

/// Go `TestNonLocalSkipsWorkspaceCapture`.
#[test]
fn non_local_skips_workspace_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let mut runtime_config = RuntimeConfig::default();
    runtime_config.config.working_dir = tmp.path().display().to_string();

    let s = new(
        &Context::background(),
        Config {
            team: Some(Arc::new(new_code_built_team())),
            non_local: true,
            runtime_config: Some(runtime_config),
            ..Config::default()
        },
    )
    .expect("must load");

    assert_eq!(s.conversation().unwrap().read().unwrap().working_dir, "");

    s.restart().unwrap();
    assert_eq!(s.conversation().unwrap().read().unwrap().working_dir, "");
    s.close().unwrap();
}

/// Go `TestNonLocalKeepsSessionOptionsWorkingDir`.
#[test]
fn non_local_keeps_session_options_working_dir() {
    let override_dir = tempfile::tempdir().unwrap();

    let s = new(
        &Context::background(),
        Config {
            team: Some(Arc::new(new_code_built_team())),
            non_local: true,
            session_options: vec![with_working_dir(
                override_dir.path().display().to_string(),
            )],
            ..Config::default()
        },
    )
    .expect("must load");

    assert_eq!(
        s.conversation().unwrap().read().unwrap().working_dir,
        override_dir.path().display().to_string()
    );
    s.close().unwrap();
}

/// Go `TestInitialSessionResumesConversation`.
#[test]
fn initial_session_resumes_conversation() {
    let restored: SharedSession = Arc::new(RwLock::new(RuntimeSession::new()));
    restored.write().unwrap().add_message(Message::user("earlier prompt"));

    let s = new(
        &Context::background(),
        Config {
            team: Some(Arc::new(new_code_built_team())),
            initial_session: Some(restored.clone()),
            ..Config::default()
        },
    )
    .expect("must load");

    assert!(
        Arc::ptr_eq(&restored, &s.conversation().unwrap()),
        "the first conversation must be the restored one"
    );

    s.restart().unwrap();
    assert!(
        !Arc::ptr_eq(&restored, &s.conversation().unwrap()),
        "Restart must start a fresh conversation"
    );
    s.close().unwrap();
}

/// Go `TestTranslateRuntimeEvent`.
#[test]
fn test_translate_runtime_event() {
    let call = ToolCall {
        id: "call-1".into(),
        function: FunctionCall {
            name: "tool".into(),
            ..FunctionCall::default()
        },
        ..ToolCall::default()
    };
    let def = Tool {
        name: "tool".into(),
        ..Tool::default()
    };

    let (event, ok) = translate_runtime_event(&RuntimeEvent::AgentChoice {
        ctx: agent_ctx("agent"),
        content: "hello".into(),
        session_id: "session".into(),
        message_id: String::new(),
    });
    assert!(ok);
    assert_eq!(event.text, "hello");

    let (event, ok) = translate_runtime_event(&RuntimeEvent::ToolCall {
        ctx: agent_ctx("agent"),
        tool_call: call.clone(),
        tool_definition: def.clone(),
    });
    assert!(ok);
    let tool = event.tool.expect("tool activity");
    assert_eq!(tool.call, call);
    // Go compares `def` reflectively; Rust `Tool` has no PartialEq (it owns a
    // handler trait object), so the identifying fields carry the assertion.
    assert_eq!(tool.def.name, def.name);
    assert!(!tool.finished);

    let (event, ok) = translate_runtime_event(&RuntimeEvent::ToolCallResponse {
        ctx: agent_ctx("agent"),
        tool_call_id: "call-1".into(),
        tool_definition: def,
        response: "boom".into(),
        result: Some(ToolCallResult::error("boom")),
    });
    assert!(ok);
    let tool = event.tool.expect("tool activity");
    assert_eq!(tool.call.id, "call-1");
    assert!(tool.finished);
    assert!(tool.is_error);

    let (_, ok) = translate_runtime_event(&RuntimeEvent::AgentChoice {
        ctx: agent_ctx("agent"),
        content: String::new(),
        session_id: "session".into(),
        message_id: String::new(),
    });
    assert!(!ok);
}

/// Go `elicitationAnswer`.
#[derive(Debug, Clone, PartialEq)]
struct ElicitationAnswer {
    action: ElicitationAction,
    /// Go's `Content map[string]any` is nil-able; `None` mirrors Go's nil.
    content: Option<serde_json::Map<String, serde_json::Value>>,
    id: String,
}

struct FakeState {
    /// The live run's sender; `None` once `close_events` ran (Go's
    /// `close(rt.events)`).
    tx: Option<mpsc::UnboundedSender<RuntimeEvent>>,
    run_ctxs: Vec<Context>,
    resumes: Vec<ResumeRequest>,
    elicitations: Vec<ElicitationAnswer>,
    elicitation_err: Option<&'static str>,
    /// Go `fakeRuntime.closed` (set by `Close`, distinct from closing the
    /// event channel).
    runtime_closed: bool,
}

/// Go `fakeRuntime`: records run contexts, resumes, elicitation answers and
/// close; emits events through the stored sender.
struct FakeRuntime {
    state: Mutex<FakeState>,
}

impl FakeRuntime {
    fn new() -> Self {
        let (tx, _rx) = mpsc::unbounded_channel();
        Self {
            state: Mutex::new(FakeState {
                tx: Some(tx),
                run_ctxs: Vec::new(),
                resumes: Vec::new(),
                elicitations: Vec::new(),
                elicitation_err: None,
                runtime_closed: false,
            }),
        }
    }

    /// Go `rt.events <- ev`.
    fn emit(&self, ev: RuntimeEvent) {
        let st = self.state.lock().unwrap();
        let tx = st.tx.as_ref().expect("event channel closed");
        tx.send(ev).expect("receiver gone");
    }

    /// Go `close(rt.events)`: live and future runs see a closed stream.
    fn close_events(&self) {
        self.state.lock().unwrap().tx = None;
    }

    fn run_ctxs(&self) -> Vec<Context> {
        self.state.lock().unwrap().run_ctxs.clone()
    }
    fn resumes(&self) -> Vec<ResumeRequest> {
        self.state.lock().unwrap().resumes.clone()
    }
    fn elicitations(&self) -> Vec<ElicitationAnswer> {
        self.state.lock().unwrap().elicitations.clone()
    }
    fn is_closed(&self) -> bool {
        self.state.lock().unwrap().runtime_closed
    }
    fn set_elicitation_err(&self, err: &'static str) {
        self.state.lock().unwrap().elicitation_err = Some(err);
    }
}

impl RuntimeRunner for FakeRuntime {
    fn run_stream(
        &self,
        ctx: &Context,
        _sess: SharedSession,
    ) -> mpsc::UnboundedReceiver<RuntimeEvent> {
        let mut st = self.state.lock().unwrap();
        st.run_ctxs.push(ctx.clone());
        if st.tx.is_none() {
            // Go: `RunStream` on the closed channel returns it; recv fails
            // immediately.
            let (_tx, rx) = mpsc::unbounded_channel();
            rx
        } else {
            let (tx, rx) = mpsc::unbounded_channel();
            st.tx = Some(tx);
            rx
        }
    }

    fn resume(&self, _ctx: &Context, req: ResumeRequest) {
        self.state.lock().unwrap().resumes.push(req);
    }

    fn resume_elicitation(
        &self,
        _ctx: &Context,
        action: ElicitationAction,
        content: Option<serde_json::Map<String, serde_json::Value>>,
        elicitation_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let id = elicitation_id.unwrap_or_default().to_string();
        self.state.lock().unwrap().elicitations.push(ElicitationAnswer {
            action,
            content,
            id,
        });
        match self.state.lock().unwrap().elicitation_err {
            Some(msg) => Err(anyhow::anyhow!(msg)),
            None => Ok(()),
        }
    }

    fn close(&self) -> anyhow::Result<()> {
        self.state.lock().unwrap().runtime_closed = true;
        Ok(())
    }
}

/// Go `newElicitation(id)`. The Rust event carries the agent name in its
/// flattened `AgentContext` and has no session-id/meta fields (runtime-crate
/// port choice); everything the wrapper reads is preserved.
fn new_elicitation(id: &str) -> RuntimeEvent {
    RuntimeEvent::ElicitationRequest {
        ctx: agent_ctx("agent"),
        message: "authorize".into(),
        mode: "url".into(),
        schema: None,
        url: "https://example.com".into(),
        elicitation_id: id.into(),
        server_elicitation_id: String::new(),
    }
}

/// Go `receiveEvent`.
async fn receive_event(rx: &mut mpsc::Receiver<Event>) -> Event {
    tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("timed out waiting for embedded chat event")
        .expect("embedded chat channel closed before an event arrived")
}

/// Go `assertClosed`.
async fn assert_closed(rx: &mut mpsc::Receiver<Event>) {
    match tokio::time::timeout(Duration::from_secs(1), rx.recv()).await {
        Ok(Some(event)) => panic!("unexpected event: {event:?}"),
        Ok(None) => {}
        Err(_) => panic!("timed out waiting for embedded chat stream to close"),
    }
}

/// Go `TestSessionSendStreamsEventsAndDone` (synctest).
#[tokio::test(start_paused = true)]
async fn session_send_streams_events_and_done() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let mut out = s.send(&Context::background(), "hi").unwrap();
    assert_eq!(s.conversation().unwrap().read().unwrap().messages.len(), 1);

    let session_id = s.conversation().unwrap().read().unwrap().id.clone();
    rt.emit(RuntimeEvent::AgentChoice {
        ctx: agent_ctx("agent"),
        content: "hello".into(),
        session_id,
        message_id: String::new(),
    });
    assert_eq!(receive_event(&mut out).await.text, "hello");

    rt.close_events();
    assert!(receive_event(&mut out).await.done);
    assert_closed(&mut out).await;
}

/// Go `TestSessionSendSurfacesConfirmationAndConfirmResumesRuntime`
/// (synctest).
#[tokio::test(start_paused = true)]
async fn session_send_surfaces_confirmation_and_confirm_resumes_runtime() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let mut out = s.send(&Context::background(), "use tool").unwrap();

    let call = ToolCall {
        id: "call-1".into(),
        function: FunctionCall {
            name: "write_file".into(),
            ..FunctionCall::default()
        },
        ..ToolCall::default()
    };
    let def = Tool {
        name: "write_file".into(),
        ..Tool::default()
    };
    rt.emit(RuntimeEvent::ToolCallConfirmation {
        ctx: agent_ctx("agent"),
        tool_call: call.clone(),
        tool_definition: def,
        metadata: Default::default(),
    });

    let event = receive_event(&mut out).await;
    let tool = event.tool.expect("tool activity");
    assert!(tool.needs_confirmation);
    assert_eq!(tool.call, call);

    s.confirm(&Context::background(), ResumeRequest::approve_tool("write_file(*)"))
        .unwrap();
    let resumes = rt.resumes();
    assert_eq!(resumes.len(), 1);
    assert_eq!(resumes[0].kind, ResumeType::ApproveTool);
    assert_eq!(resumes[0].tool_name, "write_file(*)");

    rt.close_events();
}

/// Go `TestSessionSendHandlesRuntimeErrorWithoutDone` (synctest).
#[tokio::test(start_paused = true)]
async fn session_send_handles_runtime_error_without_done() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let mut out = s.send(&Context::background(), "hi").unwrap();
    rt.emit(RuntimeEvent::Error {
        session_id: String::new(),
        error: "boom".into(),
        code: String::new(),
    });

    let event = receive_event(&mut out).await;
    assert_eq!(event.err.as_ref().unwrap().to_string(), "boom");

    let session_id = s.conversation().unwrap().read().unwrap().id.clone();
    rt.emit(RuntimeEvent::AgentChoice {
        ctx: agent_ctx("agent"),
        content: "ignored".into(),
        session_id,
        message_id: String::new(),
    });
    rt.close_events();
    assert_closed(&mut out).await;
}

/// Go `TestSessionSendDeclinesElicitationAndRejectsMaxIterations` (synctest).
#[tokio::test(start_paused = true)]
async fn session_send_declines_elicitation_and_rejects_max_iterations() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let mut out = s.send(&Context::background(), "hi").unwrap();
    rt.emit(new_elicitation("id"));
    rt.emit(RuntimeEvent::MaxIterationsReached { max_iterations: 3 });
    rt.close_events();

    assert!(receive_event(&mut out).await.done);
    assert_eq!(
        rt.elicitations(),
        vec![ElicitationAnswer {
            action: ElicitationAction::Decline,
            content: None,
            id: "id".into(),
        }]
    );
    let resumes = rt.resumes();
    assert_eq!(resumes.len(), 1);
    assert_eq!(resumes[0].kind, ResumeType::Reject);
}

/// Go `TestSessionForwardsElicitationAndRespondResumesRuntime` (synctest).
#[tokio::test(start_paused = true)]
async fn session_forwards_elicitation_and_respond_resumes_runtime() {
    let rt = Arc::new(FakeRuntime::new());
    let mut s = for_test(rt.clone());
    s.forward_elicitation = true;

    let mut out = s.send(&Context::background(), "authorize").unwrap();
    rt.emit(new_elicitation("id-1"));

    let event = receive_event(&mut out).await;
    assert!(
        matches!(
            &event.elicitation,
            Some(RuntimeEvent::ElicitationRequest { elicitation_id, .. })
                if elicitation_id == "id-1"
        ),
        "{:?}",
        event.elicitation
    );
    // Go `require.Same(t, event.Elicitation, event.RuntimeEvent)`: both slots
    // carry the same event; Rust clones values, so compare the payload.
    assert!(
        matches!(
            &event.runtime_event,
            Some(RuntimeEvent::ElicitationRequest { elicitation_id, .. })
                if elicitation_id == "id-1"
        ),
        "{:?}",
        event.runtime_event
    );
    assert!(
        rt.elicitations().is_empty(),
        "forwarded requests must not be auto-declined"
    );

    let content: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(r#"{"token": "secret"}"#).unwrap();
    s.respond_to_elicitation(
        &Context::background(),
        ElicitationAction::Accept,
        Some(content.clone()),
        "id-1",
    )
    .unwrap();
    assert_eq!(
        rt.elicitations(),
        vec![ElicitationAnswer {
            action: ElicitationAction::Accept,
            content: Some(content),
            id: "id-1".into(),
        }]
    );

    rt.close_events();
    assert!(receive_event(&mut out).await.done);
}

/// Go `TestRespondToElicitationSurfacesRuntimeError`.
#[test]
fn respond_to_elicitation_surfaces_runtime_error() {
    let rt = Arc::new(FakeRuntime::new());
    rt.set_elicitation_err("no such elicitation");
    let s = for_test(rt);

    let err = s
        .respond_to_elicitation(
            &Context::background(),
            ElicitationAction::Decline,
            None,
            "stale",
        )
        .unwrap_err();
    assert_eq!(err.to_string(), "no such elicitation");
}

/// Go `TestRespondToElicitationRequiresRuntime`.
#[test]
fn respond_to_elicitation_requires_runtime() {
    let s = empty_for_test();
    let err = s
        .respond_to_elicitation(
            &Context::background(),
            ElicitationAction::Decline,
            None,
            "id",
        )
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<Error>(), Some(Error::NotInitialized)),
        "{err:#}"
    );
}

/// Go `TestSessionDeclinesForwardedElicitationAfterError` (synctest).
#[tokio::test(start_paused = true)]
async fn session_declines_forwarded_elicitation_after_error() {
    let rt = Arc::new(FakeRuntime::new());
    let mut s = for_test(rt.clone());
    s.forward_elicitation = true;

    let mut out = s.send(&Context::background(), "hi").unwrap();
    rt.emit(RuntimeEvent::Error {
        session_id: String::new(),
        error: "boom".into(),
        code: String::new(),
    });
    assert_eq!(
        receive_event(&mut out).await.err.unwrap().to_string(),
        "boom"
    );

    rt.emit(new_elicitation("id-2"));
    rt.close_events();
    assert_closed(&mut out).await;
    assert_eq!(
        rt.elicitations(),
        vec![ElicitationAnswer {
            action: ElicitationAction::Decline,
            content: None,
            id: "id-2".into(),
        }]
    );
}

/// Go `TestSessionDoesNotForwardElicitationAfterCancel` (synctest).
#[tokio::test(start_paused = true)]
async fn session_does_not_forward_elicitation_after_cancel() {
    let rt = Arc::new(FakeRuntime::new());
    let mut s = for_test(rt.clone());
    s.forward_elicitation = true;

    // Go `context.WithCancel(t.Context())`; `Context::child` links the run
    // scope's cancellation to the parent's.
    let ctx = Context::background();
    let mut out = s.send(&ctx, "hi").unwrap();
    ctx.cancel.cancel();

    // The runtime unblocks its own wait on the cancelled run context; the
    // wrapper must neither deliver the request nor hang on it.
    rt.emit(new_elicitation("id-3"));
    rt.close_events();
    assert_closed(&mut out).await;
}

/// Go `TestSessionForwardAllEventsDeliversUnprojectedEvents` (synctest).
#[tokio::test(start_paused = true)]
async fn session_forward_all_events_delivers_unprojected_events() {
    let rt = Arc::new(FakeRuntime::new());
    let mut s = for_test(rt.clone());
    s.forward_all_events = true;

    let mut out = s.send(&Context::background(), "hi").unwrap();

    let session_id = s.conversation().unwrap().read().unwrap().id.clone();
    rt.emit(RuntimeEvent::AgentChoiceReasoning {
        ctx: agent_ctx("agent"),
        content: "thinking".into(),
        session_id: session_id.clone(),
        message_id: String::new(),
    });
    rt.emit(RuntimeEvent::AgentChoice {
        ctx: agent_ctx("agent"),
        content: "hello".into(),
        session_id,
        message_id: String::new(),
    });
    rt.close_events();

    let event = receive_event(&mut out).await;
    assert!(
        matches!(
            &event.runtime_event,
            Some(RuntimeEvent::AgentChoiceReasoning { content, .. })
                if content == "thinking"
        ),
        "raw events carry only RuntimeEvent: {event:?}"
    );
    assert_eq!(event.text, "");
    assert!(event.tool.is_none());
    assert!(event.err.is_none());
    assert!(!event.done);

    assert_eq!(
        receive_event(&mut out).await.text,
        "hello",
        "projected events keep their compact form"
    );
    assert!(receive_event(&mut out).await.done);
}

/// Go `TestSessionDropsUnprojectedEventsByDefault` (synctest).
#[tokio::test(start_paused = true)]
async fn session_drops_unprojected_events_by_default() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let mut out = s.send(&Context::background(), "hi").unwrap();
    let session_id = s.conversation().unwrap().read().unwrap().id.clone();
    rt.emit(RuntimeEvent::AgentChoiceReasoning {
        ctx: agent_ctx("agent"),
        content: "thinking".into(),
        session_id,
        message_id: String::new(),
    });
    rt.close_events();

    assert!(receive_event(&mut out).await.done);
}

/// Go `TestSessionSendRejectsConcurrentRun` (synctest).
#[tokio::test(start_paused = true)]
async fn session_send_rejects_concurrent_run() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let ctx = Context::background();
    let _first = s.send(&ctx, "first").unwrap();

    let result = s.send(&Context::background(), "second");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<Error>(), Some(Error::RunActive)),
        "{err:#}"
    );

    ctx.cancel.cancel();
    rt.close_events();
}

/// Go `TestSessionRejectsOperationsAfterClose`.
#[test]
fn session_rejects_operations_after_close() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    s.close().unwrap();

    let result = s.send(&Context::background(), "hi");
    assert!(result.is_err());
    assert!(
        matches!(
            result.unwrap_err().downcast_ref::<Error>(),
            Some(Error::Closed)
        ),
        "send after close"
    );

    let err = s.restart().unwrap_err();
    assert!(
        matches!(err.downcast_ref::<Error>(), Some(Error::Closed)),
        "restart after close"
    );

    let err = s
        .confirm(&Context::background(), ResumeRequest::approve())
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<Error>(), Some(Error::Closed)),
        "confirm after close"
    );

    let err = s
        .respond_to_elicitation(
            &Context::background(),
            ElicitationAction::Decline,
            None,
            "id",
        )
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<Error>(), Some(Error::Closed)),
        "respond after close"
    );

    assert!(rt.elicitations().is_empty());

    rt.close_events();
}

/// Go `TestSessionCloseCancelsActiveRunAndClosesRuntime` (synctest).
#[tokio::test(start_paused = true)]
async fn session_close_cancels_active_run_and_closes_runtime() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let _out = s.send(&Context::background(), "hi").unwrap();
    assert_eq!(rt.run_ctxs().len(), 1);

    s.close().unwrap();
    assert!(rt.is_closed());
    // Go `synctest.Wait()` then `rt.runCtxs[0].Err() == context.Canceled`;
    // the cancel fires synchronously inside Close, so the linked token is
    // already cancelled (Go's Wait only parks the forwarder goroutine, which
    // is blocked on the channel here too).
    assert!(rt.run_ctxs()[0].is_cancelled());

    rt.close_events();
}

/// Go `TestSessionRestartKeepsRunActiveUntilRuntimeStops` (synctest).
#[tokio::test(start_paused = true)]
async fn session_restart_keeps_run_active_until_runtime_stops() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let mut out = s.send(&Context::background(), "first").unwrap();
    s.restart().unwrap();

    let result = s.send(&Context::background(), "second");
    assert!(result.is_err());
    assert!(
        matches!(
            result.unwrap_err().downcast_ref::<Error>(),
            Some(Error::RunActive)
        ),
        "restart must keep the run active until the runtime stops"
    );

    rt.close_events();
    assert_closed(&mut out).await;

    let mut next = s.send(&Context::background(), "second").unwrap();
    assert!(receive_event(&mut next).await.done);
}

/// Go `TestSessionRestartCancelsRunAndReplacesConversation` (synctest).
#[tokio::test(start_paused = true)]
async fn session_restart_cancels_run_and_replaces_conversation() {
    let rt = Arc::new(FakeRuntime::new());
    let s = for_test(rt.clone());

    let _out = s.send(&Context::background(), "hi").unwrap();
    let old_session = s.conversation().unwrap();

    s.restart().unwrap();
    let new_session = s.conversation().unwrap();
    assert!(
        !Arc::ptr_eq(&old_session, &new_session),
        "Restart must replace the conversation"
    );
    assert!(new_session.read().unwrap().messages.is_empty());
    assert!(rt.run_ctxs()[0].is_cancelled());

    rt.close_events();
}

// ---------------------------------------------------------------------------
// Blocked tests (seam rows in docs/port/serve-embeddedchat.md).
// ---------------------------------------------------------------------------

/// Go `TestNewLoadsAgentAndWelcomeMessage`
/// (`embeddedchat_defaults_test.go`).
///
/// BLOCKED: needs `defaults.Opts()`'s full registries (sqlite-backed
/// toolsets) and teamloader `LoadWithConfig`, neither ported yet. The Rust
/// `new` path returns the pending "teamloader LoadWithConfig is not ported
/// yet" error for this input; the Go test loads an agent YAML bytes source
/// and asserts the welcome message + non-nil runtime/conversation.
#[test]
#[ignore = "teamloader LoadWithConfig + defaults.Opts() registries not ported"]
fn new_loads_agent_and_welcome_message() {}

/// Go `TestMCPApps` (`mcp_apps_test.go`).
///
/// BLOCKED: the Rust runtime has no MCPApps surface (no `ReadMCPApp` /
/// `CallMCPAppTool` / `ForgetMCPApps`, no MCPApp events from a real run), and
/// `Config::mcp_apps` returns a pending error until it lands. The Go test
/// drives a streamable-HTTP MCP board server through app events, confirmations
/// and `CallMCPAppTool`.
#[test]
#[ignore = "runtime MCPApps surface not ported"]
fn mcp_apps() {}
