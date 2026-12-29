#![allow(clippy::result_large_err)]

//! End-to-end tool-approval flows over a live server: ports of
//! `pkg/a2a/approval_flow_test.go` (19 `func Test`) and the server half of
//! `pkg/a2a/approval_test.go` (`TestServer_ToolApproval_{Approve,Reject,
//! Cancel,DisabledDeniesInsteadOfParking}` + the `startApprovalServer*`,
//! `approvalTeam`, `requireInputRequired`, `answerToolCall` harness).
//!
//! Deviations: Go's `a2aclient` is replaced by [`A2aClient`], a minimal
//! JSON-RPC client over reqwest; Go's in-memory task/push stores are the
//! SQLite `a2astore` in a temp dir; hooks block with [`Gate`] inside
//! `block_in_place`, so every test runs on the multi-thread runtime.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ruagent_core::chat::{
    FinishReason, Message as ChatMessage, MessageDelta, MessageStreamChoice, MessageStreamResponse,
    Usage,
};
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime};
use ruagent_core::{Context, Error as CoreError, Result as CoreResult};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::session::store::{InMemorySessionStore, SqliteSessionStore, Store};
use ruagent_runtime::session::SafetyPolicy;
use ruagent_runtime::team::Team;
use ruagent_runtime::testutil::StreamBuilder;
use ruagent_teamloader::servesafety::{Resolved, Source};
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::a2astore;
use crate::a2astore::tasks::{StoredTask, TaskVersion, UpdateRequest};
use crate::approval::{
    ApprovalHookPoint, ApprovalRegistry, APPROVAL_EXPIRED_REASON, APPROVAL_SHUTDOWN_REASON,
    DEFAULT_APPROVAL_TTL, TOOL_APPROVAL_EXTENSION_URI,
};
use crate::ctx::Ctxt;
use crate::error::{A2aError, ErrorKind};
use crate::handler::{PushSenderBackend, TaskStoreBackend};
use crate::jsonrpc::{from_jsonrpc_error, RpcError};
use crate::pushsender;
use crate::server::{new_server, task_store_authenticator, RunOptions, TaskDeps};
use crate::types::{
    AgentCard, ListTasksRequest, ListTasksResponse, Message, MessageRole, Part, PushConfig,
    SendMessageConfig, SendMessageRequest, SendMessageResult, StreamResponse, Task, TaskId,
    TaskState,
};

/// Go `testWorkspaceRoot`.
const TEST_WORKSPACE_ROOT: &str = "/srv/a2a-workspace";
const WAIT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Model and tool fakes (Go `sequentialMockProvider`, `toolCallStream`, ...).

/// Go `sequentialMockProvider`: hands out one stream per call, then stop
/// streams once exhausted.
struct SequentialProvider {
    streams: Vec<StreamBuilder>,
    next: Mutex<usize>,
}

impl SequentialProvider {
    fn calls(&self) -> usize {
        *self.next.lock().unwrap()
    }
}

#[async_trait]
impl Provider for SequentialProvider {
    fn id(&self) -> ModelId {
        ModelId::parse("test/mock-model").unwrap_or_default()
    }

    async fn create_chat_completion_stream(
        &self,
        _ctx: &Context,
        _messages: &[ChatMessage],
        _tools: &[Tool],
    ) -> CoreResult<MessageStream> {
        let mut next = self.next.lock().unwrap();
        if *next >= self.streams.len() {
            return Ok(stop_stream().build());
        }
        let stream = self.streams[*next].clone();
        *next += 1;
        Ok(stream.build())
    }
}

fn delta_response(delta: MessageDelta, finish: Option<FinishReason>) -> MessageStreamResponse {
    MessageStreamResponse {
        choices: vec![MessageStreamChoice {
            index: 0,
            delta,
            finish_reason: finish,
        }],
        ..Default::default()
    }
}

/// A stream whose only chunk is one tool call (no finish reason).
fn call_stream(id: &str, name: &str, args: &str) -> StreamBuilder {
    StreamBuilder::new().add_raw(delta_response(
        MessageDelta {
            tool_calls: vec![ToolCall::function(id, name, args)],
            ..Default::default()
        },
        None,
    ))
}

/// Go `toolCallStream`.
fn tool_call_stream(name: &str) -> StreamBuilder {
    call_stream("tool-call", name, "{}")
}

/// Go `shellCallStream`.
fn shell_call_stream(args: &str) -> StreamBuilder {
    call_stream("tool-call", "shell", args)
}

/// Go `stopStream`.
fn stop_stream() -> StreamBuilder {
    StreamBuilder::new().add_raw(delta_response(
        MessageDelta::default(),
        Some(FinishReason::Stop),
    ))
}

/// Go `answerStream`.
fn answer_stream(text: &str) -> StreamBuilder {
    let mut stop = delta_response(MessageDelta::default(), Some(FinishReason::Stop));
    stop.usage = Some(Usage {
        input_tokens: 1,
        output_tokens: 1,
        ..Default::default()
    });
    StreamBuilder::new().add_content(text).add_raw(stop)
}

/// Go `textThenToolCallStream`.
fn text_then_tool_call_stream(text: &str, tool: &str) -> StreamBuilder {
    StreamBuilder::new()
        .add_content(text)
        .add_raw(delta_response(
            MessageDelta {
                tool_calls: vec![ToolCall::function("tool-call", tool, "{}")],
                ..Default::default()
            },
            None,
        ))
}

/// Go `approvalCanaryTool`'s handler: counts its executions.
struct CanaryHandler {
    executions: Arc<AtomicI32>,
}

#[async_trait]
impl ToolHandler for CanaryHandler {
    async fn call(
        &self,
        _ctx: &Context,
        _call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> CoreResult<ToolCallResult> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        Ok(ToolCallResult::success("done"))
    }
}

/// Go `approvalCanaryTool`.
fn approval_canary_tool(executions: &Arc<AtomicI32>) -> Tool {
    Tool {
        name: "approval_canary".into(),
        description: "test tool".into(),
        parameters: json!({}),
        handler: Some(Arc::new(CanaryHandler {
            executions: Arc::clone(executions),
        })),
        ..Default::default()
    }
}

/// Go `approvalTeamWith`.
fn approval_team_with(
    tool: Tool,
    streams: Vec<StreamBuilder>,
) -> (Arc<Team>, Arc<SequentialProvider>) {
    let provider = Arc::new(SequentialProvider {
        streams,
        next: Mutex::new(0),
    });
    let root = Agent::builder("root", "You are a test agent")
        .with_model(provider.clone())
        .with_tools([tool])
        .build();
    (Arc::new(Team::new(vec![root])), provider)
}

/// Go `approvalTeam`.
fn approval_team(executions: &Arc<AtomicI32>) -> Arc<Team> {
    approval_team_with(
        approval_canary_tool(executions),
        vec![tool_call_stream("approval_canary"), stop_stream()],
    )
    .0
}

/// Go `newA2AResumeStore(t, "sqlite")`.
fn sqlite_store(dir: &tempfile::TempDir) -> Arc<SqliteSessionStore> {
    Arc::new(SqliteSessionStore::open(dir.path().join("sessions.db")).expect("session store"))
}

// ---------------------------------------------------------------------------
// Server harness (Go `newTestTaskDeps`, `startApprovalServer*`).

/// Go `newTestTaskDeps`: SQLite task/push stores in a temp dir (the dir must
/// outlive the deps) and a sender allowed to reach loopback webhooks.
struct TestDeps {
    _dir: tempfile::TempDir,
    deps: TaskDeps,
}

fn new_test_task_deps() -> TestDeps {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(a2astore::Store::new(dir.path()).expect("a2a store"));
    let sender = pushsender::Sender::new(pushsender::Config {
        allow_private_networks: true,
        ..Default::default()
    });
    TestDeps {
        deps: TaskDeps {
            tasks: Arc::new(store.tasks(Some(task_store_authenticator()))),
            push_configs: store,
            push_sender: Arc::new(sender),
        },
        _dir: dir,
    }
}

/// Go's anonymous `a2asrv.NewCallContext(ctx, nil)`.
fn anon() -> Ctxt {
    let mut ctx = Ctxt::new();
    ctx.call_user = Some(String::new());
    ctx
}

/// Minimal JSON-RPC client (Go `a2aclient.Client`).
#[derive(Clone)]
struct A2aClient {
    http: reqwest::Client,
    url: String,
}

impl A2aClient {
    async fn call(&self, method: &str, params: Value) -> Result<Value, A2aError> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let resp: Value = self
            .http
            .post(&self.url)
            .json(&body)
            .send()
            .await
            .map_err(|e| A2aError::new(ErrorKind::InternalError, e.to_string()))?
            .json()
            .await
            .map_err(|e| A2aError::new(ErrorKind::InternalError, e.to_string()))?;
        if let Some(err) = resp.get("error") {
            let rpc: RpcError = serde_json::from_value(err.clone()).expect("rpc error");
            return Err(from_jsonrpc_error(&rpc));
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn send_message(&self, req: SendMessageRequest) -> Result<SendMessageResult, A2aError> {
        let val = self
            .call("SendMessage", serde_json::to_value(req).unwrap())
            .await?;
        match serde_json::from_value::<StreamResponse>(val).expect("send result") {
            StreamResponse::Task(t) => Ok(SendMessageResult::Task(t)),
            StreamResponse::Message(m) => Ok(SendMessageResult::Message(m)),
            other => panic!("unexpected send result {other:?}"),
        }
    }

    async fn send(&self, msg: Message) -> Result<SendMessageResult, A2aError> {
        self.send_message(SendMessageRequest {
            message: Some(msg),
            ..Default::default()
        })
        .await
    }

    async fn get_task(&self, id: &str) -> Result<Task, A2aError> {
        let val = self.call("GetTask", json!({"id": id})).await?;
        Ok(serde_json::from_value(val).expect("task"))
    }

    async fn cancel_task(&self, id: &str) -> Result<Task, A2aError> {
        let val = self.call("CancelTask", json!({"id": id})).await?;
        Ok(serde_json::from_value(val).expect("task"))
    }
}

/// Stops the served router when dropped (Go's `t.Cleanup(e.Server.Close)`).
struct ServerGuard(CancellationToken);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct Served {
    client: A2aClient,
    addr: String,
    _guard: ServerGuard,
    _deps: Option<TestDeps>,
}

fn test_http() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("client")
}

/// Go `startApprovalServerWith`: Strict always asks for confirmation, so the
/// call reaches askUser (where the tool-approval switch lives).
async fn start_approval_server_with(
    server_token: CancellationToken,
    team: Arc<Team>,
    store: Arc<dyn Store>,
    deps: TaskDeps,
    opts: RunOptions,
) -> Served {
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ln.local_addr().unwrap().to_string();
    let router = new_server(
        server_token.clone(),
        team,
        "test.yaml",
        "root",
        store,
        deps,
        Resolved {
            policy: SafetyPolicy::Strict,
            source: Source::Default,
        },
        TEST_WORKSPACE_ROOT,
        &addr,
        opts,
    )
    .expect("new_server");
    let stop = CancellationToken::new();
    let stop_serve = stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = axum::serve(ln, router) => {}
            _ = server_token.cancelled() => {}
            _ = stop_serve.cancelled() => {}
        }
    });
    Served {
        client: A2aClient {
            http: test_http(),
            url: format!("http://{addr}/invoke"),
        },
        addr,
        _guard: ServerGuard(stop),
        _deps: None,
    }
}

/// Go `startApprovalServerCtx`.
async fn start_approval_server_ctx(
    server_token: CancellationToken,
    team: Arc<Team>,
    store: Arc<dyn Store>,
    opts: RunOptions,
) -> Served {
    let deps = new_test_task_deps();
    let mut served =
        start_approval_server_with(server_token, team, store, deps.deps.clone(), opts).await;
    served._deps = Some(deps);
    served
}

/// Go `startApprovalServer`.
async fn start_approval_server(team: Arc<Team>, store: Arc<dyn Store>, opts: RunOptions) -> Served {
    start_approval_server_ctx(CancellationToken::new(), team, store, opts).await
}

/// Go `startToolApprovalServer`.
async fn start_tool_approval_server(
    team: Arc<Team>,
    store: Arc<dyn Store>,
    tool_approval: bool,
) -> Served {
    start_approval_server(
        team,
        store,
        RunOptions {
            tool_approval,
            ..Default::default()
        },
    )
    .await
}

fn with_registry(reg: &ApprovalRegistry) -> RunOptions {
    RunOptions {
        tool_approval: true,
        approvals: Some(reg.clone()),
        ..Default::default()
    }
}

fn memory_store() -> Arc<dyn Store> {
    Arc::new(InMemorySessionStore::new())
}

// ---------------------------------------------------------------------------
// Assertion helpers.

fn text_message(context_id: &str, text: &str) -> Message {
    let mut msg = Message::new(MessageRole::User, vec![Part::text(text)]);
    msg.context_id = context_id.to_string();
    msg
}

/// Go `sendText`.
async fn send_text(client: &A2aClient, context_id: &str, text: &str) -> SendMessageResult {
    client
        .send(text_message(context_id, text))
        .await
        .expect("send text")
}

fn as_task(res: SendMessageResult) -> Task {
    match res {
        SendMessageResult::Task(t) => *t,
        other => panic!("expected a task, got {other:?}"),
    }
}

/// Go `requireInvalidParams`.
fn require_invalid_params(res: Result<SendMessageResult, A2aError>, reason: &str) {
    let err = res.expect_err("expected invalid params");
    assert_eq!(err.kind, ErrorKind::InvalidParams, "{err:?}");
    let got = err
        .details
        .as_ref()
        .and_then(|d| d.get("reason"))
        .and_then(Value::as_str);
    assert_eq!(got, Some(reason), "{err:?}");
}

fn meta_str<'a>(part: &'a Part, key: &str) -> Option<&'a Value> {
    part.metadata.as_ref()?.get(key)
}

/// Go `requireInputRequired`: the task is parked and carries the
/// long-running function call the client must answer.
fn require_input_required(res: SendMessageResult) -> (Task, String) {
    let task = as_task(res);
    assert_eq!(task.status.state, TaskState::InputRequired, "{task:?}");
    let msg = task.status.message.as_ref().expect("status message");
    for part in &msg.parts {
        let data = part.data_content();
        if !data.is_object() || meta_str(part, "adk_type") != Some(&json!("function_call")) {
            continue;
        }
        assert_eq!(meta_str(part, "adk_is_long_running"), Some(&json!(true)));
        let id = data["id"].as_str().unwrap_or_default().to_string();
        assert!(!id.is_empty());
        return (task, id);
    }
    panic!(
        "no function_call data part in status message: {:?}",
        msg.parts
    );
}

/// Go `answerToolCall`.
fn answer_tool_call(task_id: &str, context_id: &str, call_id: &str, response: Value) -> Message {
    let mut part =
        Part::data(json!({"id": call_id, "name": "approval_canary", "response": response}));
    let mut meta = Map::new();
    meta.insert("adk_type".into(), json!("function_response"));
    part.metadata = Some(meta);
    let mut msg = Message::new(MessageRole::User, vec![part]);
    msg.task_id = task_id.to_string();
    msg.context_id = context_id.to_string();
    msg
}

fn answer(task: &Task, call_id: &str, response: Value) -> Message {
    answer_tool_call(&task.id, &task.context_id, call_id, response)
}

/// Go `statusText`.
fn status_text(task: &Task) -> String {
    task.status
        .message
        .as_ref()
        .map(|m| m.parts.iter().map(Part::text_content).collect())
        .unwrap_or_default()
}

/// The tool-approval extension metadata of the pending call, with its part.
fn approval_meta(task: &Task) -> Option<(Value, Map<String, Value>)> {
    let msg = task.status.message.as_ref()?;
    msg.parts
        .iter()
        .find_map(|part| match meta_str(part, TOOL_APPROVAL_EXTENSION_URI) {
            Some(Value::Object(m)) => Some((part.data_content(), m.clone())),
            _ => None,
        })
}

/// Go `pushState`.
fn push_state(event: &StreamResponse) -> TaskState {
    match event {
        StreamResponse::Task(t) => t.status.state,
        StreamResponse::StatusUpdate(e) => e.status.state,
        _ => TaskState::Unspecified,
    }
}

/// Webhook receiver (Go's `httptest.NewServer` decoding `a2a.StreamResponse`).
async fn start_webhook() -> (String, mpsc::UnboundedReceiver<StreamResponse>, ServerGuard) {
    async fn record(
        State(tx): State<mpsc::UnboundedSender<StreamResponse>>,
        body: Bytes,
    ) -> StatusCode {
        let event: StreamResponse = serde_json::from_slice(&body).expect("pushed event");
        let _ = tx.send(event);
        StatusCode::OK
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", ln.local_addr().unwrap());
    let app = Router::new().route("/", post(record)).with_state(tx);
    let stop = CancellationToken::new();
    let stop_serve = stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = axum::serve(ln, app) => {}
            _ = stop_serve.cancelled() => {}
        }
    });
    (format!("{url}/"), rx, ServerGuard(stop))
}

fn with_push(msg: Message, url: &str) -> SendMessageRequest {
    SendMessageRequest {
        message: Some(msg),
        config: Some(SendMessageConfig {
            push_config: Some(PushConfig {
                url: url.to_string(),
                token: "tok".into(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Go `pausedTaskWithWebhook`.
async fn paused_task_with_webhook(
    client: &A2aClient,
) -> (
    Task,
    String,
    mpsc::UnboundedReceiver<StreamResponse>,
    ServerGuard,
) {
    let (url, rx, guard) = start_webhook().await;
    let res = client
        .send_message(with_push(text_message("", "run the tool"), &url))
        .await
        .expect("send");
    let (task, call_id) = require_input_required(res);
    (task, call_id, rx, guard)
}

/// Go `waitPushState`.
async fn wait_push_state(rx: &mut mpsc::UnboundedReceiver<StreamResponse>, state: TaskState) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(ev)) if push_state(&ev) == state => return,
            Ok(Some(_)) => {}
            _ => panic!("webhook never received {state:?}"),
        }
    }
}

/// Go `require.Eventually`.
async fn eventually<F, Fut>(timeout: Duration, tick: Duration, mut cond: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if cond().await {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(tick).await;
    }
}

/// Go's `close(chan struct{})` used as a one-shot gate: hooks block on it
/// (inside `block_in_place`, the hooks are synchronous).
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }

    /// Waits until opened or `timeout` passes; reports whether it opened.
    fn wait(&self, timeout: Duration) -> bool {
        tokio::task::block_in_place(|| {
            let guard = self.open.lock().unwrap();
            let (guard, _) = self
                .cv
                .wait_timeout_while(guard, timeout, |open| !*open)
                .unwrap();
            *guard
        })
    }
}

async fn recv_within<T>(rx: &mut mpsc::UnboundedReceiver<T>, what: &str) -> T {
    tokio::time::timeout(WAIT, rx.recv())
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| panic!("{what}"))
}

// ---------------------------------------------------------------------------
// approval_test.go server flows.

// Go TestServer_ToolApproval_Approve
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_approve() {
    let executions = Arc::new(AtomicI32::new(0));
    let s = start_tool_approval_server(approval_team(&executions), memory_store(), true).await;

    let res = s
        .client
        .send(text_message("", "run the tool"))
        .await
        .unwrap();
    let (task, call_id) = require_input_required(res);
    assert_eq!(
        executions.load(Ordering::SeqCst),
        0,
        "the tool must not run before approval"
    );

    let done = as_task(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "approve"})))
            .await
            .unwrap(),
    );
    assert_eq!(done.status.state, TaskState::Completed);
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "approval must run the tool"
    );
}

// Go TestServer_ToolApproval_Reject
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_reject() {
    let executions = Arc::new(AtomicI32::new(0));
    let s = start_tool_approval_server(approval_team(&executions), memory_store(), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let done = as_task(
        s.client
            .send(answer(
                &task,
                &call_id,
                json!({"decision": "reject", "reason": "no"}),
            ))
            .await
            .unwrap(),
    );
    assert_eq!(done.status.state, TaskState::Completed);
    assert_eq!(
        executions.load(Ordering::SeqCst),
        0,
        "rejection must not run the tool"
    );
}

// Go TestServer_ToolApproval_Cancel
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_cancel() {
    let executions = Arc::new(AtomicI32::new(0));
    let s = start_tool_approval_server(approval_team(&executions), memory_store(), true).await;

    let (task, _) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let canceled = s.client.cancel_task(&task.id).await.unwrap();
    assert_eq!(canceled.status.state, TaskState::Canceled);
    assert_eq!(
        executions.load(Ordering::SeqCst),
        0,
        "a canceled task must not run the tool"
    );
}

// Go TestServer_ToolApproval_DisabledDeniesInsteadOfParking: without the flag
// the non-interactive session denies the call rather than parking it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_disabled_denies_instead_of_parking() {
    let executions = Arc::new(AtomicI32::new(0));
    let s = start_tool_approval_server(approval_team(&executions), memory_store(), false).await;

    let res = s
        .client
        .send(text_message("", "run the tool"))
        .await
        .unwrap();
    if let SendMessageResult::Task(task) = res {
        assert_ne!(
            task.status.state,
            TaskState::InputRequired,
            "no flag must never park in INPUT_REQUIRED"
        );
    }
    assert_eq!(
        executions.load(Ordering::SeqCst),
        0,
        "denied tool must not run"
    );
}

// ---------------------------------------------------------------------------
// approval_flow_test.go.

// Go TestServer_ToolApproval_OtherTaskInContextCannotTakeApproval
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_other_task_in_context_cannot_take_approval() {
    let executions = Arc::new(AtomicI32::new(0));
    let s = start_tool_approval_server(approval_team(&executions), memory_store(), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let want = format!(
        "task {} is waiting for tool approval in this context; reply with its taskId or cancel it",
        task.id
    );

    require_invalid_params(
        s.client
            .send(text_message(&task.context_id, "reject it"))
            .await,
        &want,
    );
    let mut stray = answer(&task, &call_id, json!({"decision": "approve"}));
    stray.task_id = String::new();
    require_invalid_params(s.client.send(stray).await, &want);

    let done = as_task(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "approve"})))
            .await
            .unwrap(),
    );
    assert_eq!(done.status.state, TaskState::Completed);
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

// Go TestServer_ToolApproval_LateReplyFailsWithoutModelCall
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_late_reply_fails_without_model_call() {
    let executions = Arc::new(AtomicI32::new(0));
    let (team, provider) = approval_team_with(
        approval_canary_tool(&executions),
        vec![tool_call_stream("approval_canary"), stop_stream()],
    );
    let reg = ApprovalRegistry::new(CancellationToken::new(), true);
    let s = start_approval_server(team, memory_store(), with_registry(&reg)).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let calls_before = provider.calls();
    let lost = reg.take(&task.id, &call_id).expect("parked run");
    reg.cancel_and_drain(&lost).await;

    let failed = as_task(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "approve"})))
            .await
            .unwrap(),
    );
    assert_eq!(failed.status.state, TaskState::Failed);
    assert_eq!(
        provider.calls(),
        calls_before,
        "a late reply must not call the model"
    );
    assert_eq!(
        executions.load(Ordering::SeqCst),
        0,
        "a late reply must not run the tool"
    );
}

// Go TestServer_ToolApproval_ExpiredApprovalFailsTask
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_expired_approval_fails_task() {
    let executions = Arc::new(AtomicI32::new(0));
    let (team, provider) = approval_team_with(
        approval_canary_tool(&executions),
        vec![tool_call_stream("approval_canary"), stop_stream()],
    );
    let reg = ApprovalRegistry::new(CancellationToken::new(), true);
    let s = start_approval_server(team, memory_store(), with_registry(&reg)).await;

    let (task, call_id, mut received, _hook) = paused_task_with_webhook(&s.client).await;
    let calls_before = provider.calls();
    assert!(
        reg.wait_settled(Duration::from_secs(30)).await,
        "pause handoff did not settle"
    );
    reg.evict_expired(Instant::now() + 2 * DEFAULT_APPROVAL_TTL)
        .await;

    let got = s.client.get_task(&task.id).await.unwrap();
    assert_eq!(got.status.state, TaskState::Failed);
    assert_eq!(status_text(&got), APPROVAL_EXPIRED_REASON);
    wait_push_state(&mut received, TaskState::Failed).await;

    let _ = s
        .client
        .send(answer(&task, &call_id, json!({"decision": "approve"})))
        .await;
    assert_eq!(
        provider.calls(),
        calls_before,
        "a late reply must not call the model"
    );
    assert_eq!(
        executions.load(Ordering::SeqCst),
        0,
        "a late reply must not run the tool"
    );
}

// Go TestServer_ToolApproval_ShutdownFailsPausedTask: shutdown fails paused
// tasks and notifies their webhooks before returning.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_shutdown_fails_paused_task() {
    let executions = Arc::new(AtomicI32::new(0));
    let server_token = CancellationToken::new();
    let deps = new_test_task_deps();
    let reg = ApprovalRegistry::new(server_token.clone(), true);
    let s = start_approval_server_with(
        server_token.clone(),
        approval_team(&executions),
        memory_store(),
        deps.deps.clone(),
        with_registry(&reg),
    )
    .await;

    let (task, _, mut received, _hook) = paused_task_with_webhook(&s.client).await;
    server_token.cancel();
    reg.close().await;

    let stored = deps.deps.tasks.get(&anon(), &task.id).unwrap();
    assert_eq!(stored.task.status.state, TaskState::Failed);
    assert_eq!(status_text(&stored.task), APPROVAL_SHUTDOWN_REASON);
    wait_push_state(&mut received, TaskState::Failed).await;
    assert_eq!(executions.load(Ordering::SeqCst), 0);
}

/// Go `releasedDeps`: records the terminal write and webhook enqueue of a
/// failed task, and any that come after shutdown released the dependencies.
#[derive(Default)]
struct ReleasedDeps {
    released: AtomicBool,
    writes: AtomicI32,
    pushes: AtomicI32,
    late: AtomicI32,
}

impl ReleasedDeps {
    fn record(&self, n: &AtomicI32) {
        n.fetch_add(1, Ordering::SeqCst);
        if self.released.load(Ordering::SeqCst) {
            self.late.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Go `releasedTaskStore`.
struct ReleasedTaskStore {
    inner: Arc<dyn TaskStoreBackend>,
    deps: Arc<ReleasedDeps>,
}

impl TaskStoreBackend for ReleasedTaskStore {
    fn create(&self, ctx: &Ctxt, task: &Task) -> Result<TaskVersion, anyhow::Error> {
        self.inner.create(ctx, task)
    }

    fn get(&self, ctx: &Ctxt, task_id: &str) -> Result<StoredTask, anyhow::Error> {
        self.inner.get(ctx, task_id)
    }

    fn update(&self, ctx: &Ctxt, req: &UpdateRequest) -> Result<TaskVersion, anyhow::Error> {
        let v = self.inner.update(ctx, req);
        if v.is_ok() && req.task.status.state == TaskState::Failed {
            self.deps.record(&self.deps.writes);
        }
        v
    }

    fn list(&self, ctx: &Ctxt, req: &ListTasksRequest) -> Result<ListTasksResponse, anyhow::Error> {
        self.inner.list(ctx, req)
    }
}

/// Go `releasedPushSender`.
struct ReleasedPushSender {
    inner: Arc<dyn PushSenderBackend>,
    deps: Arc<ReleasedDeps>,
}

impl PushSenderBackend for ReleasedPushSender {
    fn send_push(&self, config: &PushConfig, event: StreamResponse) {
        if push_state(&event) == TaskState::Failed {
            self.deps.record(&self.deps.pushes);
        }
        self.inner.send_push(config, event);
    }
}

// Go TestServer_ToolApproval_ShutdownDuringPauseHandoff: shutdown landing
// between the park and the persisted INPUT_REQUIRED still fails the task and
// enqueues its webhook before close returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn server_tool_approval_shutdown_during_pause_handoff() {
    for (name, at) in [
        ("before park", ApprovalHookPoint::BeforePark),
        ("after park", ApprovalHookPoint::AfterPark),
    ] {
        let executions = Arc::new(AtomicI32::new(0));
        let base = new_test_task_deps();
        let gate = Arc::new(ReleasedDeps::default());
        let deps = TaskDeps {
            tasks: Arc::new(ReleasedTaskStore {
                inner: Arc::clone(&base.deps.tasks),
                deps: Arc::clone(&gate),
            }),
            push_configs: Arc::clone(&base.deps.push_configs),
            push_sender: Arc::new(ReleasedPushSender {
                inner: Arc::clone(&base.deps.push_sender),
                deps: Arc::clone(&gate),
            }),
        };
        // The registry shuts down while the HTTP server keeps serving the task.
        let reg = ApprovalRegistry::new(CancellationToken::new(), true);
        let (paused_tx, mut paused_rx) = mpsc::unbounded_channel::<TaskId>();
        let release = Arc::new(Gate::default());
        let hook_release = Arc::clone(&release);
        reg.set_hook(Arc::new(move |point, id| {
            if point == at {
                let _ = paused_tx.send(id.to_string());
                hook_release.wait(Duration::from_secs(60));
            }
        }));
        let s = start_approval_server_with(
            CancellationToken::new(),
            approval_team(&executions),
            memory_store(),
            deps.clone(),
            with_registry(&reg),
        )
        .await;

        let (url, mut received, _hook) = start_webhook().await;
        let client = s.client.clone();
        tokio::spawn(async move {
            let _ = client
                .send_message(with_push(text_message("", "run the tool"), &url))
                .await;
        });
        let task_id = recv_within(&mut paused_rx, "the run did not reach the pause").await;

        let closer = tokio::spawn({
            let reg = reg.clone();
            async move { reg.close().await }
        });
        tokio::time::timeout(WAIT, reg.done_token().cancelled())
            .await
            .unwrap_or_else(|_| panic!("{name}: shutdown did not release the parked runs"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !closer.is_finished(),
            "{name}: shutdown returned while the pause was still being handed off"
        );
        release.open();
        tokio::time::timeout(WAIT, closer)
            .await
            .unwrap_or_else(|_| panic!("{name}: shutdown did not stop the runtime"))
            .unwrap();
        gate.released.store(true, Ordering::SeqCst);

        // No polling: Run closes the sender and the store right after close.
        assert_eq!(
            gate.writes.load(Ordering::SeqCst),
            1,
            "{name}: the task must be failed before shutdown returns"
        );
        assert_eq!(
            gate.pushes.load(Ordering::SeqCst),
            1,
            "{name}: the failure webhook must be enqueued before shutdown returns"
        );
        let stored = deps.tasks.get(&anon(), &task_id).unwrap();
        assert_eq!(
            stored.task.status.state,
            TaskState::Failed,
            "{name}: the task must not stay waiting for an approval nobody can resume"
        );
        assert_eq!(status_text(&stored.task), APPROVAL_SHUTDOWN_REASON);
        wait_push_state(&mut received, TaskState::Failed).await;
        assert_eq!(
            gate.late.load(Ordering::SeqCst),
            0,
            "{name}: nothing may reach the stores after shutdown"
        );
        assert_eq!(executions.load(Ordering::SeqCst), 0);
    }
}

/// The blocking tool of Go `TestServer_ToolApproval_CancelStopsApprovedTool`.
struct BlockingHandler {
    started: CancellationToken,
    stopped: CancellationToken,
}

#[async_trait]
impl ToolHandler for BlockingHandler {
    async fn call(
        &self,
        ctx: &Context,
        _call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> CoreResult<ToolCallResult> {
        self.started.cancel();
        ctx.cancelled().await;
        self.stopped.cancel();
        Err(CoreError::Cancelled)
    }
}

// Go TestServer_ToolApproval_CancelStopsApprovedTool
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_cancel_stops_approved_tool() {
    let started = CancellationToken::new();
    let stopped = CancellationToken::new();
    let tool = Tool {
        name: "approval_canary".into(),
        parameters: json!({}),
        handler: Some(Arc::new(BlockingHandler {
            started: started.clone(),
            stopped: stopped.clone(),
        })),
        ..Default::default()
    };
    let (team, _) = approval_team_with(
        tool,
        vec![tool_call_stream("approval_canary"), stop_stream()],
    );
    let s = start_approval_server(
        team,
        memory_store(),
        RunOptions {
            tool_approval: true,
            ..Default::default()
        },
    )
    .await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let client = s.client.clone();
    let reply = answer(&task, &call_id, json!({"decision": "approve"}));
    tokio::spawn(async move {
        let _ = client.send(reply).await;
    });
    tokio::time::timeout(WAIT, started.cancelled())
        .await
        .expect("approved tool did not start");

    let canceled = tokio::time::timeout(WAIT, s.client.cancel_task(&task.id))
        .await
        .expect("cancel timed out");
    tokio::time::timeout(WAIT, stopped.cancelled())
        .await
        .expect("cancelling the task did not cancel the running tool");
    let canceled = canceled.unwrap();
    assert_eq!(canceled.status.state, TaskState::Canceled);
}

// Go TestServer_ToolApproval_ApproveInContextPersistsAcrossTurns
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_approve_in_context_persists_across_turns() {
    let executions = Arc::new(AtomicI32::new(0));
    let (team, _) = approval_team_with(
        approval_canary_tool(&executions),
        vec![
            tool_call_stream("approval_canary"),
            stop_stream(),
            tool_call_stream("approval_canary"),
            stop_stream(),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let s = start_tool_approval_server(team, sqlite_store(&dir), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let res = as_task(
        s.client
            .send(answer(
                &task,
                &call_id,
                json!({"decision": "approve-in-context"}),
            ))
            .await
            .unwrap(),
    );
    assert_eq!(res.status.state, TaskState::Completed);

    let second = as_task(send_text(&s.client, &task.context_id, "run it again").await);
    assert_eq!(
        second.status.state,
        TaskState::Completed,
        "the approved tool must not ask again"
    );
    assert_eq!(executions.load(Ordering::SeqCst), 2);
}

// Go TestServer_ToolApproval_ApproveIsOneShot
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_approve_is_one_shot() {
    let executions = Arc::new(AtomicI32::new(0));
    let (team, _) = approval_team_with(
        approval_canary_tool(&executions),
        vec![
            tool_call_stream("approval_canary"),
            stop_stream(),
            tool_call_stream("approval_canary"),
            stop_stream(),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let s = start_tool_approval_server(team, sqlite_store(&dir), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let res = as_task(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "approve"})))
            .await
            .unwrap(),
    );
    assert_eq!(res.status.state, TaskState::Completed);

    require_input_required(send_text(&s.client, &task.context_id, "run it again").await);
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

// Go TestServer_ToolApproval_ApproveInContextScopesShellToCommand (5 subcases)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_approve_in_context_scopes_shell_to_command() {
    for (next, allowed) in [
        (r#"{"cmd":"ls"}"#, true),
        (r#"{"cmd":"ls -la /tmp"}"#, true),
        (r#"{"cmd":"lsblk"}"#, false),
        (r#"{"cmd":"rm -rf /tmp/x"}"#, false),
        (r#"{"cmd":"ls && rm -rf ~"}"#, false),
    ] {
        let executions = Arc::new(AtomicI32::new(0));
        let mut shell = approval_canary_tool(&executions);
        shell.name = "shell".into();
        let (team, _) = approval_team_with(
            shell,
            vec![
                shell_call_stream(r#"{"cmd":"ls"}"#),
                stop_stream(),
                shell_call_stream(next),
                stop_stream(),
            ],
        );
        let dir = tempfile::tempdir().unwrap();
        let s = start_tool_approval_server(team, sqlite_store(&dir), true).await;

        let (task, call_id) = require_input_required(send_text(&s.client, "", "list files").await);
        let (_, grant) = approval_meta(&task).expect("extension metadata");
        assert_eq!(grant["grant"], json!("shell:cmd=ls*"), "{next}");
        assert_eq!(
            grant["grantLabel"],
            json!("allow ls* in this context"),
            "{next}"
        );

        let res = as_task(
            s.client
                .send(answer(
                    &task,
                    &call_id,
                    json!({"decision": "approve-in-context"}),
                ))
                .await
                .unwrap(),
        );
        assert_eq!(res.status.state, TaskState::Completed, "{next}");

        let again = send_text(&s.client, &task.context_id, "again").await;
        if allowed {
            assert_eq!(as_task(again).status.state, TaskState::Completed, "{next}");
            assert_eq!(executions.load(Ordering::SeqCst), 2, "{next}");
        } else {
            require_input_required(again);
            assert_eq!(executions.load(Ordering::SeqCst), 1, "{next}");
        }
    }
}

// Go TestServer_ToolApproval_TextBeforeApprovalIsKept
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_text_before_approval_is_kept() {
    let executions = Arc::new(AtomicI32::new(0));
    let (team, _) = approval_team_with(
        approval_canary_tool(&executions),
        vec![
            text_then_tool_call_stream("Checking first.", "approval_canary"),
            answer_stream("All done."),
        ],
    );
    let s = start_tool_approval_server(team, memory_store(), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let done = as_task(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "approve"})))
            .await
            .unwrap(),
    );
    assert_eq!(done.status.state, TaskState::Completed);
    let text: String = done
        .artifacts
        .iter()
        .flat_map(|a| a.parts.iter().map(Part::text_content))
        .collect();
    assert!(text.contains("Checking first."), "{text}");
    assert!(text.contains("All done."), "{text}");
}

// Go TestServer_ToolApproval_InvalidDecisionKeepsTaskWaiting
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_invalid_decision_keeps_task_waiting() {
    let executions = Arc::new(AtomicI32::new(0));
    let s = start_tool_approval_server(approval_team(&executions), memory_store(), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let before = s.client.get_task(&task.id).await.unwrap();

    require_invalid_params(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "maybe"})))
            .await,
        "decision 'maybe' not allowed; expected [approve, approve-in-context, reject]",
    );
    require_invalid_params(
        s.client
            .send(answer(
                &task,
                &call_id,
                json!({"decision": "reject", "reason": 123}),
            ))
            .await,
        "reason must be a string",
    );

    let after = s.client.get_task(&task.id).await.unwrap();
    assert_eq!(after.status.state, TaskState::InputRequired);
    assert_eq!(
        after.history.len(),
        before.history.len(),
        "a rejected reply must not be recorded"
    );

    let done = as_task(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "approve"})))
            .await
            .unwrap(),
    );
    assert_eq!(done.status.state, TaskState::Completed);
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

async fn fetch_card(addr: &str) -> AgentCard {
    test_http()
        .get(format!("http://{addr}/.well-known/agent-card.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

// Go TestServer_ToolApproval_Extension ("disabled" + "enabled" subtests)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_extension() {
    // disabled
    {
        let executions = Arc::new(AtomicI32::new(0));
        let s = start_approval_server(
            approval_team(&executions),
            memory_store(),
            RunOptions::default(),
        )
        .await;
        assert!(fetch_card(&s.addr).await.capabilities.extensions.is_empty());
    }
    // enabled
    let executions = Arc::new(AtomicI32::new(0));
    let s = start_tool_approval_server(approval_team(&executions), memory_store(), true).await;
    let exts = fetch_card(&s.addr).await.capabilities.extensions;
    assert_eq!(exts.len(), 1);
    assert_eq!(exts[0].uri, TOOL_APPROVAL_EXTENSION_URI);
    assert!(!exts[0].required);

    let (task, _) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let (_, meta) =
        approval_meta(&task).expect("the pending call must carry the extension metadata");
    assert_eq!(
        meta["prompt"],
        json!(r#"Tool "approval_canary" requires approval"#)
    );
    let decision = &meta["responseSchema"]["properties"]["decision"];
    assert_eq!(
        decision["enum"],
        json!(["approve", "approve-in-context", "reject"])
    );
    assert_eq!(meta["grant"], json!("approval_canary"));
    assert_eq!(
        meta["grantLabel"],
        json!("allow approval_canary in this context")
    );
    assert!(
        !meta.contains_key("rawArguments"),
        "decoded args are already in data.args"
    );
}

// Go TestServer_ToolApproval_MalformedArgsAreShown
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_malformed_args_are_shown() {
    const RAW: &str = r#"{"path": "a.txt", "edits": [{"oldText": "a", "newText": "b"}]"#;
    let executions = Arc::new(AtomicI32::new(0));
    let (team, _) = approval_team_with(
        approval_canary_tool(&executions),
        vec![
            call_stream("tool-call", "approval_canary", RAW),
            stop_stream(),
        ],
    );
    let s = start_tool_approval_server(team, memory_store(), true).await;

    let (task, _) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let (data, meta) = approval_meta(&task).expect("extension metadata");
    assert!(data.get("args").is_none(), "{data}");
    assert_eq!(meta["rawArguments"], json!(RAW));
}

// Go TestServer_ToolApproval_RawArgsNotCarriedToNextPause
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_raw_args_not_carried_to_next_pause() {
    const RAW: &str = r#"{"path": "a.txt""#;
    let executions = Arc::new(AtomicI32::new(0));
    let (team, _) = approval_team_with(
        approval_canary_tool(&executions),
        vec![
            call_stream("call-1", "approval_canary", RAW),
            call_stream("call-2", "approval_canary", r#"{"path": "b.txt"}"#),
            stop_stream(),
        ],
    );
    let s = start_tool_approval_server(team, memory_store(), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    assert_eq!(call_id, "call-1");
    let (_, meta) = approval_meta(&task).expect("extension metadata");
    assert_eq!(meta["rawArguments"], json!(RAW));

    let res = s
        .client
        .send(answer(&task, &call_id, json!({"decision": "approve"})))
        .await
        .unwrap();
    let (next, call_id) = require_input_required(res);
    assert_eq!(next.id, task.id);
    assert_eq!(call_id, "call-2");
    let (data, meta) = approval_meta(&next).expect("extension metadata");
    assert!(
        !meta.contains_key("rawArguments"),
        "the previous call's arguments must not be shown"
    );
    assert_eq!(data["args"], json!({"path": "b.txt"}));
}

// Go TestServer_ToolApproval_ApproveToolSurvivesRestart
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_approve_tool_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let executions = Arc::new(AtomicI32::new(0));
    let (team, _) = approval_team_with(
        approval_canary_tool(&executions),
        vec![tool_call_stream("approval_canary"), stop_stream()],
    );
    let server_token = CancellationToken::new();
    let store = sqlite_store(&dir);
    let s = start_approval_server_ctx(
        server_token.clone(),
        team,
        store.clone(),
        RunOptions {
            tool_approval: true,
            ..Default::default()
        },
    )
    .await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let res = as_task(
        s.client
            .send(answer(
                &task,
                &call_id,
                json!({"decision": "approve-in-context"}),
            ))
            .await
            .unwrap(),
    );
    assert_eq!(res.status.state, TaskState::Completed);
    server_token.cancel();
    store.close().await.unwrap();
    drop(s);

    let (team2, _) = approval_team_with(
        approval_canary_tool(&executions),
        vec![tool_call_stream("approval_canary"), stop_stream()],
    );
    let restarted = sqlite_store(&dir);
    let s2 = start_tool_approval_server(team2, restarted.clone(), true).await;

    let second = as_task(send_text(&s2.client, &task.context_id, "run it again").await);
    assert_eq!(
        second.status.state,
        TaskState::Completed,
        "the grant must survive a restart"
    );
    assert_eq!(executions.load(Ordering::SeqCst), 2);
    restarted.close().await.unwrap();
}

async fn wait_task_visible(client: &A2aClient, task_id: &str) {
    // The task is stored with the execution's first event; a client can only
    // cancel a task it has seen.
    assert!(
        eventually(WAIT, Duration::from_millis(5), || async {
            client.get_task(task_id).await.is_ok()
        })
        .await,
        "task {task_id} never became visible"
    );
}

// Go TestServer_ToolApproval_CancelDuringPauseHandoff (3 subcases): a
// CancelTask racing the pause leaves a terminal task and no parked run.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn server_tool_approval_cancel_during_pause_handoff() {
    for (name, at) in [
        ("before park", ApprovalHookPoint::BeforePark),
        ("after park", ApprovalHookPoint::AfterPark),
        ("after publish", ApprovalHookPoint::AfterFinalEvent),
    ] {
        let executions = Arc::new(AtomicI32::new(0));
        let reg = ApprovalRegistry::new(CancellationToken::new(), true);
        let (paused_tx, mut paused_rx) = mpsc::unbounded_channel::<TaskId>();
        let release = Arc::new(Gate::default());
        let final_handled = Arc::new(Gate::default());
        let (hook_release, hook_final) = (Arc::clone(&release), Arc::clone(&final_handled));
        reg.set_hook(Arc::new(move |point, id| {
            if point == at {
                let _ = paused_tx.send(id.to_string());
                hook_release.wait(Duration::from_secs(60));
            } else if point == ApprovalHookPoint::BeforeCancelEvent {
                // Let the execution reach its final event before CANCELED is
                // emitted: the order a2a-go cannot recover from on its own.
                hook_release.open();
                if at != ApprovalHookPoint::AfterFinalEvent {
                    hook_final.wait(WAIT);
                }
            }
            if point == ApprovalHookPoint::AfterFinalEvent {
                hook_final.open();
            }
        }));
        let s = start_approval_server(
            approval_team(&executions),
            memory_store(),
            with_registry(&reg),
        )
        .await;

        let client = s.client.clone();
        tokio::spawn(async move {
            let _ = client.send(text_message("", "run the tool")).await;
        });
        let task_id = recv_within(&mut paused_rx, "the run did not reach the pause").await;

        wait_task_visible(&s.client, &task_id).await;
        let canceled = tokio::time::timeout(WAIT, s.client.cancel_task(&task_id))
            .await
            .unwrap_or_else(|_| panic!("{name}: cancel timed out"))
            .unwrap_or_else(|e| panic!("{name}: the cancel request canceled the task: {e:?}"));
        assert_eq!(canceled.status.state, TaskState::Canceled, "{name}");
        assert_eq!(canceled.id, task_id, "{name}");

        let got = s.client.get_task(&task_id).await.unwrap();
        assert_eq!(got.status.state, TaskState::Canceled, "{name}");
        assert!(
            reg.pending(&task_id).is_none(),
            "{name}: no run may stay parked for a canceled task"
        );
        assert!(
            reg.pending_in_context(&got.context_id).is_none(),
            "{name}: a canceled task must not hold its context"
        );
        assert!(
            reg.wait_idle(WAIT).await,
            "{name}: the runtime of the canceled task is still running"
        );
        assert_eq!(executions.load(Ordering::SeqCst), 0, "{name}");
    }
}

// Go TestServer_ToolApproval_CancelAfterPublishReportsCanceled (3 subcases):
// every CancelTask losing the race to INPUT_REQUIRED reports the CANCELED
// task its cleanup persisted.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn server_tool_approval_cancel_after_publish_reports_canceled() {
    for (name, pipe_closed, callers) in [
        ("pipe closed before the cancel write", true, 1usize),
        ("callers share the cancellation", false, 2),
        ("callers share a cancellation on a closed pipe", true, 2),
    ] {
        let executions = Arc::new(AtomicI32::new(0));
        let reg = ApprovalRegistry::new(CancellationToken::new(), true);
        let (paused_tx, mut paused_rx) = mpsc::unbounded_channel::<TaskId>();
        let release = Arc::new(Gate::default());
        let client_cell: Arc<OnceLock<A2aClient>> = Arc::new(OnceLock::new());
        let pending_run: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));

        let hook_reg = reg.clone();
        let (hook_release, hook_client, hook_pending) = (
            Arc::clone(&release),
            Arc::clone(&client_cell),
            Arc::clone(&pending_run),
        );
        reg.set_hook(Arc::new(move |point, id| match point {
            ApprovalHookPoint::AfterFinalEvent => {
                let _ = paused_tx.send(id.to_string());
                hook_release.wait(Duration::from_secs(60));
            }
            ApprovalHookPoint::BeforeCancelEvent => {
                let handle = tokio::runtime::Handle::current();
                if callers > 1 {
                    let joined = tokio::task::block_in_place(|| {
                        handle.block_on(eventually(WAIT, Duration::from_millis(1), || {
                            let reg = hook_reg.clone();
                            let id = id.to_string();
                            async move { reg.cancel_calls(&id) == callers }
                        }))
                    });
                    assert!(joined, "cancel calls never reached {callers}");
                    // a2a-go joins them to this cancellation without a signal.
                    std::thread::sleep(Duration::from_millis(50));
                }
                if !pipe_closed {
                    // The execution keeps its pipe until the cancel event is
                    // written (AfterCancelEvent): the result is INPUT_REQUIRED.
                    return;
                }
                hook_release.open();
                // A follow-up is answered with "cancelation is in progress"
                // only once the execution is gone and its pipe closed.
                let (context_id, call_id) = hook_pending.lock().unwrap().clone().expect("pending run");
                let reply = answer_tool_call(id, &context_id, &call_id, json!({"decision": "approve"}));
                let client = hook_client.get().expect("client").clone();
                let rejected = tokio::task::block_in_place(|| {
                    handle.block_on(eventually(WAIT, Duration::from_millis(5), || {
                        let client = client.clone();
                        let reply = reply.clone();
                        async move {
                            matches!(client.send(reply).await,
                                Err(e) if e.display_message().contains("cancelation is in progress"))
                        }
                    }))
                });
                assert!(rejected, "the follow-up was never rejected as in-progress cancelation");
            }
            ApprovalHookPoint::AfterCancelEvent if !pipe_closed => hook_release.open(),
            _ => {}
        }));
        let s = start_approval_server(
            approval_team(&executions),
            memory_store(),
            with_registry(&reg),
        )
        .await;
        let _ = client_cell.set(s.client.clone());

        let client = s.client.clone();
        tokio::spawn(async move {
            let _ = client.send(text_message("", "run the tool")).await;
        });
        let task_id = recv_within(&mut paused_rx, "the run did not publish INPUT_REQUIRED").await;
        let run = reg.pending(&task_id).expect("parked run");
        *pending_run.lock().unwrap() = Some((run.context_id.clone(), run.call_id.clone()));
        wait_task_visible(&s.client, &task_id).await;

        let mut joins = Vec::new();
        for _ in 0..callers {
            let client = s.client.clone();
            let id = task_id.clone();
            joins.push(tokio::spawn(async move { client.cancel_task(&id).await }));
        }
        for join in joins {
            let task = tokio::time::timeout(Duration::from_secs(20), join)
                .await
                .unwrap_or_else(|_| panic!("{name}: cancel timed out"))
                .unwrap()
                .unwrap_or_else(|e| {
                    panic!("{name}: every cancel request canceled the task: {e:?}")
                });
            assert_eq!(task.status.state, TaskState::Canceled, "{name}");
            assert_eq!(task.id, task_id, "{name}");
        }

        let got = s.client.get_task(&task_id).await.unwrap();
        assert_eq!(got.status.state, TaskState::Canceled, "{name}");
        assert!(reg.pending(&task_id).is_none(), "{name}");
        let (canceled_empty, calls_empty) = reg.cancel_state_empty();
        assert!(
            canceled_empty,
            "{name}: the fallback is dropped once its requests end"
        );
        assert!(calls_empty, "{name}");
        assert_eq!(executions.load(Ordering::SeqCst), 0, "{name}");
    }
}

// Go TestServer_ToolApproval_NullPartKeepsTaskWaiting: a JSON null part is
// rejected with -32602 and the task keeps waiting.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_null_part_keeps_task_waiting() {
    let executions = Arc::new(AtomicI32::new(0));
    let s = start_tool_approval_server(approval_team(&executions), memory_store(), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run the tool").await);
    let before = s.client.get_task(&task.id).await.unwrap();

    let mut msg =
        serde_json::to_value(answer(&task, &call_id, json!({"decision": "approve"}))).unwrap();
    let valid_part = msg["parts"][0].clone();
    for parts in [json!([null]), json!([null, valid_part])] {
        msg["parts"] = parts.clone();
        let body =
            json!({"jsonrpc": "2.0", "id": 1, "method": "SendMessage", "params": {"message": msg}});
        let rpc: Value = test_http()
            .post(&s.client.url)
            .json(&body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let code = rpc["error"]["code"].as_i64();
        assert_eq!(code, Some(-32602), "parts {parts} must be rejected: {rpc}");
    }

    let after = s.client.get_task(&task.id).await.unwrap();
    assert_eq!(after.status.state, TaskState::InputRequired);
    assert_eq!(
        after.history.len(),
        before.history.len(),
        "a rejected reply must not be recorded"
    );

    let done = as_task(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "approve"})))
            .await
            .unwrap(),
    );
    assert_eq!(done.status.state, TaskState::Completed);
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

// Go TestServer_ToolApproval_UnscopableCommandLeavesNoToolGrant
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_tool_approval_unscopable_command_leaves_no_tool_grant() {
    let executions = Arc::new(AtomicI32::new(0));
    let mut shell = approval_canary_tool(&executions);
    shell.name = "shell".into();
    let (team, _) = approval_team_with(
        shell,
        vec![
            shell_call_stream(r#"{"cmd":""}"#),
            stop_stream(),
            shell_call_stream(r#"{"cmd":"rm -rf /tmp/x"}"#),
            stop_stream(),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let store = sqlite_store(&dir);
    let s = start_tool_approval_server(team, store.clone(), true).await;

    let (task, call_id) = require_input_required(send_text(&s.client, "", "run something").await);
    let (_, meta) = approval_meta(&task).expect("extension metadata");
    assert!(!meta.contains_key("grant"));
    assert!(!meta.contains_key("grantLabel"));
    assert_eq!(
        meta["responseSchema"]["properties"]["decision"]["enum"],
        json!(["approve", "reject"])
    );

    require_invalid_params(
        s.client
            .send(answer(
                &task,
                &call_id,
                json!({"decision": "approve-in-context"}),
            ))
            .await,
        "decision 'approve-in-context' not allowed; expected [approve, reject]",
    );
    let res = as_task(
        s.client
            .send(answer(&task, &call_id, json!({"decision": "approve"})))
            .await
            .unwrap(),
    );
    assert_eq!(res.status.state, TaskState::Completed);

    let stored = store
        .get_session_by_origin(&task.context_id, "a2a")
        .await
        .unwrap();
    if let Some(perms) = &stored.permissions {
        assert!(
            !perms.allow.iter().any(|p| p == "shell"),
            "{:?}",
            perms.allow
        );
    }

    require_input_required(send_text(&s.client, &task.context_id, "again").await);
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "a later command must ask again"
    );
}
