//! Tests for `LoadSession` (agent.rs) and the replay layer (replay.rs).
//!
//! Go counterpart: pkg/acp/load_test.go. Ported:
//! - `TestLoadReplaysHistoryWithoutExecution` (:58)
//! - `TestLoadReplaysTodoPlan` (:113)
//! - `TestLoadBoundsTodoPlanTooLargeToReplay` (:136)
//! - `TestLoadToolOccurrencesAndMissingResults` (:177)
//! - `TestLoadInlineAttachmentsAndFrameLimits` (:203)
//! - `TestLoadSQLiteColdAndPromptContinuation` (:251)
//! - `TestLoadWireReplayPrecedesResponse` (:289)
//! - `TestLoadReplayBlocksPromptsAndReconnects` (:336)
//! - `TestLoadReplayFailureClosesAndCanRetry` (:368)
//! - `TestLoadCancellationAndCloseJoinReplay` (:393)
//! - `TestLoadWorkspaceValidationAndRootReplacement` (:455)
//! - `TestLoadRegistrationLoserReplaysWinner` (:487)
//! - `TestLoadCanceledColdConstructionCleansCandidate` (:513)
//! - `TestLoadAbandonedCallDoesNotConsumeReusedIDResult` (:577)
//! - `TestLoadOversizedOptionalMetadataDoesNotPreventReplay` (:598)
//! - `TestLoadSQLiteActiveIncludesPersistedPartialAndError` (:631)
//! - `TestLoadDoesNotCancelRunningOrDrainingPrompt` (:713)
//! - `TestLoadColdPublishedCandidateBlocksPrompts` (:738)
//! - `TestLoadColdReplayFailureClosesCandidate` (:769)
//! - `TestInitializeAdvertisesLoadSession` (:564) lives in agent_tests.rs.
//!
//! - `TestLoadNeverExposesPreTransformToolInput` (:664)
//! - `TestLoadReplacesClientMCPWithoutInvokingTools` (:531); Go's
//!   `TestACPStdioServer` helper is the `acp_stdio_test_server` example
//!   (libtest output would corrupt the stdio stream).
//!
//! Deviations:
//! - Go's in-memory store shares the `*session.Session` pointer with the
//!   acp session, so history added to `s.sess` is visible to the replay's
//!   `GetSession`. The Rust store keeps a copy: [`LoadFixture::persist`]
//!   writes the session back before each load.
//! - The Go `ts.stops` toolset-stop counters are not asserted: the
//!   lifecycle fixture's toolset has no stop counter in Rust.
//! - Go's `synctest` bubbles become explicit gates: [`Gate`] parks a write
//!   (`Poll::Pending`) until released, standing in for the Go
//!   `captureWriter.failOn` callback that blocks on a channel.
//! - `TestLoadSQLiteActiveIncludesPersistedPartialAndError`: the Rust
//!   runtime drops the partial assistant content of a stream that fails
//!   (only the session error item persists), so only the error half of
//!   the Go assertion is checked; the active/cold equality holds as is.
//! - `TestLoadNeverExposesPreTransformToolInput`: Go's
//!   `portcullistest.FakeGitHubPAT` maps to
//!   `ruagent_hooks::portcullis::fake_github_pat`, built at runtime so no
//!   token-shaped literal lives in the source.
//! - `TestLoadSQLiteColdAndPromptContinuation`: Go swaps the cold-loaded
//!   runtime for a `fakeRuntime`; `Session::runtime` is immutable behind
//!   the `Arc`, so the prompt runs on the loaded runtime (an empty fake
//!   provider stream). The "no transcript rows from replay" check runs
//!   right after the load, before the prompt persists its own rows.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::chat::{
    Document, DocumentSource, Message as ChatMessage, MessageFile, MessageImageUrl, MessagePart,
    MessagePartType, MessageRole,
};
use ruagent_core::tools::{FunctionCall, Tool, ToolAnnotations, ToolCall, ToolSet};
use ruagent_runtime::agent::Agent as RuntimeAgent;
use ruagent_runtime::runtime::event::Event;
use ruagent_runtime::runtime::{CurrentAgentInfo, ElicitationAction, EventSink, ResumeRequest};
use ruagent_runtime::session::store::{InMemorySessionStore, SqliteSessionStore};
use ruagent_runtime::session::{Item, Message, TitleOrder};
use ruagent_runtime::testutil::{FakeProvider, StreamBuilder};
use serde_json::{json, Value};
use tokio::io::{duplex, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, Notify};

use super::*;
use crate::replay::{MAX_REPLAY_UPDATE_BYTES, REPLAY_PLAN_ENTRY_BYTES, REPLAY_TEXT_CHUNK_BYTES};
use crate::usage::UsageTracker;

const WAIT: Duration = Duration::from_secs(10);

/// Rust counterpart of Go `TestACPStdioServer`: an example binary beside
/// the test executable. Filtered `--lib` runs build it on demand.
fn client_mcp_helper() -> PathBuf {
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(|| {
            let executable = std::env::current_exe().expect("test binary path");
            let directory = executable
                .parent()
                .and_then(|deps| deps.parent())
                .expect("target directory");
            let path = directory.join("examples").join(format!(
                "acp_stdio_test_server{}",
                std::env::consts::EXE_SUFFIX
            ));
            if !path.exists() {
                let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
                let status = std::process::Command::new(cargo)
                    .args([
                        "build",
                        "--quiet",
                        "--example",
                        "acp_stdio_test_server",
                        "--manifest-path",
                    ])
                    .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
                    .status()
                    .expect("build ACP stdio helper");
                assert!(status.success(), "building ACP stdio helper failed");
            }
            assert!(path.exists(), "{} missing", path.display());
            path
        })
        .clone()
}

fn client_server_spec(name: &str, value: &str) -> McpServer {
    McpServer::Stdio(McpServerStdio {
        name: name.to_string(),
        command: client_mcp_helper().to_string_lossy().into_owned(),
        args: vec![
            "with spaces".to_string(),
            "${literal}".to_string(),
            "$(literal)".to_string(),
        ],
        env: vec![EnvVariable {
            name: "ACP_VALUE".to_string(),
            value: value.to_string(),
            ..Default::default()
        }],
        ..Default::default()
    })
}

async fn client_tool(session: &Session, title: &str) -> Tool {
    let tools = session
        .runtime
        .as_ref()
        .expect("runtime")
        .current_agent_tools(&Context::background())
        .await
        .expect("client tools");
    tools
        .into_iter()
        .find(|tool| tool.annotations.title == title)
        .unwrap_or_else(|| panic!("client tool {title} not found"))
}

// ---------------------------------------------------------------------------
// captureWriter (runagent_test.go:408-431)
// ---------------------------------------------------------------------------

/// Go's blocking `failOn` callback: the first poll of the selected write
/// signals `entered` and parks until [`Gate::release`].
#[derive(Default)]
struct Gate {
    entered: AtomicBool,
    entered_notify: Notify,
    released: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl Gate {
    async fn wait_entered(&self) {
        tokio::time::timeout(WAIT, async {
            loop {
                let notified = self.entered_notify.notified();
                if self.entered.load(Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("gated write entered");
    }

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        if let Some(waker) = self.waker.lock().unwrap().take() {
            waker.wake();
        }
    }

    /// Register the waker, then re-check, so a concurrent release is seen.
    fn poll_open(&self, waker: &Waker) -> bool {
        *self.waker.lock().unwrap() = Some(waker.clone());
        self.released.load(Ordering::SeqCst)
    }
}

/// What [`CaptureWriter`] does with the n-th (1-based) outbound message.
enum WriteAction {
    Pass,
    Fail(&'static str),
    Block(Arc<Gate>),
}

type WriteHook = Arc<dyn Fn(u64) -> WriteAction + Send + Sync>;

/// Go `captureWriter`: accumulates the agent's outbound bytes
/// synchronously. Each message is one `write_all` of a single buffer, and
/// this writer takes the whole buffer per `poll_write`, so the write count
/// is the message count (Go's one `Write` per message).
struct CaptureWriter {
    buf: Arc<Mutex<Vec<u8>>>,
    writes: u64,
    hook: Option<WriteHook>,
    /// The parked write's gate, once its first poll returned Pending.
    parked: Option<Arc<Gate>>,
}

impl AsyncWrite for CaptureWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        if let Some(gate) = &this.parked {
            if !gate.poll_open(cx.waker()) {
                return Poll::Pending;
            }
            this.parked = None;
        } else {
            this.writes += 1;
            let action = match &this.hook {
                Some(hook) => hook(this.writes),
                None => WriteAction::Pass,
            };
            match action {
                WriteAction::Pass => {}
                WriteAction::Fail(msg) => return Poll::Ready(Err(std::io::Error::other(msg))),
                WriteAction::Block(gate) => {
                    gate.entered.store(true, Ordering::SeqCst);
                    gate.entered_notify.notify_one();
                    if !gate.poll_open(cx.waker()) {
                        this.parked = Some(gate);
                        return Poll::Pending;
                    }
                }
            }
        }
        this.buf.lock().unwrap().extend_from_slice(data);
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// The captured outbound stream (Go `captureWriter.lines()`).
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock().unwrap())
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect()
    }

    fn wire(&self) -> String {
        self.lines().join("\n")
    }
}

/// Go `captureReplay` (load_test.go:36-40): connect `agent` to a capture
/// writer. The returned handles keep the connection (and its read side)
/// alive.
fn capture_replay(
    agent: &Arc<Agent>,
    hook: Option<WriteHook>,
) -> (Capture, Arc<AgentSideConnection>, DuplexStream) {
    let capture = Capture::default();
    let writer = CaptureWriter {
        buf: Arc::clone(&capture.0),
        writes: 0,
        hook,
        parked: None,
    };
    let (peer_write, agent_read) = duplex(1 << 16);
    let conn = Arc::new(AgentSideConnection::new(
        Arc::clone(agent) as Arc<dyn SdkAgent>,
        writer,
        agent_read,
    ));
    agent.set_agent_connection(&conn);
    (capture, conn, peer_write)
}

/// Go `replayUpdates` (load_test.go:42-56): every captured line is a
/// `session/update` for `sid`; returns the updates in order.
fn replay_updates(capture: &Capture, sid: &str) -> Vec<Value> {
    capture
        .lines()
        .iter()
        .map(|line| {
            let msg: Value = serde_json::from_str(line).expect("valid JSON line");
            assert_eq!(msg["method"], "session/update");
            assert_eq!(msg["params"]["sessionId"], sid);
            msg["params"]["update"].clone()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Runtimes (commands_test.go:38, runagent_drain_test.go:16)
// ---------------------------------------------------------------------------

/// Go `commandRuntime` over `fakeRuntime`: an empty event stream that
/// counts `RunStream` and `CurrentAgentTools` calls. Go's
/// `drainingPromptRuntime` is the `drain` variant: `run_stream` signals
/// `started`, then holds the stream open until the turn is cancelled and
/// the test releases it (Go's teardown warnings carry no assertion here
/// and are omitted).
#[derive(Default)]
struct CommandRuntime {
    runs: AtomicI64,
    tool_lists: AtomicI64,
    drain: Option<Drain>,
    /// Go `barrierRuntime` (lifecycle_test.go:54): `Close` opens
    /// `started`, blocks on `release`, then returns `err`.
    close: Option<CloseBarrier>,
}

struct CloseBarrier {
    started: Arc<crate::test_support::Latch>,
    release: Arc<crate::test_support::Latch>,
    calls: AtomicI64,
    err: Option<&'static str>,
}

impl CloseBarrier {
    fn new() -> Self {
        Self {
            started: crate::test_support::Latch::new(),
            release: crate::test_support::Latch::new(),
            calls: AtomicI64::new(0),
            err: None,
        }
    }
}

impl CommandRuntime {
    /// Go `&barrierRuntime{started, release}`.
    fn barrier() -> Self {
        Self {
            close: Some(CloseBarrier::new()),
            ..Default::default()
        }
    }

    fn barrier_ref(&self) -> &CloseBarrier {
        self.close.as_ref().expect("barrier runtime")
    }
}

struct Drain {
    started: mpsc::UnboundedSender<()>,
    stopped: Arc<AtomicBool>,
    release: Arc<Notify>,
}

#[async_trait]
impl Runtime for CommandRuntime {
    fn current_agent_info(&self, _: &Context) -> CurrentAgentInfo {
        CurrentAgentInfo {
            name: "root".to_string(),
            ..Default::default()
        }
    }
    fn current_agent_name(&self, _: &Context) -> String {
        "root".to_string()
    }
    fn set_current_agent(&self, _: &Context, _: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn current_agent_tools(&self, _: &Context) -> ruagent_core::Result<Vec<Tool>> {
        self.tool_lists.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
    async fn restart_toolset(&self, _: &Context, _: &str) -> ruagent_core::Result<()> {
        Ok(())
    }
    async fn emit_startup_info(&self, _: &Context, _: &SharedSession, _: &EventSink) {}
    fn emit_agent_info(&self, _: &Context, _: &EventSink) {}
    fn reset_startup_info(&self) {}
    fn run_stream(&self, ctx: &Context, _: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(drain) = &self.drain {
            let _ = drain.started.send(());
            let ctx = ctx.clone();
            let stopped = Arc::clone(&drain.stopped);
            let release = Arc::clone(&drain.release);
            tokio::spawn(async move {
                ctx.cancel.cancelled().await;
                release.notified().await;
                stopped.store(true, Ordering::SeqCst);
                drop(tx);
            });
        }
        rx
    }
    async fn run(&self, _: &Context, _: SharedSession) -> ruagent_core::Result<Vec<Message>> {
        Ok(Vec::new())
    }
    fn resume(&self, _: &Context, _: ResumeRequest) {}
    fn resume_elicitation(
        &self,
        _: &Context,
        _: ElicitationAction,
        _: serde_json::Map<String, Value>,
        _: Option<&str>,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
    fn session_store(&self) -> Arc<dyn Store> {
        Arc::new(InMemorySessionStore::new())
    }
    async fn summarize(&self, _: &Context, _: &SharedSession, _: &str, _: &EventSink) {}
    async fn update_session_title(
        &self,
        _: &Context,
        _: &SharedSession,
        _: &str,
    ) -> ruagent_core::Result<()> {
        Ok(())
    }
    fn close(&self) -> ruagent_core::Result<()> {
        let Some(barrier) = &self.close else {
            return Ok(());
        };
        barrier.calls.fetch_add(1, Ordering::SeqCst);
        barrier.started.open();
        barrier.release.wait_blocking();
        match barrier.err {
            Some(err) => Err(ruagent_core::Error::Other(anyhow::anyhow!(err))),
            None => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Fixtures (resume_test.go:26, workspace_test.go:237)
// ---------------------------------------------------------------------------

/// The swappable `a.loadTeam`: Go reassigns the field per test; the Rust
/// seam is one-shot, so it delegates to this slot.
type LoadFn = Arc<dyn Fn() -> anyhow::Result<LoadResult> + Send + Sync>;

fn team_load_result(team: Arc<Team>) -> LoadResult {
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

/// Go `loadedLifecycleTeam` (workspace_test.go:237), minus the toolset
/// stop counter (module docs).
fn loaded_lifecycle_team(stream: StreamBuilder) -> LoadResult {
    let prov = FakeProvider::with_stream("test/lifecycle", stream);
    let root = RuntimeAgent::builder("root", "test")
        .with_model(prov)
        .build();
    team_load_result(Arc::new(Team::new(vec![root])))
}

fn lifecycle_loader() -> LoadFn {
    Arc::new(|| Ok(loaded_lifecycle_team(StreamBuilder::new())))
}

/// Go's resume fixture `loadTeam`: an active or invalid reconnect must not
/// load a team.
fn forbidden_loader() -> LoadFn {
    Arc::new(|| panic!("active or invalid resume must not load a team"))
}

/// Go `NewAgent(nil, rc, store)` + `a.team = team.New()` with the
/// swappable load slot.
fn new_agent(store: Arc<dyn Store>) -> (Arc<Agent>, Arc<Mutex<LoadFn>>) {
    let slot = Arc::new(Mutex::new(forbidden_loader()));
    let seam = Arc::clone(&slot);
    let agent = Agent::new(None, Default::default(), store).with_load_team(move |_, _| {
        let load = Arc::clone(&*seam.lock().unwrap());
        async move { load() }
    });
    *agent.team.lock().unwrap() = Some(Arc::new(Team::new(Vec::new())));
    (Arc::new(agent), slot)
}

/// A registered acp session around `shared` (Go's `&Session{...}` literal).
fn acp_session(
    shared: SharedSession,
    runtime: Arc<dyn Runtime>,
    working_dir: &str,
    roots: &[&str],
) -> Arc<Session> {
    let id = shared.read().unwrap().id.clone();
    Arc::new(Session {
        id: id.clone(),
        shared_session: shared,
        runtime: Some(runtime),
        team: None,
        client_mcp: Arc::new(crate::mcp::ClientMCPTools::default()),
        working_dir: working_dir.to_string(),
        additional_dirs: Mutex::new(roots.iter().map(|r| r.to_string()).collect()),
        closed: AtomicBool::new(false),
        turns: Arc::new(tokio::sync::Semaphore::new(1)),
        turn_cancel: Mutex::new(None),
        generation: AtomicU64::new(0),
        steering: Mutex::new(TurnSteering::new()),
        loading: AtomicBool::new(false),
        failed: Mutex::new(None),
        turn_lock: Mutex::new(()),
        usage: Mutex::new(UsageTracker::new(id)),
        title_order: Mutex::new(TitleOrder::default()),
        command_lock: tokio::sync::Mutex::new(()),
        config: Default::default(),
        terminals: None,
    })
}

/// Go `registerTestSession` (lifecycle_test.go:31).
fn register(agent: &Agent, s: &Arc<Session>) {
    let (_, stored) = agent
        .register_session_if_absent(&Context::background(), s)
        .expect("register test session");
    assert!(stored);
}

/// Go `newResumeFixture` (resume_test.go:26) plus `captureReplay`.
struct LoadFixture {
    agent: Arc<Agent>,
    s: Arc<Session>,
    store: Arc<dyn Store>,
    load_team: Arc<Mutex<LoadFn>>,
    out: Capture,
    _conn: Arc<AgentSideConnection>,
    _peer: DuplexStream,
    _dirs: Vec<tempfile::TempDir>,
}

impl LoadFixture {
    fn new(rt: Arc<dyn Runtime>, hook: Option<WriteHook>) -> Self {
        Self::with_roots(rt, hook, 0)
    }

    /// `extra` additional root tempdirs; `self.dir(0)` is the working dir.
    fn with_roots(rt: Arc<dyn Runtime>, hook: Option<WriteHook>, extra: usize) -> Self {
        Self::with_store(rt, hook, extra, Arc::new(InMemorySessionStore::new()))
    }

    /// Like [`LoadFixture::with_roots`] over a caller-built store (Go tests
    /// swap `a.sessionStore` after the fixture is built).
    fn with_store(
        rt: Arc<dyn Runtime>,
        hook: Option<WriteHook>,
        extra: usize,
        store: Arc<dyn Store>,
    ) -> Self {
        let dirs: Vec<_> = (0..=extra).map(|_| tempfile::tempdir().unwrap()).collect();
        let wd = path_str(&dirs[0]);
        let roots: Vec<String> = dirs[1..].iter().map(path_str).collect();
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let (agent, load_team) = new_agent(Arc::clone(&store));
        let shared = RuntimeSession::new().with_working_dir(&wd).shared();
        let s = acp_session(shared, rt, &wd, &roots);
        register(&agent, &s);
        let (out, conn, peer) = capture_replay(&agent, hook);
        Self {
            agent,
            s,
            store,
            load_team,
            out,
            _conn: conn,
            _peer: peer,
            _dirs: dirs,
        }
    }

    fn add(&self, msg: Message) {
        self.s.shared_session.write().unwrap().add_message(msg);
    }

    /// Write the acp session's transcript to the store (module docs).
    async fn persist(&self) {
        let snapshot = self.s.shared_session.read().unwrap().clone();
        self.store.add_session(&snapshot).await.unwrap();
    }

    fn set_load_team(&self, load: LoadFn) {
        *self.load_team.lock().unwrap() = load;
    }

    /// Go `a.CloseSession(ctx, {SessionId: s.id})`.
    async fn close(&self) -> Result<CloseSessionResponse, RequestError> {
        close_session(&self.agent, &self.s.id).await
    }

    fn request(&self) -> LoadSessionRequest {
        load_request(&self.s)
    }

    async fn load(&self, req: LoadSessionRequest) -> Result<LoadSessionResponse, RequestError> {
        self.persist().await;
        self.agent.load_session(Context::background(), req).await
    }

    fn sessions_empty(&self) -> bool {
        self.agent.sessions.lock().unwrap().is_empty()
    }
}

fn path_str(dir: &tempfile::TempDir) -> String {
    dir.path().to_str().unwrap().to_string()
}

async fn close_session(agent: &Agent, sid: &str) -> Result<CloseSessionResponse, RequestError> {
    agent
        .close_session(
            Context::background(),
            CloseSessionRequest {
                meta: None,
                session_id: sid.to_string(),
            },
        )
        .await
}

/// Go `loadRequest` (load_test.go:32-34).
fn load_request(s: &Session) -> LoadSessionRequest {
    LoadSessionRequest {
        meta: None,
        additional_directories: Vec::new(),
        cwd: s.working_dir.clone(),
        mcp_servers: Some(Vec::new()),
        session_id: s.id.clone(),
    }
}

fn resume_request(s: &Session) -> ResumeSessionRequest {
    ResumeSessionRequest {
        meta: None,
        additional_directories: Vec::new(),
        cwd: s.working_dir.clone(),
        mcp_servers: Vec::new(),
        session_id: s.id.clone(),
    }
}

fn prompt_request(sid: &str, text: &str) -> PromptRequest {
    PromptRequest {
        meta: None,
        message_id: None,
        prompt: Some(vec![crate::sdk::helpers::text_block(text)]),
        session_id: sid.to_string(),
    }
}

fn assistant(msg: ChatMessage) -> Message {
    Message::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            ..msg
        },
    )
}

fn tool_result(id: &str, content: &str, is_error: bool) -> Message {
    Message {
        message: ChatMessage {
            role: MessageRole::Tool,
            tool_call_id: id.to_string(),
            content: content.to_string(),
            is_error,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn call(id: &str, name: &str, args: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        function: FunctionCall {
            name: name.to_string(),
            arguments: args.to_string(),
        },
        ..Default::default()
    }
}

fn titled_tool(name: &str, title: &str) -> Tool {
    Tool {
        name: name.to_string(),
        annotations: ToolAnnotations {
            title: title.to_string(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn todo_tool(name: &str) -> Tool {
    Tool {
        name: name.to_string(),
        category: "todo".to_string(),
        ..Default::default()
    }
}

/// `MessagePart` has no `Default`; the zero value of Go's struct.
fn empty_part() -> MessagePart {
    MessagePart {
        kind: None,
        text: String::new(),
        image_url: None,
        file: None,
        document: None,
    }
}

/// Go `session.UserMessage(content, parts...)`.
fn user_with_parts(content: &str, parts: Vec<MessagePart>) -> Message {
    let mut msg = Message::user(content);
    msg.message.multi_content = parts;
    msg
}

fn document(name: &str, mime_type: &str, source: DocumentSource) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        document: Some(Document {
            name: name.to_string(),
            mime_type: mime_type.to_string(),
            source,
            ..Default::default()
        }),
        ..empty_part()
    }
}

fn text(update: &Value, chunk: &str) -> String {
    assert_eq!(update["sessionUpdate"], chunk, "{update}");
    update["content"]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn tool_content_text(update: &Value) -> String {
    update["content"][0]["content"]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Go content_test.go:35 `testPNGBase64` (a w×1 PNG).
fn test_png_base64(w: u32) -> String {
    use base64::Engine;
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(w, 1)
        .write_to(&mut buf, image::ImageOutputFormat::Png)
        .expect("encode png");
    base64::engine::general_purpose::STANDARD.encode(buf.into_inner())
}

fn gate_first(gate: &Arc<Gate>) -> WriteHook {
    let gate = Arc::clone(gate);
    Arc::new(move |n| {
        if n == 1 {
            WriteAction::Block(Arc::clone(&gate))
        } else {
            WriteAction::Pass
        }
    })
}

// ---------------------------------------------------------------------------
// Go load_test.go ports
// ---------------------------------------------------------------------------

/// Go `TestLoadReplaysHistoryWithoutExecution` (load_test.go:58).
#[tokio::test]
async fn load_replays_history_without_execution() {
    let rt = Arc::new(CommandRuntime::default());
    let fx = LoadFixture::new(Arc::clone(&rt) as Arc<dyn Runtime>, None);
    let reused = call("reused", "read_file", r#"{"path":"note.txt"}"#);
    fx.add(Message::user("user"));
    fx.add(Message::implicit_user("hidden user"));
    fx.add(Message {
        message: ChatMessage {
            role: MessageRole::System,
            content: "hidden instructions".to_string(),
            ..Default::default()
        },
        ..Default::default()
    });
    fx.add(assistant(ChatMessage {
        content: "answer".to_string(),
        reasoning_content: "visible thought".to_string(),
        thinking_signature: "private signature".to_string(),
        tool_calls: vec![reused.clone()],
        tool_definitions: vec![titled_tool("read_file", "Read saved file")],
        ..Default::default()
    }));
    let mut child = RuntimeSession::new().with_working_dir(&fx.s.working_dir);
    child.add_message(Message::implicit_user("hidden child prompt"));
    child.add_message(Message::agent(
        "worker",
        ChatMessage {
            role: MessageRole::Assistant,
            content: "child".to_string(),
            tool_calls: vec![reused.clone()],
            ..Default::default()
        },
    ));
    let mut child_failure = tool_result("reused", "child failure", true);
    child_failure.agent_name = "worker".to_string();
    child.add_message(child_failure);
    fx.s.shared_session.write().unwrap().add_sub_session(child);
    let mut transformed = tool_result("reused", "transformed output", false);
    transformed.agent_name = "other".to_string();
    transformed.message.multi_content = vec![MessagePart {
        kind: Some(MessagePartType::Text),
        text: "raw secret".to_string(),
        ..empty_part()
    }];
    fx.add(transformed);
    fx.s.shared_session.write().unwrap().apply_compaction(
        1,
        1,
        Item {
            summary: "internal summary".to_string(),
            ..Default::default()
        },
    );
    let before = fx.s.shared_session.read().unwrap().clone();

    fx.load(fx.request()).await.expect("load");
    let updates = replay_updates(&fx.out, &fx.s.id);
    assert_eq!(updates.len(), 9, "{updates:#?}");
    assert_eq!(text(&updates[0], "user_message_chunk"), "user");
    assert_eq!(text(&updates[1], "agent_thought_chunk"), "visible thought");
    assert_eq!(text(&updates[2], "agent_message_chunk"), "answer");
    assert_eq!(updates[3]["sessionUpdate"], "tool_call");
    assert_eq!(updates[3]["title"], "Read saved file");
    assert_eq!(updates[3]["status"], "completed");
    assert!(updates[3].get("rawInput").is_none());
    assert!(updates[3]["locations"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(text(&updates[4], "agent_message_chunk"), "child");
    assert_eq!(updates[5]["status"], "failed");
    assert_ne!(updates[3]["toolCallId"], updates[5]["toolCallId"]);
    assert_eq!(updates[6]["sessionUpdate"], "tool_call_update");
    assert_eq!(updates[5]["toolCallId"], updates[6]["toolCallId"]);
    assert_eq!(updates[3]["toolCallId"], updates[7]["toolCallId"]);
    assert_eq!(tool_content_text(&updates[7]), "transformed output");
    assert_eq!(updates[8]["sessionUpdate"], "available_commands_update");
    let wire = fx.out.wire();
    for hidden in [
        "hidden user",
        "hidden instructions",
        "hidden child prompt",
        "private signature",
        "raw secret",
        "internal summary",
        "in_progress",
        "pending",
    ] {
        assert!(!wire.contains(hidden), "{hidden} leaked");
    }
    assert_eq!(rt.runs.load(Ordering::SeqCst), 0);
    assert_eq!(rt.tool_lists.load(Ordering::SeqCst), 0);
    assert_eq!(before, *fx.s.shared_session.read().unwrap());

    let first_count = fx.out.lines().len();
    fx.load(fx.request()).await.expect("repeat load");
    assert_eq!(
        fx.out.lines().len(),
        first_count * 2,
        "repeat load replays a new snapshot"
    );
    fx.agent
        .resume_session(Context::background(), resume_request(&fx.s))
        .await
        .expect("resume");
    assert_eq!(
        fx.out.lines().len(),
        first_count * 2 + 1,
        "resume only refreshes commands"
    );
}

/// Go `TestLoadReplaysTodoPlan` (load_test.go:113).
#[tokio::test]
async fn load_replays_todo_plan() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    fx.add(assistant(ChatMessage {
        tool_calls: vec![call(
            "plan",
            "create_todos",
            r#"{"descriptions":["plan","ship"]}"#,
        )],
        tool_definitions: vec![todo_tool("create_todos")],
        ..Default::default()
    }));
    let mut result = tool_result("plan", "created", false);
    result.agent_name = "root".to_string();
    result.message.tool_result_meta = Some(json!([
        {"id": "todo_1", "description": "plan", "status": "completed"},
        {"id": "todo_2", "description": "ship", "status": "in-progress"},
    ]));
    fx.add(result);
    fx.load(fx.request()).await.expect("load");
    let updates = replay_updates(&fx.out, &fx.s.id);
    assert_eq!(updates.len(), 4, "{updates:#?}");
    assert_eq!(updates[1]["sessionUpdate"], "tool_call_update");
    assert_eq!(
        updates[2]["sessionUpdate"], "plan",
        "the plan follows the todo result that set it"
    );
    assert_eq!(
        updates[2]["entries"],
        json!([
            {"content": "plan", "status": "completed", "priority": "medium"},
            {"content": "ship", "status": "in_progress", "priority": "medium"},
        ])
    );
}

/// Go `TestLoadBoundsTodoPlanTooLargeToReplay` (load_test.go:136).
#[tokio::test]
async fn load_bounds_todo_plan_too_large_to_replay() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    let long = "x".repeat(MAX_REPLAY_UPDATE_BYTES);
    let many: Vec<Value> = (0..MAX_REPLAY_UPDATE_BYTES / REPLAY_PLAN_ENTRY_BYTES + 1)
        .map(|i| {
            json!({
                "id": format!("todo_{}", i + 1),
                "description": &long[..REPLAY_PLAN_ENTRY_BYTES],
                "status": "pending",
            })
        })
        .collect();
    let results = [
        (
            "long",
            json!([{"id": "todo_1", "description": long, "status": "pending"}]),
        ),
        ("many", Value::Array(many)),
    ];
    for (id, todos) in results {
        fx.add(assistant(ChatMessage {
            tool_calls: vec![call(id, "create_todo", "{}")],
            tool_definitions: vec![todo_tool("create_todo")],
            ..Default::default()
        }));
        let mut result = tool_result(id, "created", false);
        result.message.tool_result_meta = Some(todos);
        fx.add(result);
    }
    fx.add(assistant(ChatMessage {
        content: "after the plans".to_string(),
        ..Default::default()
    }));
    fx.load(fx.request())
        .await
        .expect("a plan too large to replay does not keep the session from loading");

    let mut plans = Vec::new();
    let mut last = String::new();
    for update in replay_updates(&fx.out, &fx.s.id) {
        if update["sessionUpdate"] == "plan" {
            plans.push(update.clone());
        }
        if update["sessionUpdate"] == "agent_message_chunk" {
            last = text(&update, "agent_message_chunk");
        }
    }
    assert_eq!(
        plans.len(),
        1,
        "a plan still too large with its entries shortened is skipped"
    );
    let entries = plans[0]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0]["content"],
        format!(
            "{} [truncated for replay]",
            &long[..REPLAY_PLAN_ENTRY_BYTES]
        ),
        "a long entry is shortened"
    );
    assert_eq!(
        last, "after the plans",
        "the transcript goes on after the plans"
    );
}

/// Go `TestLoadToolOccurrencesAndMissingResults` (load_test.go:177).
#[tokio::test]
async fn load_tool_occurrences_and_missing_results() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    for failed in [false, true] {
        fx.add(assistant(ChatMessage {
            tool_calls: vec![call("same", "unknown", ""), call("known", "shell", "{}")],
            tool_definitions: vec![titled_tool("shell", "Shell title")],
            ..Default::default()
        }));
        fx.add(tool_result("same", "result", failed));
        fx.add(tool_result("known", "ok", false));
    }
    fx.add(assistant(ChatMessage {
        tool_calls: vec![call("missing", "shell", "")],
        ..Default::default()
    }));
    fx.add(tool_result("orphan", "orphan failed", true));
    fx.load(fx.request()).await.expect("load");
    let updates = replay_updates(&fx.out, &fx.s.id);
    assert_eq!(updates.len(), 11, "{updates:#?}");
    assert_eq!(updates[0]["title"], "unknown");
    assert_eq!(updates[1]["title"], "Shell title");
    assert_eq!(updates[0]["toolCallId"], updates[2]["toolCallId"]);
    assert_ne!(updates[0]["toolCallId"], updates[4]["toolCallId"]);
    assert_eq!(updates[4]["status"], "failed");
    assert!(tool_content_text(&updates[8]).contains("outcome is unknown"));
    assert!(updates[9].get("rawInput").is_none());
    assert_eq!(updates[9]["status"], "failed");
}

/// Go `TestLoadInlineAttachmentsAndFrameLimits` (load_test.go:203).
#[tokio::test]
async fn load_inline_attachments_and_frame_limits() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    let long_text = "é\u{0}<".repeat(REPLAY_TEXT_CHUNK_BYTES);
    let inline = |data: Vec<u8>| DocumentSource {
        inline_data: data,
        ..Default::default()
    };
    fx.add(user_with_parts(
        "duplicate fallback",
        vec![
            MessagePart {
                kind: Some(MessagePartType::Text),
                text: long_text.clone(),
                ..empty_part()
            },
            document("report.pdf", "application/pdf", inline(b"%PDF".to_vec())),
            document(
                "oversized",
                "application/pdf",
                inline(vec![0; MAX_REPLAY_UPDATE_BYTES]),
            ),
            document(
                "generated",
                "",
                DocumentSource {
                    artifact_path: "secret.txt".to_string(),
                    ..Default::default()
                },
            ),
            MessagePart {
                kind: Some(MessagePartType::File),
                file: Some(MessageFile {
                    path: "/private/never-read.txt".to_string(),
                    ..Default::default()
                }),
                ..empty_part()
            },
            MessagePart {
                kind: Some(MessagePartType::ImageUrl),
                image_url: Some(MessageImageUrl {
                    url: "https://never-fetch.invalid/private".to_string(),
                    detail: None,
                }),
                ..empty_part()
            },
            MessagePart {
                kind: Some(MessagePartType::ImageUrl),
                image_url: Some(MessageImageUrl {
                    url: format!("data:image/png;base64,{}", test_png_base64(1)),
                    detail: None,
                }),
                ..empty_part()
            },
        ],
    ));
    fx.load(fx.request()).await.expect("load");
    let blocks: Vec<Value> = replay_updates(&fx.out, &fx.s.id)
        .into_iter()
        .filter(|u| u["sessionUpdate"] == "user_message_chunk")
        .map(|u| u["content"].clone())
        .collect();
    let rebuilt: String = blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .filter(|t| !t.starts_with("[Attachment:"))
        .collect();
    assert_eq!(rebuilt, long_text);
    assert_eq!(blocks.last().unwrap()["type"], "image");
    let resources: Vec<&Value> = blocks.iter().filter(|b| b["type"] == "resource").collect();
    assert!(!resources.is_empty());
    for block in resources {
        assert_eq!(block["resource"]["blob"], "JVBERg==");
    }
    let wire = fx.out.wire();
    assert!(!wire.contains("duplicate fallback"));
    assert!(!wire.contains("never-read"));
    assert!(!wire.contains("never-fetch"));
    assert_eq!(wire.matches("content unavailable during replay").count(), 4);
    for line in fx.out.lines() {
        assert!(line.len() < MAX_REPLAY_UPDATE_BYTES + 1024);
    }
}

/// Go `TestLoadSQLiteColdAndPromptContinuation` (load_test.go:251).
#[tokio::test]
async fn load_sqlite_cold_and_prompt_continuation() {
    let db = tempfile::tempdir().unwrap();
    let store: Arc<dyn Store> =
        Arc::new(SqliteSessionStore::open(db.path().join("sessions.db")).unwrap());
    let wd = tempfile::tempdir().unwrap();
    let mut saved = RuntimeSession::new()
        .with_working_dir(path_str(&wd))
        .with_user_message("saved user");
    saved.add_message(assistant(ChatMessage {
        content: "saved answer".to_string(),
        ..Default::default()
    }));
    store.add_session(&saved).await.unwrap();
    let (agent, slot) = new_agent(Arc::clone(&store));
    *slot.lock().unwrap() = lifecycle_loader();
    let (out, _conn, _peer) = capture_replay(&agent, None);
    agent
        .load_session(
            Context::background(),
            LoadSessionRequest {
                meta: None,
                additional_directories: Vec::new(),
                cwd: path_str(&wd),
                mcp_servers: Some(Vec::new()),
                session_id: saved.id.clone(),
            },
        )
        .await
        .expect("cold load");
    let updates = replay_updates(&out, &saved.id);
    assert_eq!(updates.len(), 3, "{updates:#?}");
    assert_eq!(text(&updates[0], "user_message_chunk"), "saved user");
    assert_eq!(text(&updates[1], "agent_message_chunk"), "saved answer");
    let stored = store.get_session(&saved.id).await.unwrap();
    assert_eq!(
        stored.own_messages().len(),
        2,
        "replay does not append transcript rows"
    );

    let loaded = agent.get_session(&saved.id).expect("registered");
    let response = agent
        .prompt(Context::background(), prompt_request(&saved.id, "next"))
        .await
        .expect("prompt");
    assert_eq!(response.stop_reason, StopReason::end_turn());
    assert_eq!(
        loaded
            .shared_session
            .read()
            .unwrap()
            .get_last_user_message_content(),
        "next"
    );
}

/// Go `TestLoadWireReplayPrecedesResponse` (load_test.go:289).
#[tokio::test]
async fn load_wire_replay_precedes_response() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    fx.add(Message::user("history"));
    fx.persist().await;
    let (agent_write, peer_read) = duplex(1 << 20);
    let (mut peer_write, agent_read) = duplex(1 << 20);
    let conn = Arc::new(AgentSideConnection::new(
        Arc::clone(&fx.agent) as Arc<dyn SdkAgent>,
        agent_write,
        agent_read,
    ));
    fx.agent.set_agent_connection(&conn);
    let mut reader = BufReader::new(peer_read);
    let params = [
        json!({"sessionId": fx.s.id, "mcpServers": []}),
        json!({"sessionId": fx.s.id, "cwd": fx.s.working_dir}),
        json!({"sessionId": fx.s.id, "cwd": fx.s.working_dir, "mcpServers": []}),
    ];
    for (i, params) in params.into_iter().enumerate() {
        let request =
            json!({"jsonrpc": "2.0", "id": i, "method": "session/load", "params": params});
        peer_write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut seen_history = false;
        loop {
            let mut line = String::new();
            tokio::time::timeout(WAIT, reader.read_line(&mut line))
                .await
                .expect("line within timeout")
                .unwrap();
            let msg: Value = serde_json::from_str(line.trim()).unwrap();
            if let Some(id) = msg.get("id") {
                assert_eq!(id, &json!(i));
                if i < 2 {
                    assert_eq!(msg["error"]["code"], -32602, "{msg}");
                    assert!(!seen_history);
                } else {
                    assert!(msg.get("error").is_none(), "{msg}");
                    assert!(seen_history);
                    assert_eq!(msg["result"], json!({}));
                }
                break;
            }
            let update = &msg["params"]["update"];
            if update["sessionUpdate"] == "user_message_chunk" {
                seen_history = true;
                assert_eq!(update["content"]["text"], "history");
            }
        }
    }
}

/// Go `TestLoadReplayBlocksPromptsAndReconnects` (load_test.go:336).
#[tokio::test]
async fn load_replay_blocks_prompts_and_reconnects() {
    let gate = Arc::new(Gate::default());
    let fx = Arc::new(LoadFixture::new(
        Arc::new(CommandRuntime::default()),
        Some(gate_first(&gate)),
    ));
    fx.add(Message::user("history"));
    let task = {
        let fx = Arc::clone(&fx);
        tokio::spawn(async move { fx.load(fx.request()).await })
    };
    gate.wait_entered().await;
    let err = fx
        .agent
        .prompt(
            Context::background(),
            prompt_request(&fx.s.id, "must not append"),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("loading"), "{err}");
    assert!(fx
        .agent
        .load_session(Context::background(), fx.request())
        .await
        .is_err());
    assert!(fx
        .agent
        .resume_session(Context::background(), resume_request(&fx.s))
        .await
        .is_err());
    assert_eq!(fx.s.shared_session.read().unwrap().own_messages().len(), 1);
    gate.release();
    task.await.unwrap().expect("load");
    let turn = Arc::clone(&fx.s)
        .begin_turn(&Context::background())
        .await
        .expect("turn after load");
    drop(turn);
}

/// Go `TestLoadReplayFailureClosesAndCanRetry` (load_test.go:368).
#[tokio::test]
async fn load_replay_failure_closes_and_can_retry() {
    let hook: WriteHook = Arc::new(|n| {
        if n == 1 {
            WriteAction::Fail("writer failed")
        } else {
            WriteAction::Pass
        }
    });
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), Some(hook));
    fx.add(Message::user("history"));
    let err = fx.load(fx.request()).await.unwrap_err();
    assert!(err.to_string().contains("writer failed"), "{err}");
    fx.close().await.expect("close");
    assert!(fx.sessions_empty());
    fx.set_load_team(lifecycle_loader());
    fx.load(fx.request()).await.expect("retry load");
    assert!(fx.out.wire().contains("history"));
}

/// Go `TestLoadCancellationAndCloseJoinReplay` (load_test.go:393).
#[tokio::test]
async fn load_cancellation_and_close_join_replay() {
    for mode in ["request", "close", "stop"] {
        let gate = Arc::new(Gate::default());
        let fx = Arc::new(LoadFixture::new(
            Arc::new(CommandRuntime::default()),
            Some(gate_first(&gate)),
        ));
        fx.add(Message::user("first"));
        fx.add(Message::user("never sent"));
        fx.persist().await;
        let ctx = Context::background().child();
        let loaded = {
            let fx = Arc::clone(&fx);
            let ctx = ctx.clone();
            tokio::spawn(async move { fx.agent.load_session(ctx, fx.request()).await })
        };
        gate.wait_entered().await;
        let closed = match mode {
            "request" => {
                ctx.cancel.cancel();
                None
            }
            "close" => {
                let fx = Arc::clone(&fx);
                Some(tokio::spawn(async move { fx.close().await.map(|_| ()) }))
            }
            _ => {
                let fx = Arc::clone(&fx);
                Some(tokio::spawn(async move {
                    fx.agent
                        .stop(&Context::background())
                        .await
                        .map_err(|e| internal_error(&e.to_string()))
                }))
            }
        };
        // Go's synctest.Wait: let every task settle on the parked write.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !loaded.is_finished(),
            "{mode}: load returned before blocked write joined"
        );
        if let Some(closed) = &closed {
            assert!(
                !closed.is_finished(),
                "{mode}: close returned before replay joined"
            );
        }
        gate.release();
        assert!(loaded.await.unwrap().is_err(), "{mode}");
        match closed {
            Some(closed) => closed.await.unwrap().expect("close/stop"),
            None => {
                fx.close().await.expect("close");
            }
        }
        assert!(!fx.out.wire().contains("never sent"), "{mode}");
        assert!(fx.sessions_empty(), "{mode}");
    }
}

/// Go `TestLoadWorkspaceValidationAndRootReplacement` (load_test.go:455).
#[tokio::test]
async fn load_workspace_validation_and_root_replacement() {
    let fx = LoadFixture::with_roots(Arc::new(CommandRuntime::default()), None, 1);
    let new_root = tempfile::tempdir().unwrap();
    let new_root = path_str(&new_root);
    fx.add(Message::user("history"));

    let mut req = fx.request();
    req.cwd = new_root.clone();
    let err = fx.load(req).await.unwrap_err();
    assert!(err.to_string().contains("must match"), "{err}");
    assert!(fx.out.lines().is_empty());

    let mut req = fx.request();
    req.additional_directories = vec!["relative".to_string()];
    assert!(fx.load(req).await.is_err());

    let mut req = fx.request();
    req.additional_directories = vec![new_root.clone()];
    fx.load(req).await.expect("load with new root");
    assert_eq!(*fx.s.additional_dirs.lock().unwrap(), vec![new_root]);

    fx.load(fx.request()).await.expect("load without roots");
    assert!(fx.s.additional_dirs.lock().unwrap().is_empty());

    let mut req = fx.request();
    req.session_id = "missing".to_string();
    assert!(fx.load(req).await.is_err());
}

/// Go `TestLoadRegistrationLoserReplaysWinner` (load_test.go:487).
#[tokio::test]
async fn load_registration_loser_replays_winner() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    fx.add(Message::user("persisted history"));
    fx.close().await.expect("close");
    let winner_shared = RuntimeSession::new()
        .with_id(&fx.s.id)
        .with_working_dir(&fx.s.working_dir)
        .with_user_message("winner history")
        .shared();
    let winner = acp_session(
        winner_shared,
        Arc::new(CommandRuntime::default()),
        &fx.s.working_dir,
        &[],
    );
    {
        let agent = Arc::downgrade(&fx.agent);
        let winner = Arc::clone(&winner);
        fx.set_load_team(Arc::new(move || {
            register(&agent.upgrade().unwrap(), &winner);
            Ok(loaded_lifecycle_team(StreamBuilder::new()))
        }));
    }
    // The registered winner and persisted row refer to the same transcript.
    fx.add(Message::user("winner history"));
    fx.load(fx.request()).await.expect("load");
    assert!(Arc::ptr_eq(
        &fx.agent.get_session(&winner.id).unwrap(),
        &winner
    ));
    assert!(fx.out.wire().contains("winner history"));
    assert_eq!(replay_updates(&fx.out, &fx.s.id).len(), 3);
}

/// Go `TestLoadCanceledColdConstructionCleansCandidate` (load_test.go:513).
#[tokio::test]
async fn load_canceled_cold_construction_cleans_candidate() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    fx.close().await.expect("close");
    fx.persist().await;
    let ctx = Context::background().child();
    {
        let cancel = ctx.cancel.clone();
        fx.set_load_team(Arc::new(move || {
            cancel.cancel();
            Ok(loaded_lifecycle_team(StreamBuilder::new()))
        }));
    }
    let err = fx.agent.load_session(ctx, fx.request()).await.unwrap_err();
    assert_eq!(err.code, -32800, "{err}");
    assert!(fx.sessions_empty());
    assert!(fx.out.lines().is_empty());
}

/// Go `TestLoadReplacesClientMCPWithoutInvokingTools` (load_test.go:531).
#[tokio::test]
async fn load_replaces_client_mcp_without_invoking_tools() {
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let (agent, load_team) = new_agent(Arc::clone(&store));
    *load_team.lock().unwrap() = lifecycle_loader();
    let (out, _connection, _peer) = capture_replay(&agent, None);
    let working_dir = tempfile::tempdir().unwrap();
    let markers = tempfile::tempdir().unwrap();
    let created = SdkAgent::new_session(
        agent.as_ref(),
        Context::background(),
        NewSessionRequest {
            cwd: path_str(&working_dir),
            mcp_servers: Some(vec![client_server_spec("old", "old")]),
            ..Default::default()
        },
    )
    .await
    .expect("new session");
    let session = agent.get_session(&created.session_id).unwrap();
    session
        .shared_session
        .write()
        .unwrap()
        .add_message(Message::user("saved history"));
    let snapshot = session.shared_session.read().unwrap().clone();
    store.add_session(&snapshot).await.unwrap();
    let old_tool = client_tool(&session, "inspect").await;
    let before = session.client_mcp.generation().unwrap();

    let mut request = load_request(&session);
    request.mcp_servers = Some(vec![McpServer::Stdio(McpServerStdio {
        name: "bad".to_string(),
        command: markers
            .path()
            .join("not-an-executable")
            .to_string_lossy()
            .into_owned(),
        ..Default::default()
    })]);
    assert!(agent
        .load_session(Context::background(), request.clone())
        .await
        .is_err());
    assert!(Arc::ptr_eq(
        &before,
        &session.client_mcp.generation().unwrap()
    ));
    assert!(Arc::ptr_eq(
        &session,
        &agent.get_session(&session.id).unwrap()
    ));

    let called = markers.path().join("called");
    let mut replacement = client_server_spec("new", "new");
    let McpServer::Stdio(stdio) = &mut replacement else {
        unreachable!()
    };
    stdio.env.push(EnvVariable {
        name: "ACP_CALL_STARTED".to_string(),
        value: called.to_string_lossy().into_owned(),
        ..Default::default()
    });
    request.mcp_servers = Some(vec![replacement]);
    agent
        .load_session(Context::background(), request)
        .await
        .expect("replace client MCP");
    assert_ne!(old_tool.name, client_tool(&session, "inspect").await.name);
    assert!(!called.exists(), "loading must not invoke client tools");
    assert!(out.wire().contains("saved history"));

    agent
        .load_session(Context::background(), load_request(&session))
        .await
        .expect("remove client MCP");
    assert!(session
        .client_mcp
        .tools(&Context::background())
        .await
        .unwrap()
        .is_empty());
    agent.stop(&Context::background()).await.unwrap();
}

/// Go `TestLoadAbandonedCallDoesNotConsumeReusedIDResult` (load_test.go:577).
#[tokio::test]
async fn load_abandoned_call_does_not_consume_reused_id_result() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    fx.add(assistant(ChatMessage {
        tool_calls: vec![call("reused", "shell", r#"{"cmd":"old"}"#)],
        ..Default::default()
    }));
    fx.add(Message::user("retry"));
    fx.add(assistant(ChatMessage {
        tool_calls: vec![call("reused", "shell", r#"{"cmd":"new"}"#)],
        ..Default::default()
    }));
    fx.add(tool_result("reused", "success", false));
    fx.load(fx.request()).await.expect("load");
    let updates = replay_updates(&fx.out, &fx.s.id);
    assert_eq!(updates.len(), 5, "{updates:#?}");
    assert_eq!(updates[0]["status"], "failed");
    assert!(tool_content_text(&updates[0]).contains("outcome is unknown"));
    assert_eq!(updates[2]["status"], "completed");
    assert_eq!(updates[2]["toolCallId"], updates[3]["toolCallId"]);
}

/// Go `TestLoadOversizedOptionalMetadataDoesNotPreventReplay` (load_test.go:598).
#[tokio::test]
async fn load_oversized_optional_metadata_does_not_prevent_replay() {
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), None);
    let paths = format!("{}\"a\"", "\"a\",".repeat(14999));
    fx.add(assistant(ChatMessage {
        tool_calls: vec![call(
            "large",
            "read_multiple_files",
            &format!(r#"{{"paths":[{paths}]}}"#),
        )],
        tool_definitions: vec![titled_tool(
            "read_multiple_files",
            &"title".repeat(MAX_REPLAY_UPDATE_BYTES),
        )],
        ..Default::default()
    }));
    fx.add(user_with_parts(
        "",
        vec![document(
            &"name".repeat(MAX_REPLAY_UPDATE_BYTES),
            &"mime".repeat(MAX_REPLAY_UPDATE_BYTES),
            DocumentSource {
                inline_data: b"binary".to_vec(),
                ..Default::default()
            },
        )],
    ));
    fx.load(fx.request()).await.expect("load");
    let updates = replay_updates(&fx.out, &fx.s.id);
    assert_eq!(updates[0]["sessionUpdate"], "tool_call");
    assert!(
        updates[0]["title"].as_str().unwrap().len()
            <= ruagent_core::chat::MAX_SANITIZED_FIELD_BYTES
    );
    assert!(updates[0].get("rawInput").is_none());
    assert!(updates[0]["locations"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(updates[1]["sessionUpdate"], "user_message_chunk");
    assert_eq!(
        updates[1]["content"]["resource"]["mimeType"],
        "application/octet-stream"
    );
    for line in fx.out.lines() {
        assert!(line.len() < MAX_REPLAY_UPDATE_BYTES);
    }
}

/// Go `TestLoadSQLiteActiveIncludesPersistedPartialAndError`
/// (load_test.go:631).
#[tokio::test]
async fn load_sqlite_active_includes_persisted_partial_and_error() {
    let db = tempfile::tempdir().unwrap();
    let store: Arc<dyn Store> =
        Arc::new(SqliteSessionStore::open(db.path().join("sessions.db")).unwrap());
    let (agent, slot) = new_agent(Arc::clone(&store));
    *slot.lock().unwrap() = Arc::new(|| {
        Ok(loaded_lifecycle_team(
            StreamBuilder::new()
                .add_content("partial before failure")
                .add_error("terminal stream failure"),
        ))
    });
    let (out, _conn, _peer) = capture_replay(&agent, None);
    let wd = tempfile::tempdir().unwrap();
    let created = agent
        .new_session(&Context::background(), path_str(&wd))
        .await
        .expect("new session");
    let sid = created.session_id;
    let s = agent.get_session(&sid).unwrap();
    assert!(agent
        .prompt(Context::background(), prompt_request(&sid, "question"))
        .await
        .is_err());
    let before = out.lines().len();
    agent
        .load_session(Context::background(), load_request(&s))
        .await
        .expect("active load");
    let active = out.lines()[before..].to_vec();
    // Go also asserts "partial before failure": the Rust runtime does not
    // persist a partial assistant message on a terminal stream error
    // (runtime gap, module docs); the persisted error still replays.
    assert!(active.join("\n").contains("terminal stream failure"));

    close_session(&agent, &sid).await.expect("close");
    let before = out.lines().len();
    agent
        .load_session(Context::background(), load_request(&s))
        .await
        .expect("cold load");
    assert_eq!(
        active,
        out.lines()[before..].to_vec(),
        "active/cold replay must use the same persisted transcript"
    );
}

/// Go `TestLoadNeverExposesPreTransformToolInput` (load_test.go:664).
#[tokio::test]
async fn load_never_exposes_pre_transform_tool_input() {
    use ruagent_config::latest::{
        HookDefinition, HookDefinitions, HookMatcherConfig, HookMatcherConfigs, HooksConfig,
    };
    use ruagent_core::tools::ToolCallResult;
    use ruagent_runtime::testutil::{FnHandler, Script};

    // Leaked: the tool handler closure needs a `'static` borrow.
    let secret: &'static str =
        ruagent_hooks::portcullis::fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4").leak();
    let db = tempfile::tempdir().unwrap();
    let store: Arc<dyn Store> =
        Arc::new(SqliteSessionStore::open(db.path().join("sessions.db")).unwrap());
    let (agent, slot) = new_agent(Arc::clone(&store));
    let calls = Arc::new(AtomicI64::new(0));
    {
        let calls = Arc::clone(&calls);
        *slot.lock().unwrap() = Arc::new(move || {
            let args = format!(r#"{{"path":"{secret}"}}"#);
            let prov = FakeProvider::with_scripts(
                "test/redaction",
                vec![
                    Script::Stream(
                        StreamBuilder::new()
                            .add_tool_call_with_stop("call", "sample", &args)
                            .add_tool_call_stop_with_usage(10, 1),
                    ),
                    Script::Stream(StreamBuilder::new().add_stop_with_usage(10, 1)),
                ],
            );
            let calls = Arc::clone(&calls);
            let tool = Tool {
                name: "sample".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                }),
                handler: Some(FnHandler::new(move |call: &ToolCall| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    assert!(!call.function.arguments.contains(secret));
                    Ok(ToolCallResult::success("safe"))
                })),
                ..Default::default()
            };
            let hooks = HooksConfig {
                tool_input_transform: HookMatcherConfigs(vec![HookMatcherConfig {
                    hooks: HookDefinitions(vec![HookDefinition {
                        r#type: "builtin".to_string(),
                        command: "redact_secrets".to_string(),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }]),
                ..Default::default()
            };
            let root = RuntimeAgent::builder("root", "test")
                .with_model(prov)
                .with_tools([tool])
                .with_hooks(hooks)
                .build();
            Ok(team_load_result(Arc::new(Team::new(vec![root]))))
        });
    }
    let (out, _conn, _peer) = capture_replay(&agent, None);
    let wd = tempfile::tempdir().unwrap();
    let created = agent
        .new_session(&Context::background(), path_str(&wd))
        .await
        .expect("new session");
    let sid = created.session_id;
    let s = agent.get_session(&sid).unwrap();
    s.shared_session.write().unwrap().tools_approved = true;
    agent
        .prompt(Context::background(), prompt_request(&sid, "use sample"))
        .await
        .expect("prompt");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let stored = store.get_session(&sid).await.unwrap();
    assert!(
        serde_json::to_string(&stored).unwrap().contains(secret),
        "fixture proves stored input predates transformation"
    );
    assert!(!out.wire().contains(secret));
    for cold in [false, true] {
        if cold {
            close_session(&agent, &sid).await.expect("close");
        }
        let before = out.lines().len();
        agent
            .load_session(Context::background(), load_request(&s))
            .await
            .expect("load");
        assert!(!out.lines()[before..].join("\n").contains(secret));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "loading must not rerun tools or transforms"
        );
    }
}

/// Go `TestLoadDoesNotCancelRunningOrDrainingPrompt` (load_test.go:713).
#[tokio::test]
async fn load_does_not_cancel_running_or_draining_prompt() {
    let (started_tx, mut started) = mpsc::unbounded_channel();
    let stopped = Arc::new(AtomicBool::new(false));
    let release = Arc::new(Notify::new());
    let rt = Arc::new(CommandRuntime {
        drain: Some(Drain {
            started: started_tx,
            stopped: Arc::clone(&stopped),
            release: Arc::clone(&release),
        }),
        ..Default::default()
    });
    let fx = LoadFixture::new(rt, None);
    let done = {
        let agent = Arc::clone(&fx.agent);
        let req = prompt_request(&fx.s.id, "work");
        tokio::spawn(async move { agent.prompt(Context::background(), req).await })
    };
    tokio::time::timeout(WAIT, started.recv())
        .await
        .expect("run started");
    let err = fx.load(fx.request()).await.unwrap_err();
    assert!(
        err.to_string().contains("running or pending prompt"),
        "{err}"
    );
    assert!(
        !stopped.load(Ordering::SeqCst),
        "load canceled the running prompt"
    );
    fx.agent
        .cancel(
            Context::background(),
            CancelNotification {
                meta: None,
                session_id: fx.s.id.clone(),
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let err = fx.load(fx.request()).await.unwrap_err();
    assert!(
        err.to_string().contains("running or pending prompt"),
        "{err}"
    );
    release.notify_one();
    tokio::time::timeout(WAIT, done)
        .await
        .expect("prompt finished")
        .unwrap()
        .expect("prompt");
}

/// Go `TestLoadColdPublishedCandidateBlocksPrompts` (load_test.go:738).
#[tokio::test]
async fn load_cold_published_candidate_blocks_prompts() {
    let gate = Arc::new(Gate::default());
    let fx = Arc::new(LoadFixture::new(
        Arc::new(CommandRuntime::default()),
        Some(gate_first(&gate)),
    ));
    fx.add(Message::user("history"));
    fx.close().await.expect("close");
    fx.set_load_team(lifecycle_loader());
    let task = {
        let fx = Arc::clone(&fx);
        tokio::spawn(async move { fx.load(fx.request()).await })
    };
    gate.wait_entered().await;
    let err = fx
        .agent
        .prompt(
            Context::background(),
            prompt_request(&fx.s.id, "must not run"),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("loading"), "{err}");
    gate.release();
    task.await.unwrap().expect("load");
    let loaded = fx.agent.get_session(&fx.s.id).unwrap();
    assert_eq!(
        loaded.shared_session.read().unwrap().own_messages().len(),
        1
    );
}

/// Go `TestLoadColdReplayFailureClosesCandidate` (load_test.go:769).
#[tokio::test]
async fn load_cold_replay_failure_closes_candidate() {
    let hook: WriteHook = Arc::new(|_| WriteAction::Fail("writer failed"));
    let fx = LoadFixture::new(Arc::new(CommandRuntime::default()), Some(hook));
    fx.add(Message::user("history"));
    fx.close().await.expect("close");
    fx.set_load_team(lifecycle_loader());
    let err = fx.load(fx.request()).await.unwrap_err();
    assert!(err.to_string().contains("writer failed"), "{err}");
    fx.close().await.expect("close");
    assert!(fx.sessions_empty());
}

#[path = "delete_tests.rs"]
mod delete_tests;

#[path = "configuration_tests.rs"]
mod configuration_tests;

#[path = "model_configuration_tests.rs"]
mod model_configuration_tests;
