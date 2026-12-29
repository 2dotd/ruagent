//! Tests for the prompt/turn layer (prompt.rs).
//!
//! Go counterparts (pkg/acp/runagent_test.go, pkg/acp/authentication_test.go):
//! - `TestRunAgent_EmitsAvailableCommandsFirst` (:656)
//! - `TestRunAgent_StreamsAssistantAndDiagnosticEvents` (:670)
//! - `TestRunAgent_SessionTitleUpdate` (:703)
//! - `TestRunAgent_TokenUsageUpdates` with/without cost and nil usage (:722)
//! - `TestRunAgent_SendUpdateFailureStopsRun` (:1316)
//! - `TestRunAgent_AvailableCommandsFailureIsNonFatal` (:1341)
//! - `TestRunAgent_ContextCancellationStopsEventLoop` (:1364)
//! - `TestPromptReplacementCancelsQueuedTurnWithoutSideEffects` (:272)
//! - `TestPromptRejectsCanceledContextBeforeAdmission` (:321)
//! - `TestACPAuthenticationWire` (authentication_test.go:337)
//! - steering_test.go: `TestInitializeAdvertisesSteering` (:97),
//!   `TestSteerRejectsInvalidRequests` (:109),
//!   `TestSteerInjectsIntoRunningTurn` (:127), `TestSteerWhileIdleStartsTurn`
//!   (:150), `TestSteerWhileIdleWithPromptRequired` (:171) — here because
//!   they share this file's prompt fixture; the pure steering tests stay in
//!   steering_tests.rs. Go's `synctest.Wait` becomes a bounded poll.
//! - Rust-only addition: the initialize → session/new → session/prompt pipe
//!   flow against a fake provider (Go's pipe-level coverage lives in the SDK
//!   connection tests; this pins the acp wiring end to end).
//!
//! Deviations:
//! - Go's `fakeRuntime`/`blockingPromptRuntime` channels become unbounded
//!   mpsc channels (the test side owns the receivers); the pre-filled
//!   closed-channel trick becomes `drop(tx)` after enqueue, keeping the
//!   no-producer-leak property.
//! - Go observes "no side effects" for the replaced prompt through the peer
//!   responder's recorded `ReadTextFile` requests; the Rust peer captures
//!   the agent's outbound lines, so a stray `fs/read_text_file` request
//!   would surface in the captured stream (asserted quiet).
//! - Go's `runtime.SessionTitle` has no Rust constructor (the variant's
//!   fields are private to the runtime crate), so the title event is built
//!   through the event's serde wire shape with Version/Source unset, like
//!   Go's constructor.
//! - Go's nil-usage token event is unrepresentable (value `Usage`); the
//!   default-`Usage` event exercises the same observable outcome — no
//!   update emitted (usage.rs module docs).

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::chat::MessageRole;
use ruagent_core::Context;
use ruagent_runtime::agent::Agent as RuntimeAgent;
use ruagent_runtime::runtime::{CurrentAgentInfo, ElicitationAction, EventSink, Runtime};
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Message, Session as RuntimeSession, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_runtime::testutil::{FakeProvider, StreamBuilder};
use ruagent_teamloader::loader::LoadResult;
use serde_json::{json, Value};
use tokio::io::{
    duplex, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, BufWriter, DuplexStream,
};
use tokio::sync::mpsc;

use crate::sdk::agent::Agent as SdkAgent;
use crate::sdk::types_gen::{
    CancelNotification, ContentBlockResourceLink, InitializeRequest, PromptRequest,
};
use crate::steering::TurnSteering;
use crate::usage::UsageTracker;

use super::*;

/// Go `testSessionID` (runagent_test.go:41).
const TEST_SESSION_ID: &str = "acp-test-session";

/// Generous per-line grace: updates are written synchronously during the
/// run, so this only absorbs task scheduling.
const LINE_TIMEOUT: Duration = Duration::from_secs(5);

/// Short grace for "nothing more arrives" checks.
const QUIET_TIMEOUT: Duration = Duration::from_millis(150);

// ---------------------------------------------------------------------------
// Fixtures (mirroring agent_tests' helpers, which are private to that module)
// ---------------------------------------------------------------------------

/// Go `session.NewInMemorySessionStore()`.
fn mem_store() -> Arc<InMemorySessionStore> {
    Arc::new(InMemorySessionStore::new())
}

/// A minimal fixture team for the load_team seam.
fn fixture_team() -> Arc<Team> {
    let prov = FakeProvider::with_stream("test/mock-model", StreamBuilder::new());
    let root = RuntimeAgent::builder("root", "You are a test agent")
        .with_model(prov)
        .build();
    Arc::new(Team::new(vec![root]))
}

/// Go `teamloader.LoadResult` wrapping the fixture team.
fn fixture_load_result(team: Arc<Team>) -> LoadResult {
    LoadResult {
        team: Some(team),
        models: Default::default(),
        providers: Default::default(),
        provider_registry: ruagent_model::provider::factory::Registry::new(Default::default()),
        agent_default_models: Default::default(),
        budget: None,
        budgets: Default::default(),
        agent_budgets: Default::default(),
        encrypted_config: String::new(),
    }
}

/// Go `initializedAuthAgent` (authentication_test.go:35-43): an initialized
/// agent — the fixture team loads, so Initialize succeeds.
fn initialized_agent() -> Agent {
    Agent::new(None, Default::default(), mem_store()).with_load_team(|_ctx, _working_dir| {
        let team = fixture_team();
        async move { Ok(fixture_load_result(team)) }
    })
}

// ---------------------------------------------------------------------------
// fakeRuntime (runagent_test.go:46-141)
// ---------------------------------------------------------------------------

/// Go `fakeRuntime`: a minimal [`Runtime`] for driving `runAgent` —
/// `run_stream` replays the configured events and `resume` records the
/// requests it receives.
struct FakeRuntime {
    events: Vec<Event>,
    /// Go `onRunStream`: runs synchronously when `run_stream` is called,
    /// before any event is delivered (e.g. to cancel the turn context).
    on_run_stream: Option<Arc<dyn Fn() + Send + Sync>>,
    resume_calls: Mutex<Vec<ResumeRequest>>,
}

impl FakeRuntime {
    /// Go `resumeRequests` (runagent_test.go:78-82).
    fn resume_requests(&self) -> Vec<ResumeRequest> {
        self.resume_calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl Runtime for FakeRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo::default()
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        "fake".to_string()
    }
    fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {}
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, _ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        if let Some(hook) = &self.on_run_stream {
            hook();
        }
        // Go: a pre-filled buffered channel, closed immediately, so no
        // producer goroutine can leak when runAgent returns before draining
        // all events. The unbounded channel's `drop(tx)` is the close.
        let (tx, rx) = mpsc::unbounded_channel();
        for event in &self.events {
            let _ = tx.send(event.clone());
        }
        drop(tx);
        rx
    }
    async fn run(
        &self,
        _ctx: &Context,
        _sess: SharedSession,
    ) -> ruagent_core::Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, req: ResumeRequest) {
        self.resume_calls.lock().unwrap().push(req);
    }
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// blockingPromptRuntime (runagent_test.go:143-175)
// ---------------------------------------------------------------------------

/// The atomic counters shared between a [`BlockingRuntime`] and its
/// run_stream tasks (Go's embedded atomics).
#[derive(Default)]
struct BlockingCounters {
    /// Go `calls`.
    calls: AtomicI64,
    /// Go `active`.
    active: AtomicI64,
    /// Go `max`: peak simultaneous run_stream calls.
    max: AtomicI64,
}

/// Go `blockingPromptRuntime` (runagent_test.go:143-175): each `run_stream`
/// call blocks until the run context is cancelled; the first call
/// additionally signals cancellation and waits for an explicit release
/// before closing the event stream.
struct BlockingRuntime {
    counters: Arc<BlockingCounters>,
    /// Go `started`: the call number of every `run_stream` invocation.
    started_tx: mpsc::UnboundedSender<i64>,
    /// Go `firstCanceled`: fires when the first call's context is cancelled.
    first_canceled_tx: Option<mpsc::UnboundedSender<()>>,
    /// Go `releaseFirst`: the test releases the first call through this.
    release_rx: Mutex<Option<mpsc::UnboundedReceiver<()>>>,
}

impl BlockingRuntime {
    /// Go `rt.calls.Load()`.
    fn calls(&self) -> i64 {
        self.counters.calls.load(Ordering::SeqCst)
    }
    /// Go `rt.max.Load()`.
    fn max(&self) -> i64 {
        self.counters.max.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Runtime for BlockingRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo::default()
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        "fake".to_string()
    }
    fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {}
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, ctx: &Context, _sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let call = self.counters.calls.fetch_add(1, Ordering::SeqCst) + 1;
        let current = self.counters.active.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self
            .counters
            .max
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |old| {
                (current > old).then_some(current)
            });
        let _ = self.started_tx.send(call);
        let (tx, rx) = mpsc::unbounded_channel::<Event>();
        let ctx = ctx.clone();
        let counters = Arc::clone(&self.counters);
        let first_canceled_tx = self.first_canceled_tx.clone();
        // Go: only `call == 1` waits for the release; take the receiver so
        // later calls close on cancellation alone.
        let release_rx = if call == 1 {
            self.release_rx.lock().unwrap().take()
        } else {
            None
        };
        tokio::spawn(async move {
            ctx.cancel.cancelled().await;
            if let Some(tx) = first_canceled_tx {
                let _ = tx.send(());
            }
            if call == 1 {
                if let Some(mut rx) = release_rx {
                    let _ = rx.recv().await;
                }
            }
            counters.active.fetch_sub(1, Ordering::SeqCst);
            // Dropping the sender closes the event stream (Go's `close(ch)`).
            drop(tx);
        });
        rx
    }
    async fn run(
        &self,
        _ctx: &Context,
        _sess: SharedSession,
    ) -> ruagent_core::Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Session / fixture construction
// ---------------------------------------------------------------------------

/// Go `newPromptTestAgent`'s session (runagent_test.go:181-183): mirrors the
/// production construction site (agent.rs `new_session`) with an injectable
/// runtime — the Rust shape of Go's `rt runtime.Runtime` field.
fn build_session(runtime: Option<Arc<dyn Runtime>>) -> Arc<Session> {
    let shared = RuntimeSession::new().with_id(TEST_SESSION_ID).shared();
    Arc::new(Session {
        id: TEST_SESSION_ID.to_string(),
        shared_session: shared,
        runtime,
        team: None,
        client_mcp: Arc::new(crate::mcp::ClientMCPTools::default()),
        working_dir: String::new(),
        additional_dirs: Mutex::new(Vec::new()),
        closed: AtomicBool::new(false),
        turns: Arc::new(tokio::sync::Semaphore::new(1)),
        turn_cancel: Mutex::new(None),
        generation: AtomicU64::new(0),
        steering: Mutex::new(TurnSteering::new()),
        loading: AtomicBool::new(false),
        failed: Mutex::new(None),
        turn_lock: Mutex::new(()),
        usage: Mutex::new(UsageTracker::new(TEST_SESSION_ID)),
        title_order: Mutex::new(TitleOrder::default()),
        command_lock: tokio::sync::Mutex::new(()),
        config: Default::default(),
        terminals: None,
    })
}

/// Go `runAgentFixture` (runagent_test.go:563-611): an agent wired to a peer
/// over duplex pipes. Go's `captureWriter` accumulates the agent's outbound
/// lines synchronously; here a reader task feeds them through a channel.
struct RunAgentFixture {
    agent: Arc<Agent>,
    sess: Arc<Session>,
    /// The agent's outbound JSON-RPC lines (Go `captureWriter.lines()`).
    lines: mpsc::UnboundedReceiver<String>,
    /// Kept alive: dropping it EOFs the agent's read side (Go's peerWriter).
    _peer_write: DuplexStream,
    _conn: Arc<AgentSideConnection>,
}

/// Go `captureWriter.failOn` (runagent_test.go:408-431): a writer wrapper
/// that fails the writes `fail_on` selects, by 1-based call count. Go's
/// `captureWriter.Write` counts one Write per outbound message; here the
/// count is `poll_write` calls — a duplex buffer absorbs a whole
/// notification per call, so the counts match. The connection boxes its
/// writer (`Box<dyn AsyncWrite>`), so only the fixture's construction
/// side changes.
struct FailOnWrite<W> {
    inner: W,
    writes: AtomicU64,
    fail_on: Arc<dyn Fn(u64) -> Option<std::io::Error> + Send + Sync>,
}

impl<W> FailOnWrite<W> {
    fn new(inner: W, fail_on: Arc<dyn Fn(u64) -> Option<std::io::Error> + Send + Sync>) -> Self {
        Self {
            inner,
            writes: AtomicU64::new(0),
            fail_on,
        }
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for FailOnWrite<W> {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        let n = this.writes.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(err) = (this.fail_on)(n) {
            return std::task::Poll::Ready(Err(err));
        }
        std::pin::Pin::new(&mut this.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

impl RunAgentFixture {
    fn new(rt: Arc<dyn Runtime>) -> Self {
        Self::with_write_failures(rt, None)
    }

    /// Go `newRunAgentFixture(t, rt, out)` with a `captureWriter.failOn`
    /// (runagent_test.go:563-611): `fail_on` receives the 1-based outbound
    /// write count and answers `Some(err)` to fail that write; `None`
    /// keeps the plain duplex writer.
    fn with_write_failures(
        rt: Arc<dyn Runtime>,
        fail_on: Option<Arc<dyn Fn(u64) -> Option<std::io::Error> + Send + Sync>>,
    ) -> Self {
        let agent = Arc::new(Agent::new(None, Default::default(), mem_store()));
        let sess = build_session(Some(rt));

        // Go: io.Pipe pair + NewAgentSideConnection(acpAgent, peer,
        // peerReader) + SetAgentConnection. The 2nd/3rd SDK arguments are
        // the agent's write side (peer output) and read side (peer input).
        let (agent_write, peer_read) = duplex(1 << 20);
        let (peer_write, agent_read) = duplex(1 << 20);
        let conn = match fail_on {
            None => Arc::new(AgentSideConnection::new(
                agent.clone(),
                agent_write,
                agent_read,
            )),
            Some(fail_on) => Arc::new(AgentSideConnection::new(
                agent.clone(),
                FailOnWrite::new(agent_write, fail_on),
                agent_read,
            )),
        };
        agent.set_agent_connection(&conn);

        let (tx, lines) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut reader = BufReader::new(peer_read);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim().to_string();
                        if line.is_empty() {
                            continue;
                        }
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        Self {
            agent,
            sess,
            lines,
            _peer_write: peer_write,
            _conn: conn,
        }
    }

    /// Go `sessionUpdates` (runagent_test.go:615-635): collect `count`
    /// session updates in emission order, asserting every line's envelope
    /// (jsonrpc 2.0, method `session/update`, this fixture's session id).
    async fn session_updates(&mut self, count: usize) -> Vec<Value> {
        let mut updates = Vec::with_capacity(count);
        for _ in 0..count {
            let line = tokio::time::timeout(LINE_TIMEOUT, self.lines.recv())
                .await
                .expect("update line within timeout")
                .expect("reader task alive");
            let msg: Value = serde_json::from_str(&line).expect("valid JSON-RPC line");
            assert_eq!(msg["jsonrpc"], "2.0");
            assert_eq!(msg["method"], "session/update");
            let params = &msg["params"];
            assert_eq!(params["sessionId"], TEST_SESSION_ID);
            updates.push(params["update"].clone());
        }
        updates
    }

    /// The captured stream went quiet: no further line arrives within the
    /// grace window. Go's synchronous captureWriter needs no such helper —
    /// this is the async-shaped equivalent of asserting the captured buffer
    /// holds exactly what was read (and, for the replacement test, that no
    /// stray `fs/read_text_file` request reached the peer).
    async fn expect_quiet(&mut self) {
        let got = tokio::time::timeout(QUIET_TIMEOUT, self.lines.recv()).await;
        assert!(got.is_err(), "unexpected extra outbound line: {got:?}");
    }
}

/// Go `newPromptTestAgent` (runagent_test.go:177-185): the fixture agent and
/// peer, with the test session registered under the test id.
fn new_prompt_test_agent(rt: Arc<dyn Runtime>) -> (Arc<Agent>, Arc<Session>, RunAgentFixture) {
    let fixture = RunAgentFixture::new(rt);
    let sess = Arc::clone(&fixture.sess);
    let agent = Arc::clone(&fixture.agent);
    fixture
        .agent
        .sessions
        .lock()
        .unwrap()
        .insert(TEST_SESSION_ID.to_string(), Arc::clone(&sess));
    (agent, sess, fixture)
}

/// Go `promptRequest` (runagent_test.go:187-192).
fn prompt_request(text: &str) -> PromptRequest {
    PromptRequest {
        meta: None,
        message_id: None,
        prompt: Some(vec![text_block(text)]),
        session_id: TEST_SESSION_ID.to_string(),
    }
}

/// The replacement test's second prompt (runagent_test.go:290-293): a
/// resource-link block instead of text.
fn resource_link_request(name: &str) -> PromptRequest {
    PromptRequest {
        meta: None,
        message_id: None,
        prompt: Some(vec![ContentBlock::ResourceLink(ContentBlockResourceLink {
            name: name.to_string(),
            r#type: "resource_link".to_string(),
            uri: name.to_string(),
            ..Default::default()
        })]),
        session_id: TEST_SESSION_ID.to_string(),
    }
}

/// Go `acpsdk.CancelNotification{SessionId: testSessionID}`.
fn cancel_notification() -> CancelNotification {
    CancelNotification {
        meta: None,
        session_id: TEST_SESSION_ID.to_string(),
    }
}

/// Go `promptAsync` (runagent_test.go:389-396): run the prompt on a task,
/// delivering the result through a channel.
fn prompt_async(
    agent: Arc<Agent>,
    req: PromptRequest,
) -> mpsc::UnboundedReceiver<Result<PromptResponse, RequestError>> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let result = agent.prompt(Context::background(), req).await;
        let _ = tx.send(result);
    });
    rx
}

/// Go `sessionUserMessages` (runagent_test.go:398-407).
fn user_messages(sess: &Session) -> Vec<String> {
    sess.shared_session
        .read()
        .unwrap()
        .get_all_messages()
        .iter()
        .filter(|item| item.message.role == MessageRole::User)
        .map(|item| item.message.content.clone())
        .collect()
}

/// Go `runtime.SessionTitle` (event.go:579-585): Version and Source stay
/// unset. The runtime crate exposes no constructor for the variant (its
/// fields are private), so the test builds it through the event's serde
/// wire shape.
fn session_title_event(session_id: &str, title: &str) -> Event {
    serde_json::from_value(json!({
        "type": "session_title",
        "agent_name": "root",
        "timestamp": "2026-01-01T00:00:00Z",
        "session_id": session_id,
        "title": title,
    }))
    .expect("session_title event decodes")
}

// ---------------------------------------------------------------------------
// Raw wire IO helpers (the client side of a duplex pair)
// ---------------------------------------------------------------------------

/// Write one JSON-RPC request line.
async fn send_request(writer: &mut BufWriter<DuplexStream>, id: i64, method: &str, params: Value) {
    let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    writer
        .write_all(line.to_string().as_bytes())
        .await
        .expect("write request");
    writer.write_all(b"\n").await.expect("write newline");
    writer.flush().await.expect("flush request");
}

/// Read one outbound line as a JSON value.
async fn read_message(reader: &mut BufReader<DuplexStream>) -> Value {
    let mut buf = Vec::new();
    let n = tokio::time::timeout(LINE_TIMEOUT, reader.read_until(b'\n', &mut buf))
        .await
        .expect("outbound line within timeout")
        .expect("read error");
    assert_ne!(n, 0, "connection closed before a line arrived");
    serde_json::from_str(std::str::from_utf8(&buf).expect("valid UTF-8").trim())
        .expect("valid JSON-RPC line")
}

/// Read responses/notifications until the one with `id` arrives; any other
/// line is returned discarded (notifications carry no id).
async fn next_response(reader: &mut BufReader<DuplexStream>, id: i64) -> Value {
    loop {
        let msg = read_message(reader).await;
        if msg.get("id").and_then(Value::as_i64) == Some(id) {
            return msg;
        }
    }
}

// ---------------------------------------------------------------------------
// Go runagent_test.go ports
// ---------------------------------------------------------------------------

/// Go `requireAvailableCommands` (runagent_test.go:637-646): the update is
/// an `available_commands_update` carrying exactly the two builtins (the
/// fakes' `CurrentAgentInfo` declares no configured commands).
fn assert_available_commands(update: &Value) {
    assert_eq!(update["sessionUpdate"], "available_commands_update");
    let names: Vec<&str> = update["availableCommands"]
        .as_array()
        .expect("availableCommands array")
        .iter()
        .map(|cmd| cmd["name"].as_str().expect("command name"))
        .collect();
    assert_eq!(names, ["compact", "usage"]);
}

/// Go `TestRunAgent_EmitsAvailableCommandsFirst` (runagent_test.go:656-668):
/// an empty event stream still emits the `availableCommands` update first.
#[tokio::test]
async fn run_agent_emits_available_commands_first() {
    let rt = Arc::new(FakeRuntime {
        events: Vec::new(),
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::new(Arc::clone(&rt) as Arc<dyn Runtime>);

    let result = fixture
        .agent
        .run_agent(&Context::background(), &fixture.sess)
        .await;
    assert!(result.is_ok(), "runAgent: {result:?}");

    let updates = fixture.session_updates(1).await;
    fixture.expect_quiet().await;
    assert_available_commands(&updates[0]);
}

/// Go `TestRunAgent_StreamsAssistantAndDiagnosticEvents`
/// (runagent_test.go:670-701): six updates, `availableCommands` first.
#[tokio::test]
async fn run_agent_streams_assistant_and_diagnostic_events() {
    let rt = Arc::new(FakeRuntime {
        events: vec![
            Event::agent_choice("root", TEST_SESSION_ID, "Hello", ""),
            Event::agent_choice_reasoning("root", TEST_SESSION_ID, "pondering", ""),
            Event::error_for_session("", "", "boom"),
            Event::warning("careful", "root"),
            Event::model_fallback("root", "gpt-5", "gpt-4o", "rate limited", 1, 3),
        ],
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::new(Arc::clone(&rt) as Arc<dyn Runtime>);

    let result = fixture
        .agent
        .run_agent(&Context::background(), &fixture.sess)
        .await;
    assert!(result.is_ok(), "runAgent: {result:?}");

    let updates = fixture.session_updates(6).await;
    fixture.expect_quiet().await;

    assert_available_commands(&updates[0]);

    assert_eq!(updates[1]["sessionUpdate"], "agent_message_chunk");
    assert_eq!(updates[1]["content"]["text"], "Hello");

    assert_eq!(updates[2]["sessionUpdate"], "agent_thought_chunk");
    assert_eq!(updates[2]["content"]["text"], "pondering");

    assert_eq!(updates[3]["sessionUpdate"], "agent_message_chunk");
    assert_eq!(updates[3]["content"]["text"], "\n\nError: boom\n");

    assert_eq!(updates[4]["sessionUpdate"], "agent_message_chunk");
    assert_eq!(updates[4]["content"]["text"], "\nWarning: careful\n");

    assert_eq!(updates[5]["sessionUpdate"], "agent_message_chunk");
    assert_eq!(
        updates[5]["content"]["text"],
        "\nModel gpt-5 failed, falling back to gpt-4o (rate limited)\n"
    );

    assert!(rt.resume_requests().is_empty());
}

/// Go `TestRunAgent_SessionTitleUpdate` (runagent_test.go:703-720): two
/// updates, the title at updates[1] (Go asserts the length and the title;
/// updates[0] is the `availableCommands` update).
#[tokio::test]
async fn run_agent_session_title_update() {
    let rt = Arc::new(FakeRuntime {
        events: vec![session_title_event(TEST_SESSION_ID, "Refactor plan")],
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::new(Arc::clone(&rt) as Arc<dyn Runtime>);

    let result = fixture
        .agent
        .run_agent(&Context::background(), &fixture.sess)
        .await;
    assert!(result.is_ok(), "runAgent: {result:?}");

    let updates = fixture.session_updates(2).await;
    fixture.expect_quiet().await;

    assert_eq!(updates[1]["sessionUpdate"], "session_info_update");
    assert_eq!(updates[1]["title"], "Refactor plan");
}

/// Go `TestRunAgent_TokenUsageUpdates/with_cost` (runagent_test.go:725-748):
/// two updates, the usage at updates[1].
#[tokio::test]
async fn run_agent_token_usage_with_cost() {
    let rt = Arc::new(FakeRuntime {
        events: vec![Event::token_usage(
            TEST_SESSION_ID,
            "root",
            Usage {
                context_length: 1234,
                context_limit: 200000,
                cost: 0.75,
                ..Default::default()
            },
        )],
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::new(Arc::clone(&rt) as Arc<dyn Runtime>);

    let result = fixture
        .agent
        .run_agent(&Context::background(), &fixture.sess)
        .await;
    assert!(result.is_ok(), "runAgent: {result:?}");

    let updates = fixture.session_updates(2).await;
    fixture.expect_quiet().await;

    assert_eq!(updates[1]["sessionUpdate"], "usage_update");
    assert_eq!(updates[1]["size"], 200000);
    assert_eq!(updates[1]["used"], 1234);
    assert_eq!(
        updates[1]["cost"],
        json!({"amount": 0.75, "currency": "USD"})
    );
}

/// Go `TestRunAgent_TokenUsageUpdates/without_cost` (runagent_test.go:750-771):
/// two updates, the usage at updates[1].
#[tokio::test]
async fn run_agent_token_usage_without_cost() {
    let rt = Arc::new(FakeRuntime {
        events: vec![Event::token_usage(
            TEST_SESSION_ID,
            "root",
            Usage {
                context_length: 42,
                context_limit: 1000,
                ..Default::default()
            },
        )],
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::new(Arc::clone(&rt) as Arc<dyn Runtime>);

    let result = fixture
        .agent
        .run_agent(&Context::background(), &fixture.sess)
        .await;
    assert!(result.is_ok(), "runAgent: {result:?}");

    let updates = fixture.session_updates(2).await;
    fixture.expect_quiet().await;

    assert_eq!(updates[1]["sessionUpdate"], "usage_update");
    assert_eq!(updates[1]["size"], 1000);
    assert_eq!(updates[1]["used"], 42);
    assert!(updates[1].get("cost").is_none());
}

/// Go `TestRunAgent_TokenUsageUpdates/nil usage emits nothing`
/// (runagent_test.go:773-788): exactly one update — the
/// `availableCommands`; the usage event emits nothing. Deviation (internal
/// only): Go's nil `*Usage` is the default-`Usage` event here (usage.rs
/// module docs) — `emit_usage` skips a non-positive context limit, so the
/// wire result is identical.
#[tokio::test]
async fn run_agent_nil_usage_emits_nothing() {
    let rt = Arc::new(FakeRuntime {
        events: vec![Event::token_usage(
            TEST_SESSION_ID,
            "root",
            Usage::default(),
        )],
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::new(Arc::clone(&rt) as Arc<dyn Runtime>);

    let result = fixture
        .agent
        .run_agent(&Context::background(), &fixture.sess)
        .await;
    assert!(result.is_ok(), "runAgent: {result:?}");

    let updates = fixture.session_updates(1).await;
    fixture.expect_quiet().await;
    assert_available_commands(&updates[0]);
}

/// Go `TestRunAgent_SendUpdateFailureStopsRun` (runagent_test.go:1316-1339):
/// the second outbound write fails ("peer gone") — the run aborts with the
/// writer's error; the first update (availableCommands) already reached the
/// client, the second event never does.
#[tokio::test]
async fn run_agent_send_update_failure_stops_run() {
    let rt = Arc::new(FakeRuntime {
        events: vec![
            Event::agent_choice("root", TEST_SESSION_ID, "one", ""),
            Event::agent_choice("root", TEST_SESSION_ID, "two", ""),
        ],
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::with_write_failures(
        Arc::clone(&rt) as Arc<dyn Runtime>,
        Some(Arc::new(|n| {
            (n >= 2).then(|| std::io::Error::other("peer gone"))
        })),
    );

    let result = fixture
        .agent
        .run_agent(&Context::background(), &fixture.sess)
        .await;
    let err = result.expect_err("a failed send stops the run");
    // Go: `ErrorContains(err, "peer gone")` — the writer's error rides the
    // internal error's `{"error": ...}` data.
    assert_eq!(
        err.data
            .as_ref()
            .and_then(|data| data.get("error"))
            .and_then(Value::as_str),
        Some("peer gone"),
        "send failure propagates: {err:?}"
    );

    let updates = fixture.session_updates(1).await;
    fixture.expect_quiet().await;
    assert_available_commands(&updates[0]);
}

/// Go `TestRunAgent_AvailableCommandsFailureIsNonFatal`
/// (runagent_test.go:1341-1362): the first write (the available-commands
/// emission) fails transiently — the run continues and the agent text still
/// reaches the client as the only update.
#[tokio::test]
async fn run_agent_available_commands_failure_is_non_fatal() {
    let rt = Arc::new(FakeRuntime {
        events: vec![Event::agent_choice("root", TEST_SESSION_ID, "hello", "")],
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::with_write_failures(
        Arc::clone(&rt) as Arc<dyn Runtime>,
        Some(Arc::new(|n| {
            (n == 1).then(|| std::io::Error::other("transient failure"))
        })),
    );

    let result = fixture
        .agent
        .run_agent(&Context::background(), &fixture.sess)
        .await;
    assert!(result.is_ok(), "runAgent: {result:?}");

    let updates = fixture.session_updates(1).await;
    fixture.expect_quiet().await;
    assert_eq!(updates[0]["sessionUpdate"], "agent_message_chunk");
    assert_eq!(updates[0]["content"]["text"], "hello");
}

/// Go `TestRunAgent_ContextCancellationStopsEventLoop`
/// (runagent_test.go:1364-1389): cancelling after the available-commands
/// emission but before the first event is consumed stops the loop with the
/// cancellation error; only the commands update reached the client and
/// nothing was resumed.
#[tokio::test]
async fn run_agent_context_cancellation_stops_event_loop() {
    let ctx = Context::background();
    let cancel_token = ctx.cancel.clone();
    let rt = Arc::new(FakeRuntime {
        events: vec![Event::agent_choice(
            "root",
            TEST_SESSION_ID,
            "never emitted",
            "",
        )],
        // Go: `rt.onRunStream = cancel` — cancel the turn after available
        // commands were emitted but before the first event is consumed.
        on_run_stream: Some(Arc::new(move || {
            cancel_token.cancel();
        })),
        resume_calls: Mutex::new(Vec::new()),
    });
    let mut fixture = RunAgentFixture::new(Arc::clone(&rt) as Arc<dyn Runtime>);

    let result = fixture.agent.run_agent(&ctx, &fixture.sess).await;
    let err = result.expect_err("cancellation stops the event loop");
    // Go: `ErrorIs(err, context.Canceled)` — the SDK's cancelled shape.
    assert_eq!(err.code, -32800, "cancellation error: {err:?}");

    let updates = fixture.session_updates(1).await;
    fixture.expect_quiet().await;
    assert_available_commands(&updates[0]);
    assert!(rt.resume_requests().is_empty());
}

/// Go `TestPromptReplacementCancelsQueuedTurnWithoutSideEffects`
/// (runagent_test.go:272-319). The admission chain: prompt 2 preempts turn
/// 1 (cancelling its run context) and queues on the run token; prompt 3
/// preempts prompt 2's reservation, so prompt 2 answers cancelled at
/// admission without side effects; releasing turn 1 lets prompt 3 run;
/// `Cancel` cancels it.
#[tokio::test]
async fn prompt_replacement_cancels_queued_turn_without_side_effects() {
    let (started_tx, mut started_rx) = mpsc::unbounded_channel::<i64>();
    let (canceled_tx, mut canceled_rx) = mpsc::unbounded_channel::<()>();
    let (release_tx, release_rx) = mpsc::unbounded_channel::<()>();
    let rt = Arc::new(BlockingRuntime {
        counters: Arc::new(BlockingCounters::default()),
        started_tx,
        first_canceled_tx: Some(canceled_tx),
        release_rx: Mutex::new(Some(release_rx)),
    });
    let (agent, sess, mut fixture) = new_prompt_test_agent(Arc::clone(&rt) as Arc<dyn Runtime>);

    // Go: firstDone := promptAsync(...); require.Equal(t, 1, <-rt.started).
    let mut first = prompt_async(Arc::clone(&agent), prompt_request("first"));
    assert_eq!(started_rx.recv().await, Some(1));

    // Go: the resource-link prompt replaces the active turn.
    let mut second = prompt_async(Arc::clone(&agent), resource_link_request("second.txt"));
    canceled_rx.recv().await.expect("first turn cancelled");

    // Go: the third prompt preempts the second reservation.
    let mut third = prompt_async(Arc::clone(&agent), prompt_request("third"));

    let second_result = second
        .recv()
        .await
        .expect("second prompt completed")
        .expect("no transport error");
    assert_eq!(second_result.stop_reason, StopReason::cancelled());

    // Go: the replacement ran nothing and touched nothing.
    assert_eq!(rt.calls(), 1);
    // Run 1's available-commands emission (runAgent sends it before
    // run_stream blocks). Go's test never inspects the captured stream
    // here; the Rust quiet-check must consume the line first.
    let updates = fixture.session_updates(1).await;
    assert_available_commands(&updates[0]);
    fixture.expect_quiet().await;
    assert_eq!(user_messages(&sess), vec!["first"]);

    release_tx.send(()).expect("release receiver alive");
    let first_result = first
        .recv()
        .await
        .expect("first prompt completed")
        .expect("no transport error");
    assert_eq!(first_result.stop_reason, StopReason::cancelled());
    assert_eq!(started_rx.recv().await, Some(2));

    agent
        .cancel(Context::background(), cancel_notification())
        .await
        .expect("cancel");
    let third_result = third
        .recv()
        .await
        .expect("third prompt completed")
        .expect("no transport error");
    assert_eq!(third_result.stop_reason, StopReason::cancelled());
    assert_eq!(rt.max(), 1);
    assert_eq!(user_messages(&sess), vec!["first", "third"]);
}

/// Go `TestPromptRejectsCanceledContextBeforeAdmission`
/// (runagent_test.go:321-350): a cancelled context is rejected before
/// admission, leaving the active turn untouched.
#[tokio::test]
async fn prompt_rejects_canceled_context_before_admission() {
    let (started_tx, mut started_rx) = mpsc::unbounded_channel::<i64>();
    let rt = Arc::new(BlockingRuntime {
        counters: Arc::new(BlockingCounters::default()),
        started_tx,
        first_canceled_tx: None,
        release_rx: Mutex::new(None),
    });
    let (agent, sess, _fixture) = new_prompt_test_agent(Arc::clone(&rt) as Arc<dyn Runtime>);

    let mut first = prompt_async(Arc::clone(&agent), prompt_request("first"));
    started_rx.recv().await.expect("first run started");

    let ctx = Context::background();
    ctx.cancel.cancel();
    let result = agent
        .prompt(ctx, prompt_request("canceled"))
        .await
        .expect("rejected without error");
    assert_eq!(result.stop_reason, StopReason::cancelled());
    assert_eq!(rt.calls(), 1);
    assert_eq!(user_messages(&sess), vec!["first"]);

    // Go: the cancelled prompt did not supersede the active turn.
    let superseded = tokio::time::timeout(QUIET_TIMEOUT, first.recv()).await;
    assert!(
        superseded.is_err(),
        "cancelled prompt superseded the active turn: {superseded:?}"
    );

    agent
        .cancel(Context::background(), cancel_notification())
        .await
        .expect("cancel");
    let first_result = first
        .recv()
        .await
        .expect("first prompt completed")
        .expect("no transport error");
    assert_eq!(first_result.stop_reason, StopReason::cancelled());
}

// ---------------------------------------------------------------------------
// Go authentication_test.go port
// ---------------------------------------------------------------------------

/// Go `TestACPAuthenticationWire` (authentication_test.go:337-373): the auth
/// RPC sequence over the wire — an unadvertised method is rejected, logout
/// succeeds and blocks session creation, host-credentials re-auth succeeds,
/// and a second logout succeeds.
#[tokio::test]
async fn acp_authentication_wire() {
    let agent = Arc::new(initialized_agent());
    let init = agent
        .initialize(
            Context::background(),
            InitializeRequest {
                protocol_version: 1,
                ..Default::default()
            },
        )
        .await
        .expect("initialize succeeds");
    assert_eq!(init.protocol_version, 1);

    // Go: io.Pipe pairs + a.NewConnection(output, input).
    let (agent_write, client_read) = duplex(1 << 20);
    let (client_write, agent_read) = duplex(1 << 20);
    let conn = Arc::new(AgentSideConnection::new(
        agent.clone(),
        agent_write,
        agent_read,
    ));
    agent.set_agent_connection(&conn);

    let work = tempfile::tempdir().unwrap();
    let mut writer = BufWriter::new(client_write);
    let mut reader = BufReader::new(client_read);

    // Go's table: (method, params, expected code; 0 = success with `{}`).
    let cases: [(&str, Value, i64); 5] = [
        ("authenticate", json!({"methodId": "unadvertised"}), -32602),
        ("logout", json!({}), 0),
        (
            "session/new",
            json!({"cwd": work.path().to_str().unwrap(), "mcpServers": []}),
            -32000,
        ),
        ("authenticate", json!({"methodId": "host-credentials"}), 0),
        ("logout", json!({}), 0),
    ];
    for (i, (method, params, code)) in cases.iter().enumerate() {
        let id = i as i64;
        send_request(&mut writer, id, method, params.clone()).await;
        let resp = next_response(&mut reader, id).await;
        assert_eq!(resp["id"], id);
        if *code == 0 {
            assert!(resp.get("error").is_none(), "unexpected error: {resp}");
            assert_eq!(resp["result"], json!({}));
        } else {
            let err = resp
                .get("error")
                .unwrap_or_else(|| panic!("expected error: {resp}"));
            assert_eq!(err["code"], *code, "response: {resp}");
        }
    }

    agent
        .stop(&Context::background())
        .await
        .expect("stop succeeds");
}

// ---------------------------------------------------------------------------
// Rust-only addition: the full pipe flow against a fake provider
// ---------------------------------------------------------------------------

/// Extra (Rust-only, no Go counterpart at this layer): initialize →
/// session/new → session/prompt over in-memory pipes against a fake
/// provider — the handshake result carries the protocol version and
/// capabilities, the session is created, and the prompt streams the
/// assistant chunk and answers `end_turn`.
#[tokio::test]
async fn acp_pipe_initialize_new_prompt() {
    // Go agent_test.go:163-185: script the provider stream, build the team.
    let stream = StreamBuilder::new()
        .add_content("Hello from the agent!")
        .add_stop_with_usage(10, 5);
    let prov = FakeProvider::with_stream("test/mock-model", stream);
    let root = RuntimeAgent::builder("root", "You are a test agent")
        .with_model(prov)
        .build();
    let team = Arc::new(Team::new(vec![root]));
    let agent = Arc::new(
        Agent::new(None, Default::default(), mem_store()).with_load_team(
            move |_ctx, _working_dir| {
                let team = team.clone();
                async move { Ok(fixture_load_result(team)) }
            },
        ),
    );

    let (agent_write, client_read) = duplex(1 << 20);
    let (client_write, agent_read) = duplex(1 << 20);
    let conn = Arc::new(AgentSideConnection::new(
        agent.clone(),
        agent_write,
        agent_read,
    ));
    agent.set_agent_connection(&conn);

    let mut writer = BufWriter::new(client_write);
    let mut reader = BufReader::new(client_read);

    // 1. initialize.
    send_request(&mut writer, 0, "initialize", json!({"protocolVersion": 1})).await;
    let resp = next_response(&mut reader, 0).await;
    assert!(resp.get("error").is_none(), "initialize error: {resp}");
    assert_eq!(resp["result"]["protocolVersion"], 1);
    assert!(
        resp["result"]["agentCapabilities"].is_object(),
        "capabilities object: {resp}"
    );
    assert!(
        resp["result"]["authMethods"]
            .as_array()
            .is_some_and(|methods| methods.iter().any(|m| m["id"] == "host-credentials")),
        "host-credentials advertised: {resp}"
    );

    // 2. session/new.
    let work = tempfile::tempdir().unwrap();
    send_request(
        &mut writer,
        1,
        "session/new",
        json!({"cwd": work.path().to_str().unwrap(), "mcpServers": []}),
    )
    .await;
    let resp = next_response(&mut reader, 1).await;
    assert!(resp.get("error").is_none(), "session/new error: {resp}");
    let session_id = resp["result"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string();

    // 3. session/prompt: notifications stream until the id-2 response.
    send_request(
        &mut writer,
        2,
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "Hello"}],
        }),
    )
    .await;
    let mut chunks = Vec::new();
    loop {
        let msg = read_message(&mut reader).await;
        if msg.get("id").is_some() {
            assert!(msg.get("error").is_none(), "prompt error: {msg}");
            assert_eq!(msg["result"]["stopReason"], "end_turn");
            break;
        }
        assert_eq!(msg["method"], "session/update");
        assert_eq!(msg["params"]["sessionId"], session_id);
        let update = &msg["params"]["update"];
        if update["sessionUpdate"] == "agent_message_chunk" {
            chunks.push(
                update["content"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            );
        }
    }
    assert!(
        chunks
            .iter()
            .any(|chunk| chunk.contains("Hello from the agent!")),
        "assistant chunk missing: {chunks:?}"
    );
}

// ---------------------------------------------------------------------------
// steering_test.go ports (the Agent.Steer RPC over the prompt fixture)
// ---------------------------------------------------------------------------

/// Go `steeringRuntime` (steering_test.go:22-79): the runtime's steer
/// queue; a run reads it when it starts and again before it stops.
/// Go's `close(release)` is the cancellation token.
struct SteeringRuntime {
    started: mpsc::UnboundedSender<usize>,
    release: tokio_util::sync::CancellationToken,
    state: Arc<Mutex<SteeringState>>,
}

#[derive(Default)]
struct SteeringState {
    calls: usize,
    queue: Vec<ruagent_runtime::runtime::QueuedMessage>,
    drained: Vec<Vec<String>>,
}

impl SteeringState {
    /// Go `drainLocked`.
    fn drain(&mut self, sess: &SharedSession) -> Vec<String> {
        let mut contents = Vec::new();
        for msg in std::mem::take(&mut self.queue) {
            sess.write()
                .unwrap()
                .add_message(Message::user(msg.content.clone()));
            contents.push(msg.content);
        }
        contents
    }
}

fn new_steering_runtime() -> (Arc<SteeringRuntime>, mpsc::UnboundedReceiver<usize>) {
    let (started, started_rx) = mpsc::unbounded_channel();
    let rt = Arc::new(SteeringRuntime {
        started,
        release: tokio_util::sync::CancellationToken::new(),
        state: Arc::default(),
    });
    (rt, started_rx)
}

impl SteeringRuntime {
    /// Go `runs`.
    fn runs(&self) -> (usize, Vec<Vec<String>>) {
        let state = self.state.lock().unwrap();
        (state.calls, state.drained.clone())
    }
}

#[async_trait]
impl Runtime for SteeringRuntime {
    fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo::default()
    }
    fn current_agent_name(&self, _ctx: &Context) -> String {
        "fake".to_string()
    }
    fn set_current_agent(&self, _ctx: &Context, _agent_name: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _ctx: &Context, _name: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _ctx: &Context, _sess: &SharedSession, _events: &EventSink) {}
    fn emit_agent_info(&self, _ctx: &Context, _events: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let call = {
            let mut state = self.state.lock().unwrap();
            state.calls += 1;
            let drained = state.drain(&sess);
            state.drained.push(drained);
            state.calls
        };
        let _ = self.started.send(call);
        let (tx, rx) = mpsc::unbounded_channel();
        let (ctx, release, state) = (ctx.clone(), self.release.clone(), Arc::clone(&self.state));
        tokio::spawn(async move {
            tokio::select! {
                _ = release.cancelled() => {
                    let mut state = state.lock().unwrap();
                    let more = state.drain(&sess);
                    state.drained[call - 1].extend(more);
                }
                _ = ctx.cancelled() => {}
            }
            drop(tx);
        });
        rx
    }
    async fn run(
        &self,
        _ctx: &Context,
        _sess: SharedSession,
    ) -> ruagent_core::Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _ctx: &Context, _req: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: serde_json::Map<String, serde_json::Value>,
        _elicitation_id: Option<&str>,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _additional_prompt: &str,
        _events: &EventSink,
    ) {
    }
    async fn update_session_title(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
        _title: &str,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
    fn steer(
        &self,
        _ctx: &Context,
        msg: ruagent_runtime::runtime::QueuedMessage,
    ) -> ruagent_core::Result<()> {
        self.state.lock().unwrap().queue.push(msg);
        Ok(())
    }
}

/// Go `steer` (steering_test.go:81-95): `_session/steering` through
/// `HandleExtensionMethod`.
async fn steer_rpc(
    agent: &Agent,
    text: &str,
    meta: Option<Value>,
) -> Result<crate::steering::SteerResponse, RequestError> {
    let mut params = json!({"sessionId": TEST_SESSION_ID, "prompt": [text_block(text)]});
    if let Some(meta) = meta {
        params["_meta"] = meta;
    }
    raw_steer(agent, params.to_string()).await
}

async fn raw_steer(
    agent: &Agent,
    params: String,
) -> Result<crate::steering::SteerResponse, RequestError> {
    let raw = serde_json::value::RawValue::from_string(params).unwrap();
    let value = SdkAgent::handle_extension_method(
        agent,
        Context::background(),
        crate::steering::STEERING_METHOD,
        Some(raw),
    )
    .await?;
    Ok(serde_json::from_value(value).expect("steer response shape"))
}

/// Go `require.Eventually` over the session's user messages.
async fn eventually_user_messages(sess: &Session, want: &[&str]) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if user_messages(sess) == want {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "user messages {:?} never became {want:?}",
            user_messages(sess)
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Go `TestInitializeAdvertisesSteering` (steering_test.go:97).
#[tokio::test]
async fn initialize_advertises_steering() {
    let agent = initialized_agent();
    let response = agent
        .initialize(Context::background(), InitializeRequest::default())
        .await
        .expect("Initialize succeeds");
    let wire = serde_json::to_string(&response).unwrap();
    assert!(
        wire.contains(r#""_meta":{"steering":{"supported":true}}"#),
        "{wire}"
    );
}

/// Go `TestSteerRejectsInvalidRequests` (steering_test.go:109).
#[tokio::test]
async fn steer_rejects_invalid_requests() {
    let (rt, _started) = new_steering_runtime();
    let (agent, _sess, _fixture) = new_prompt_test_agent(rt);
    for (params, code) in [
        (
            r#"{"prompt":[{"type":"text","text":"x"}]}"#.to_string(),
            -32602,
        ),
        (
            format!(r#"{{"sessionId":"{TEST_SESSION_ID}","prompt":[]}}"#),
            -32602,
        ),
        (
            r#"{"sessionId":"missing","prompt":[{"type":"text","text":"x"}]}"#.to_string(),
            -32002,
        ),
        (
            format!(
                r#"{{"sessionId":"{TEST_SESSION_ID}","prompt":[{{"type":"text","text":"/compact"}}]}}"#
            ),
            -32602,
        ),
    ] {
        let err = raw_steer(&agent, params.clone()).await.expect_err(&params);
        assert_eq!(err.code, code, "{params}");
    }
}

/// Go `TestSteerInjectsIntoRunningTurn` (steering_test.go:127).
#[tokio::test]
async fn steer_injects_into_running_turn() {
    let (rt, mut started) = new_steering_runtime();
    let (agent, sess, _fixture) = new_prompt_test_agent(Arc::clone(&rt) as Arc<dyn Runtime>);

    let mut done = prompt_async(Arc::clone(&agent), prompt_request("first"));
    started.recv().await.expect("run started");
    let resp = steer_rpc(&agent, "also this", None).await.expect("steer");
    assert_eq!(resp.outcome, crate::steering::SteerOutcome::Injected);
    assert_eq!(resp.reason, "");

    rt.release.cancel();
    let result = tokio::time::timeout(Duration::from_secs(5), done.recv())
        .await
        .expect("prompt finished")
        .expect("result delivered")
        .expect("prompt succeeds");
    assert_eq!(result.stop_reason, StopReason::end_turn());
    let (calls, drained) = rt.runs();
    assert_eq!(calls, 1);
    assert_eq!(drained, vec![vec!["also this".to_string()]]);
    assert_eq!(user_messages(&sess), ["first", "also this"]);
}

/// Go `TestSteerWhileIdleStartsTurn` (steering_test.go:150).
#[tokio::test]
async fn steer_while_idle_starts_turn() {
    let (rt, mut started) = new_steering_runtime();
    let (agent, sess, _fixture) = new_prompt_test_agent(Arc::clone(&rt) as Arc<dyn Runtime>);

    let resp = steer_rpc(&agent, "hello", None).await.expect("steer");
    assert_eq!(resp.outcome, crate::steering::SteerOutcome::StartedNewTurn);
    tokio::time::timeout(Duration::from_secs(5), started.recv())
        .await
        .expect("steered run started");

    let resp = steer_rpc(&agent, "more", None).await.expect("steer");
    assert_eq!(
        resp.outcome,
        crate::steering::SteerOutcome::Injected,
        "the started turn takes later steers"
    );

    rt.release.cancel();
    eventually_user_messages(&sess, &["hello", "more"]).await;
}

/// Go `TestSteerWhileIdleWithPromptRequired` (steering_test.go:171).
#[tokio::test]
async fn steer_while_idle_with_prompt_required() {
    let (rt, _started) = new_steering_runtime();
    let (agent, sess, _fixture) = new_prompt_test_agent(Arc::clone(&rt) as Arc<dyn Runtime>);

    let resp = steer_rpc(
        &agent,
        "hello",
        Some(json!({"steering": {"idleBehavior": "promptRequired"}})),
    )
    .await
    .expect("steer");
    assert_eq!(resp.outcome, crate::steering::SteerOutcome::PromptRequired);
    assert_eq!(resp.reason, "noRunningTurn");
    let (calls, _) = rt.runs();
    assert_eq!(calls, 0);
    assert!(user_messages(&sess).is_empty());
}

#[path = "commands_dispatch_tests.rs"]
mod commands_dispatch_tests;

#[path = "filesystem_toolset_tests.rs"]
mod filesystem_toolset_tests;

#[path = "terminal_tests.rs"]
mod terminal_tests;

#[path = "elicitation_tests.rs"]
mod elicitation_tests;
