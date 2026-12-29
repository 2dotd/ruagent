//! Port of `pkg/ahphost/chats/host_test.go`: the fake agent, the chat
//! mirror, and the host-level tests.

use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::Instant,
};

use async_trait::async_trait;
use futures::future::BoxFuture;
use ruagent_core::tools::{FunctionCall, Tool, ToolAnnotations, ToolCall, ToolCallResult};
use ruagent_core::Context;
use ruagent_runtime::runtime::{ElicitationAction, Event, QueuedMessage, ResumeRequest};
use ruagent_runtime::session::{self, safety::SafetyPolicy};
use ruagent_tools::lifecycle::State;
use ruagent_tools::status::ToolsetStatus;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex as TokioMutex};

use super::harness::{rpc_code, Host, SubEvent, Subscription, TestClient, CLIENT_ID, WAIT_TIMEOUT};
use crate::ahphost::chats::{Backend, Chats, Conversation, ElicitationHandler};
use crate::ahphost::reduce::{apply_action_to_chat, apply_action_to_session};
use crate::ahphost::trust::Trust;
use crate::ahphost::types::{
    ActionEnvelope, ActionType, AgentInfo, ChatState, ChatToolCallConfirmedAction,
    ChatTurnCancelledAction, ChatTurnStartedAction, CreateSessionParams, ListSessionsResult,
    Message, MessageKind, MessageOrigin, ResponsePart, SessionLifecycle, SessionModelInfo,
    SessionState, SnapshotState, StateAction, SubscribeResult, ToolCallConfirmationReason,
    ToolCallState, Turn, TurnState, ERROR_CODE_INVALID_PARAMS, ERROR_CODE_PROVIDER_NOT_FOUND,
    ERROR_CODE_SESSION_ALREADY_EXISTS, ROOT_RESOURCE_URI,
};
use crate::ahphost::{translate, wire};

pub(crate) const SESSION_URI: &str = "ahp-session:/s1";

/// Go `script`: plays one turn of a fake agent.
pub(crate) type Script = Arc<dyn Fn(FakeTurn) -> BoxFuture<'static, ()> + Send + Sync>;

pub(crate) fn script<F, Fut>(f: F) -> Option<Script>
where
    F: Fn(FakeTurn) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    Some(Arc::new(move |turn| Box::pin(f(turn))))
}

#[derive(Default)]
pub(crate) struct FakeBackendInner {
    pub(crate) chats: Vec<Arc<FakeChat>>,
    pub(crate) dirs: Vec<String>,
    /// mcp_state is the state of the fake "github" MCP server.
    pub(crate) mcp_state: State,
    pub(crate) restarts: Vec<String>,
}

pub(crate) struct FakeBackend {
    me: Weak<FakeBackend>,
    script: Option<Script>,
    pub(crate) mu: Mutex<FakeBackendInner>,
}

#[async_trait]
impl Backend for FakeBackend {
    fn agents(&self) -> Vec<AgentInfo> {
        let model = |id: &str, name: &str| SessionModelInfo {
            id: id.into(),
            provider: "root".into(),
            name: name.into(),
            ..SessionModelInfo::default()
        };
        vec![AgentInfo {
            provider: "root".into(),
            display_name: "root".into(),
            models: vec![model("fast", "Fast"), model("smart", "Smart")],
            ..AgentInfo::default()
        }]
    }

    fn default_provider(&self) -> String {
        "root".into()
    }

    fn safety(&self, _provider: &str) -> SafetyPolicy {
        SafetyPolicy::Restricted
    }

    async fn new_chat(
        &self,
        _ctx: &Context,
        _provider: &str,
        working_dir: &str,
    ) -> anyhow::Result<Arc<dyn Conversation>> {
        self.mu.lock().unwrap().dirs.push(working_dir.to_string());
        Ok(self.new_fake_chat(Vec::new()))
    }
}

impl FakeBackend {
    fn new_fake_chat(&self, history: Vec<String>) -> Arc<FakeChat> {
        let (resumes_tx, resumes_rx) = mpsc::unbounded_channel();
        let (answers_tx, answers_rx) = mpsc::channel(1);
        let c = Arc::new_cyclic(|me| FakeChat {
            me: me.clone(),
            backend: self.me.upgrade().expect("backend alive"),
            resumes_tx,
            resumes: Arc::new(TokioMutex::new(resumes_rx)),
            answers_tx,
            answers: Arc::new(TokioMutex::new(answers_rx)),
            closed: AtomicBool::new(false),
            mu: Mutex::new(FakeChatInner {
                history,
                ..FakeChatInner::default()
            }),
        });
        self.mu.lock().unwrap().chats.push(c.clone());
        c
    }

    pub(crate) fn chat(&self, i: usize) -> Arc<FakeChat> {
        self.mu.lock().unwrap().chats[i].clone()
    }
}

/// Go `fakeTurn`: a turn a script plays.
pub(crate) struct FakeTurn {
    pub(crate) ctx: Context,
    pub(crate) text: String,
    pub(crate) chat: Arc<FakeChat>,
    pub(crate) resumes: Arc<TokioMutex<mpsc::UnboundedReceiver<ResumeRequest>>>,
    events: mpsc::UnboundedSender<Event>,
}

impl FakeTurn {
    pub(crate) fn emit(&self, e: Event) {
        if !self.ctx.is_cancelled() {
            let _ = self.events.send(e);
        }
    }

    /// Go `<-turn.resumes` raced with `<-turn.ctx.Done()`.
    pub(crate) async fn resumed(&self) -> Option<ResumeRequest> {
        let mut rx = self.resumes.lock().await;
        tokio::select! {
            req = rx.recv() => req,
            _ = self.ctx.cancelled() => None,
        }
    }

    /// Go `ask`: raises a question and waits for its answer.
    pub(crate) async fn ask(&self, e: Event) -> Option<FakeAnswer> {
        let elicit = self.chat.mu.lock().unwrap().elicit.clone();
        if let Some(elicit) = elicit {
            tokio::spawn(async move { elicit(e) });
        }
        let mut rx = self.chat.answers.lock().await;
        tokio::select! {
            a = rx.recv() => a,
            _ = self.ctx.cancelled() => None,
        }
    }

    /// Go `readSteers`: reads the steered messages, as the runtime does
    /// between steps.
    pub(crate) fn read_steers(&self) {
        let steers = {
            let mut inner = self.chat.mu.lock().unwrap();
            inner.history.push("steer".into());
            std::mem::take(&mut inner.steers)
        };
        for m in steers {
            self.emit(Event::user_message(&m.content, "s", Vec::new(), 0));
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct FakeAnswer {
    #[allow(dead_code)]
    pub(crate) id: String,
    pub(crate) action: ElicitationAction,
    pub(crate) content: Option<serde_json::Map<String, Value>>,
}

#[derive(Default)]
pub(crate) struct FakeChatInner {
    pub(crate) history: Vec<String>,
    pub(crate) prompts: Vec<session::Message>,
    pub(crate) models: Vec<String>,
    pub(crate) safety: SafetyPolicy,
    pub(crate) tools: Vec<Tool>,
    pub(crate) steers: Vec<QueuedMessage>,
    pub(crate) elicit: Option<ElicitationHandler>,
}

/// Go `fakeChat`: keeps a history of one entry per message and one per
/// reply.
pub(crate) struct FakeChat {
    me: Weak<FakeChat>,
    backend: Arc<FakeBackend>,
    resumes_tx: mpsc::UnboundedSender<ResumeRequest>,
    resumes: Arc<TokioMutex<mpsc::UnboundedReceiver<ResumeRequest>>>,
    answers_tx: mpsc::Sender<FakeAnswer>,
    answers: Arc<TokioMutex<mpsc::Receiver<FakeAnswer>>>,
    pub(crate) closed: AtomicBool,
    pub(crate) mu: Mutex<FakeChatInner>,
}

impl FakeChat {
    pub(crate) fn snapshot(&self) -> (Vec<session::Message>, Vec<String>, SafetyPolicy) {
        let inner = self.mu.lock().unwrap();
        (inner.prompts.clone(), inner.models.clone(), inner.safety)
    }

    pub(crate) fn client_tools(&self) -> Vec<Tool> {
        self.mu.lock().unwrap().tools.clone()
    }

    pub(crate) fn history_snapshot(&self) -> Vec<String> {
        self.mu.lock().unwrap().history.clone()
    }

    fn play(&self, ctx: &Context, text: String) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        let chat = self.me.upgrade().expect("chat alive");
        let script = self.backend.script.clone();
        let turn = FakeTurn {
            ctx: ctx.clone(),
            text,
            chat: chat.clone(),
            resumes: chat.resumes.clone(),
            events: tx,
        };
        tokio::spawn(async move {
            if let Some(script) = script {
                script(turn).await;
            } else {
                drop(turn);
            }
            chat.mu.lock().unwrap().history.push("reply".into());
        });
        rx
    }
}

#[async_trait]
impl Conversation for FakeChat {
    fn run(&self, ctx: &Context, prompt: session::Message) -> mpsc::UnboundedReceiver<Event> {
        let text = prompt.message.content.clone();
        {
            let mut inner = self.mu.lock().unwrap();
            inner.history.push(text.clone());
            inner.prompts.push(prompt);
        }
        self.play(ctx, text)
    }

    async fn set_model(&self, _ctx: &Context, id: &str) -> anyhow::Result<()> {
        self.mu.lock().unwrap().models.push(id.to_string());
        Ok(())
    }

    fn set_safety(&self, policy: SafetyPolicy) {
        self.mu.lock().unwrap().safety = policy;
    }

    fn r#continue(&self, ctx: &Context) -> mpsc::UnboundedReceiver<Event> {
        self.play(ctx, String::new())
    }

    fn resume(&self, _ctx: &Context, req: ResumeRequest) {
        let _ = self.resumes_tx.send(req);
    }

    fn on_elicitation(&self, handle: ElicitationHandler) {
        self.mu.lock().unwrap().elicit = Some(handle);
    }

    fn answer_elicitation(
        &self,
        _ctx: &Context,
        id: &str,
        action: ElicitationAction,
        content: Option<serde_json::Map<String, Value>>,
    ) -> anyhow::Result<()> {
        let _ = self.answers_tx.try_send(FakeAnswer {
            id: id.to_string(),
            action,
            content,
        });
        Ok(())
    }

    fn steer(&self, _ctx: &Context, id: &str, message: &session::Message) -> anyhow::Result<()> {
        self.mu.lock().unwrap().steers.push(QueuedMessage {
            id: id.to_string(),
            content: message.message.content.clone(),
            ..QueuedMessage::default()
        });
        Ok(())
    }

    fn cancel_steer(&self, _ctx: &Context, id: &str) -> bool {
        let mut inner = self.mu.lock().unwrap();
        match inner.steers.iter().position(|m| m.id == id) {
            Some(i) => {
                inner.steers.remove(i);
                true
            }
            None => false,
        }
    }

    async fn tools(&self, _ctx: &Context) -> anyhow::Result<Vec<Tool>> {
        Ok(vec![Tool {
            name: "read_file".into(),
            description: "Reads a file".into(),
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                ..ToolAnnotations::default()
            },
            ..Tool::default()
        }])
    }

    fn set_client_tools(&self, list: Vec<Tool>) {
        self.mu.lock().unwrap().tools = list;
    }

    fn toolsets(&self) -> Vec<ToolsetStatus> {
        let state = self.backend.mu.lock().unwrap().mcp_state;
        vec![
            ToolsetStatus {
                name: "github".into(),
                kind: "Remote MCP".into(),
                state,
                restartable: true,
                ..ToolsetStatus::default()
            },
            ToolsetStatus {
                name: "shell".into(),
                ..ToolsetStatus::default()
            },
        ]
    }

    async fn restart_toolset(&self, _ctx: &Context, name: &str) -> anyhow::Result<()> {
        self.backend
            .mu
            .lock()
            .unwrap()
            .restarts
            .push(name.to_string());
        Ok(())
    }

    fn position(&self) -> usize {
        self.mu.lock().unwrap().history.len()
    }

    fn truncate(&self, position: usize) -> anyhow::Result<()> {
        self.mu.lock().unwrap().history.truncate(position);
        Ok(())
    }

    async fn branch(
        &self,
        _ctx: &Context,
        position: usize,
        note: &str,
    ) -> anyhow::Result<Arc<dyn Conversation>> {
        let mut history = self.history_snapshot();
        history.truncate(position);
        if !note.is_empty() {
            history.push(note.to_string());
        }
        Ok(self.backend.new_fake_chat(history))
    }

    async fn close(&self, _ctx: &Context) -> anyhow::Result<()> {
        self.closed.store(true, Ordering::Release);
        Ok(())
    }
}

pub(crate) struct TestHost {
    pub(crate) host: Host,
    pub(crate) backend: Arc<FakeBackend>,
}

/// Go `startHost`: serves sessions of a fake agent that plays s, under
/// workspace trust.
pub(crate) fn start_host(s: Option<Script>) -> TestHost {
    let backend = Arc::new_cyclic(|me| FakeBackend {
        me: me.clone(),
        script: s,
        mu: Mutex::new(FakeBackendInner::default()),
    });
    let b = backend.clone();
    let host = Host::serve(move |srv| {
        let folders = Trust::new(srv.hub().clone());
        folders.register(srv);
        Chats::new(srv.hub().clone(), b, "/work", Arc::new(folders)).register(srv);
    });
    TestHost { host, backend }
}

/// Go `chatMirror`: a client's copy of a chat, kept with the client
/// reducers.
pub(crate) struct ChatMirror {
    pub(crate) state: ChatState,
    from_seq: i64,
    sub: Subscription,
    pub(crate) rejected: Vec<ActionEnvelope>,
    pub(crate) envelopes: Vec<ActionEnvelope>,
}

pub(crate) async fn mirror_chat(client: &TestClient, uri: &str) -> ChatMirror {
    let (result, sub) = client.subscribe(uri).await.expect("subscribe");
    let snapshot = result.snapshot.expect("snapshot");
    let SnapshotState::ChatState(state) = snapshot.state else {
        panic!("not a chat snapshot");
    };
    ChatMirror {
        state,
        from_seq: snapshot.from_seq,
        sub,
        rejected: Vec::new(),
        envelopes: Vec::new(),
    }
}

impl ChatMirror {
    /// Go `until`: applies actions until done holds for the mirrored state
    /// (and, for Go's closures over the mirror, for its echoes).
    pub(crate) async fn until(&mut self, done: impl Fn(&ChatState) -> bool) {
        self.until_with(|m| done(&m.state)).await
    }

    pub(crate) async fn until_with(&mut self, done: impl Fn(&ChatMirror) -> bool) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            let ev = tokio::time::timeout(left, self.sub.next()).await;
            let Ok(Some(ev)) = ev else {
                panic!(
                    "timed out; chat state: {}",
                    serde_json::to_string(&self.state).unwrap_or_default()
                );
            };
            let SubEvent::Action(env) = ev else {
                continue;
            };
            let env = *env;
            if env.server_seq <= self.from_seq {
                continue;
            }
            self.envelopes.push(env.clone());
            if env.rejection_reason.is_some() {
                self.rejected.push(env);
                continue;
            }
            apply_action_to_chat(&mut self.state, &env.action);
        }
    }
}

pub(crate) async fn create_session(client: &TestClient) -> String {
    create_session_with(
        client,
        CreateSessionParams {
            channel: SESSION_URI.into(),
            ..CreateSessionParams::default()
        },
    )
    .await
}

/// Go `createSessionWith`: creates a session and waits until it is ready;
/// returns its default chat.
pub(crate) async fn create_session_with(
    client: &TestClient,
    params: CreateSessionParams,
) -> String {
    let uri = params.channel.clone();
    let (result, _root) = client
        .subscribe(ROOT_RESOURCE_URI)
        .await
        .expect("subscribe root");
    assert!(result.snapshot.is_some());
    client
        .request("createSession", &params)
        .await
        .expect("createSession");

    let (snap, mut sub) = client.subscribe(&uri).await.expect("subscribe session");
    let snapshot = snap.snapshot.expect("snapshot");
    let SnapshotState::SessionState(mut state) = snapshot.state else {
        panic!("not a session snapshot");
    };
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while state.lifecycle != SessionLifecycle::Ready {
        assert!(Instant::now() < deadline, "session never became ready");
        if let Some(SubEvent::Action(env)) = sub.next().await {
            if env.server_seq > snapshot.from_seq {
                apply_action_to_session(&mut state, &env.action);
            }
        }
    }
    assert!(state.default_chat.is_some());
    assert_eq!(state.chats.len(), 1);
    state.default_chat.unwrap()
}

pub(crate) fn user_message(text: &str) -> Message {
    Message {
        text: text.into(),
        origin: MessageOrigin {
            kind: MessageKind::User,
            ..MessageOrigin::default()
        },
        ..Message::default()
    }
}

pub(crate) async fn start_turn(client: &TestClient, chat: &str, turn_id: &str, text: &str) {
    client
        .dispatch(
            chat,
            StateAction::ChatTurnStarted(ChatTurnStartedAction {
                r#type: ActionType::ChatTurnStarted,
                turn_id: turn_id.into(),
                started_at: wire::timestamp(chrono::Utc::now()),
                message: user_message(text),
                ..ChatTurnStartedAction::default()
            }),
        )
        .await;
}

/// Go `activeToolCallID`: the ID the host gave the active turn's first
/// tool call.
pub(crate) fn active_tool_call_id(state: &ChatState) -> String {
    let Some(turn) = &state.active_turn else {
        return String::new();
    };
    turn.response_parts
        .iter()
        .find_map(|p| match p {
            ResponsePart::ToolCall(tc) => Some(tool_call_id_of(&tc.tool_call)),
            _ => None,
        })
        .unwrap_or_default()
}

/// Go `toolCallIDOf`: the ID of a tool call in any state.
pub(crate) fn tool_call_id_of(state: &impl serde::Serialize) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|v| {
            v.get("toolCallId")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_default()
}

pub(crate) fn last_turn(state: &ChatState) -> Option<&Turn> {
    state.turns.last()
}

pub(crate) fn turn_ended(id: &'static str) -> impl Fn(&ChatState) -> bool {
    move |s| s.active_turn.is_none() && last_turn(s).is_some_and(|t| t.id == id)
}

/// Go `assertConverged`: checks a mirror against a fresh snapshot of the
/// host.
pub(crate) async fn assert_converged(client: &TestClient, m: &ChatMirror) {
    let result: SubscribeResult = client
        .request_into("subscribe", json!({ "channel": m.state.resource }))
        .await
        .expect("subscribe");
    let SnapshotState::ChatState(want) = result.snapshot.expect("snapshot").state else {
        panic!("not a chat snapshot");
    };
    pretty_assertions::assert_eq!(
        serde_json::to_value(&want).unwrap(),
        serde_json::to_value(&m.state).unwrap()
    );
}

pub(crate) fn session_snapshot(result: SubscribeResult) -> SessionState {
    match result.snapshot.expect("snapshot").state {
        SnapshotState::SessionState(s) => s,
        _ => panic!("not a session snapshot"),
    }
}

pub(crate) fn tool_call(id: &str, name: &str, args: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        kind: "function".into(),
        function: FunctionCall {
            name: name.into(),
            arguments: args.into(),
        },
        ..ToolCall::default()
    }
}

pub(crate) fn tool(name: &str) -> Tool {
    Tool {
        name: name.into(),
        ..Tool::default()
    }
}

pub(crate) fn result_of(output: &str) -> ToolCallResult {
    ToolCallResult {
        output: output.into(),
        ..ToolCallResult::default()
    }
}

// ─── tests ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn initialize_negotiates_version_and_snapshots_root() {
    let h = start_host(None);
    let (_client, result) = h.host.connect(&[ROOT_RESOURCE_URI]).await;

    assert_eq!(result.protocol_version, "1.0.0");
    assert_eq!(result.snapshots.len(), 1);
    let SnapshotState::RootState(root) = &result.snapshots[0].state else {
        panic!("not a root snapshot");
    };
    assert_eq!(root.agents.len(), 1);
    assert_eq!(root.agents[0].provider, "root");
    assert_eq!(result.default_directory.as_deref(), Some("file:///work"));
}

#[tokio::test]
async fn turn_streams_text_reasoning_and_tools() {
    let h = start_host(script(|turn: FakeTurn| async move {
        turn.emit(Event::agent_choice_reasoning("root", "s", "thinking", ""));
        turn.emit(Event::agent_choice("root", "s", "Hel", ""));
        turn.emit(Event::agent_choice(
            "root",
            "s",
            &format!("lo {}", turn.text),
            "",
        ));
        let call = tool_call("call-1", "read_file", r#"{"path":"a"}"#);
        let def = tool("read_file");
        turn.emit(Event::partial_tool_call(call.clone(), def.clone(), "root"));
        turn.emit(Event::tool_call(call.clone(), def.clone(), "root"));
        turn.emit(Event::tool_call_response(
            &call.id,
            def,
            Some(result_of("contents")),
            "contents",
            "root",
        ));
        turn.emit(Event::agent_choice("root", "s", "done", ""));
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;

    start_turn(&client, &chat, "t1", "world").await;
    m.until(turn_ended("t1")).await;

    let turn = last_turn(&m.state).unwrap();
    assert_eq!(turn.state, TurnState::Complete);
    assert_eq!(turn.response_parts.len(), 4);
    let ResponsePart::Reasoning(reasoning) = &turn.response_parts[0] else {
        panic!("not reasoning");
    };
    assert_eq!(reasoning.content, "thinking");
    assert!(reasoning.duration.is_some());
    let ResponsePart::Markdown(md) = &turn.response_parts[1] else {
        panic!("not markdown");
    };
    assert_eq!(md.content, "Hello world");
    let ResponsePart::ToolCall(tc) = &turn.response_parts[2] else {
        panic!("not a tool call");
    };
    let ToolCallState::Completed(completed) = &tc.tool_call else {
        panic!("not completed");
    };
    assert!(completed.success);
    let ResponsePart::Markdown(md) = &turn.response_parts[3] else {
        panic!("not markdown");
    };
    assert_eq!(md.content, "done");
    assert_converged(&client, &m).await;
}

#[tokio::test]
async fn tool_confirmation_resumes_the_agent() {
    let (answered_tx, mut answered_rx) = mpsc::unbounded_channel();
    let h = start_host(script(move |turn: FakeTurn| {
        let answered = answered_tx.clone();
        async move {
            let call = tool_call("call-1", "shell", r#"{"cmd":"ls"}"#);
            let def = tool("shell");
            turn.emit(Event::tool_call_confirmation(
                call.clone(),
                def.clone(),
                "root",
            ));
            let Some(req) = turn.resumed().await else {
                return;
            };
            let _ = answered.send(req);
            turn.emit(Event::tool_call(call.clone(), def.clone(), "root"));
            turn.emit(Event::tool_call_response(
                &call.id,
                def,
                Some(result_of("a b")),
                "a b",
                "root",
            ));
        }
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;

    start_turn(&client, &chat, "t1", "list").await;
    m.until(|s| {
        crate::ahphost::chats::chat_actions::awaits_confirmation(s, "t1", &active_tool_call_id(s))
    })
    .await;
    assert!(m
        .state
        .status
        .has(crate::ahphost::types::SessionStatus::INPUT_NEEDED));

    client
        .dispatch(
            &chat,
            StateAction::ChatToolCallConfirmed(ChatToolCallConfirmedAction {
                r#type: ActionType::ChatToolCallConfirmed,
                turn_id: "t1".into(),
                tool_call_id: active_tool_call_id(&m.state),
                approved: true,
                selected_option_id: Some(translate::OPTION_APPROVE_ALWAYS.into()),
                confirmed: Some(ToolCallConfirmationReason::UserAction),
                ..ChatToolCallConfirmedAction::default()
            }),
        )
        .await;
    m.until(turn_ended("t1")).await;

    assert_eq!(
        answered_rx.recv().await.unwrap(),
        ResumeRequest::approve_tool("shell")
    );
    let ResponsePart::ToolCall(tc) = &last_turn(&m.state).unwrap().response_parts[0] else {
        panic!("not a tool call");
    };
    let ToolCallState::Completed(completed) = &tc.tool_call else {
        panic!("not completed");
    };
    assert_eq!(completed.confirmed, ToolCallConfirmationReason::UserAction);
    assert_converged(&client, &m).await;
}

#[tokio::test]
async fn cancel_ends_the_turn_and_allows_the_next() {
    let h = start_host(script(|turn: FakeTurn| async move {
        turn.emit(Event::agent_choice("root", "s", &turn.text, ""));
        if turn.text == "block" {
            turn.ctx.cancelled().await;
        }
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;

    start_turn(&client, &chat, "t1", "block").await;
    m.until(|s| {
        s.active_turn
            .as_ref()
            .is_some_and(|t| t.response_parts.len() == 1)
    })
    .await;
    client
        .dispatch(
            &chat,
            StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
                r#type: ActionType::ChatTurnCancelled,
                turn_id: "t1".into(),
                duration: 5,
                ..ChatTurnCancelledAction::default()
            }),
        )
        .await;
    m.until(turn_ended("t1")).await;
    assert_eq!(last_turn(&m.state).unwrap().state, TurnState::Cancelled);

    start_turn(&client, &chat, "t2", "again").await;
    m.until(turn_ended("t2")).await;
    assert_eq!(last_turn(&m.state).unwrap().state, TurnState::Complete);
    assert_converged(&client, &m).await;
}

#[tokio::test]
async fn invalid_client_action_is_rejected() {
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let h = start_host(script(move |turn: FakeTurn| {
        let gate = gate.clone();
        async move {
            tokio::select! {
                _ = gate.notified() => {}
                _ = turn.ctx.cancelled() => {}
            }
        }
    }));
    let (client, _) = h.host.connect(&[]).await;
    let chat = create_session(&client).await;
    let mut m = mirror_chat(&client, &chat).await;

    start_turn(&client, &chat, "t1", "first").await;
    start_turn(&client, &chat, "t2", "second").await;
    m.until_with(|m| m.rejected.len() == 1).await;
    release.notify_one();
    m.until(turn_ended("t1")).await;

    let rejected = &m.rejected[0];
    assert_eq!(rejected.origin.as_ref().unwrap().client_id, CLIENT_ID);
    let StateAction::ChatTurnStarted(a) = &rejected.action else {
        panic!("not a turn start");
    };
    assert_eq!(a.turn_id, "t2");
    assert_eq!(m.state.turns.len(), 1);
}

#[tokio::test]
async fn session_lifecycle_notifies_root() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    let (_, mut root) = client.subscribe(ROOT_RESOURCE_URI).await.unwrap();

    let params = CreateSessionParams {
        channel: SESSION_URI.into(),
        ..CreateSessionParams::default()
    };
    client.request("createSession", &params).await.unwrap();
    let err = client.request("createSession", &params).await;
    assert_eq!(rpc_code(err), ERROR_CODE_SESSION_ALREADY_EXISTS);

    let list: ListSessionsResult = client
        .request_into("listSessions", json!({ "channel": ROOT_RESOURCE_URI }))
        .await
        .unwrap();
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.items[0].resource, SESSION_URI);

    client
        .request("disposeSession", json!({ "channel": SESSION_URI }))
        .await
        .unwrap();

    let (mut added, mut removed) = (false, false);
    while !added || !removed {
        match root.expect("root notifications").await {
            SubEvent::SessionAdded(_) => added = true,
            SubEvent::SessionRemoved(_) => removed = true,
            _ => {}
        }
    }
    let list: ListSessionsResult = client
        .request_into("listSessions", json!({ "channel": ROOT_RESOURCE_URI }))
        .await
        .unwrap();
    assert!(list.items.is_empty());
}

#[tokio::test]
async fn session_runs_in_the_chosen_directory() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();

    let chat = create_session_with(
        &client,
        CreateSessionParams {
            channel: SESSION_URI.into(),
            working_directories: vec![wire::file_uri(&dir)],
            ..CreateSessionParams::default()
        },
    )
    .await;
    client
        .request(
            "createChat",
            json!({ "channel": SESSION_URI, "chat": "ahp-chat:/second" }),
        )
        .await
        .unwrap();

    assert_eq!(
        h.backend.mu.lock().unwrap().dirs,
        vec![dir.clone(), dir.clone()]
    );
    assert!(!chat.is_empty());

    let list: ListSessionsResult = client
        .request_into("listSessions", json!({ "channel": ROOT_RESOURCE_URI }))
        .await
        .unwrap();
    assert_eq!(
        list.items[0].working_directories,
        vec![wire::file_uri(&dir)]
    );
}

#[tokio::test]
async fn session_refuses_a_missing_directory() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    let tmp = tempfile::tempdir().unwrap();
    let missing = format!("{}/missing", tmp.path().to_string_lossy());

    let err = client
        .request(
            "createSession",
            CreateSessionParams {
                channel: SESSION_URI.into(),
                working_directories: vec![wire::file_uri(&missing)],
                ..CreateSessionParams::default()
            },
        )
        .await;
    assert_eq!(rpc_code(err), ERROR_CODE_INVALID_PARAMS);
}

#[tokio::test]
async fn dispose_chat_keeps_the_default_chat() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    let default_chat = create_session(&client).await;
    client
        .request(
            "createChat",
            json!({ "channel": SESSION_URI, "chat": "ahp-chat:/second" }),
        )
        .await
        .unwrap();

    client
        .request("disposeChat", json!({ "channel": "ahp-chat:/second" }))
        .await
        .unwrap();
    assert!(client
        .request("disposeChat", json!({ "channel": default_chat }))
        .await
        .is_err());

    let result: SubscribeResult = client
        .request_into("subscribe", json!({ "channel": SESSION_URI }))
        .await
        .unwrap();
    let chats = session_snapshot(result).chats;
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].resource, default_chat);
    let backend = h.backend.clone();
    super::harness::eventually(move || backend.chat(1).closed.load(Ordering::Acquire)).await;
}

#[tokio::test]
async fn resolve_session_config() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    let tmp = tempfile::tempdir().unwrap();

    let result: crate::ahphost::types::ResolveSessionConfigResult = client
        .request_into(
            "resolveSessionConfig",
            json!({
                "channel": ROOT_RESOURCE_URI, "provider": "root",
                "workingDirectory": wire::file_uri(&tmp.path().to_string_lossy()),
            }),
        )
        .await
        .unwrap();
    assert_eq!(result.schema.r#type, "object");
    let safety = &result.schema.properties[crate::ahphost::chats::sessionconfig::SAFETY_KEY];
    assert_eq!(
        safety.r#enum.len(),
        3,
        "nothing looser than the server's restricted policy"
    );
    assert_eq!(result.values["safety"], json!("restricted"));

    let err = client
        .request(
            "resolveSessionConfig",
            json!({ "channel": ROOT_RESOURCE_URI, "provider": "nobody" }),
        )
        .await;
    assert_eq!(rpc_code(err), ERROR_CODE_PROVIDER_NOT_FOUND);
}

#[tokio::test]
async fn clients_set_only_themselves_active() {
    let h = start_host(None);
    let (client, _) = h.host.connect(&[]).await;
    create_session(&client).await;
    let (_, mut sub) = client.subscribe(SESSION_URI).await.unwrap();

    for id in ["someone-else", CLIENT_ID] {
        client
            .dispatch(
                SESSION_URI,
                StateAction::SessionActiveClientSet(
                    crate::ahphost::types::SessionActiveClientSetAction {
                        r#type: ActionType::SessionActiveClientSet,
                        active_client: crate::ahphost::types::SessionActiveClient {
                            client_id: id.into(),
                            ..Default::default()
                        },
                    },
                ),
            )
            .await;
    }

    let mut outcomes = Vec::new();
    while outcomes.len() < 2 {
        if let SubEvent::Action(env) = sub.expect("echoes").await {
            if env.origin.is_some() {
                outcomes.push(env.rejection_reason.is_none());
            }
        }
    }
    assert_eq!(outcomes, vec![false, true]);
}
