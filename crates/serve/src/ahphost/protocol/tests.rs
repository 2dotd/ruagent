//! Port of `pkg/ahphost/protocol/server_test.go` + the `internal/ahptest`
//! harness (`ahptest.go`), over the in-memory transport seam (S-2) instead
//! of a real WebSocket.
//!
//! Harness mapping:
//! - `ahptest.Host`/`Serve` → [`Host`] + [`serve_notes`]: the server with
//!   the notes feature registered; connections spawn on dial.
//! - `ahp.Client` → [`TestClient`]: a driver task routes JSON-RPC responses
//!   to waiters and `"action"` notifications into one event queue
//!   (Go gives every subscription its own queue; the port's tests filter by
//!   origin channel, so one queue per client is equivalent).
//! - `ahptest.Accepted` → [`TestClient::accepted`]: dispatch, then read the
//!   echo whose `origin.clientSeq` matches.
//! - `assert.Eventually` → [`eventually`] (Tick/WaitTimeout, as Go).

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch, Mutex as TokioMutex, Notify};

use super::conn::{Transport, TransportError};
use super::hub::{Channel, Follower, ReduceOutcome, Releaser, Tx};
use super::jsonrpc::{errorf, RpcMessage};
use super::server::{Ctx, Rule, Server};
use crate::ahphost::types::{
    ActionEnvelope, ActionType, ChatDraftChangedAction, ChatIsReadChangedAction, ChatState,
    DispatchActionParams, Implementation, InitializeParams, InitializeResult, JsonRpcError,
    ListSessionsParams, ReconnectParams, ReconnectResult, SnapshotState, StateAction,
    SubscribeParams, SubscribeResult, URI, ERROR_CODE_INTERNAL_ERROR, ERROR_CODE_INVALID_REQUEST,
    ERROR_CODE_METHOD_NOT_FOUND, ERROR_CODE_NOT_FOUND, ERROR_CODE_UNSUPPORTED_PROTOCOL_VERSION,
    ROOT_RESOURCE_URI,
};

/// Decodes a result value; a decode failure is a test bug, never a host
/// behaviour, so it panics (Go's `require.NoError`).
fn decode<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap_or_else(|e| panic!("decode result: {e}"))
}

/// Go `ahptest.WaitTimeout`.
const WAIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Go `ahptest.Tick`.
const TICK: Duration = Duration::from_millis(10);
/// Go `ahptest.ClientID`.
const CLIENT_ID: &str = "c1";

const LEADER: &str = "ahp-chat:/leader";
const FOLLOWER: &str = "ahp-chat:/follower";
const WATCHED: &str = "ahp-chat:/watched";

/// Go `ahptest.eventually`.
async fn eventually(pred: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while !pred() {
        assert!(
            Instant::now() < deadline,
            "condition not met within WaitTimeout"
        );
        tokio::time::sleep(TICK).await;
    }
}

// ─── transport seam (S-2): in-memory duplex ────────────────────────────────

/// An in-memory [`Transport`]: frames in from a channel, frames out to
/// another. `close` wakes any pending read (Go: the websocket dies); the
/// client side ends when this transport — and with it `out_tx` — is
/// dropped, after the channel has delivered every buffered frame.
struct MemTransport {
    in_rx: TokioMutex<mpsc::Receiver<Vec<u8>>>,
    out_tx: mpsc::Sender<Vec<u8>>,
    /// Woken by `close` so a pending `read` ends (Go: the websocket dies).
    wake: Notify,
}

impl MemTransport {
    fn new(in_rx: mpsc::Receiver<Vec<u8>>, out_tx: mpsc::Sender<Vec<u8>>, wake: Notify) -> Self {
        Self {
            in_rx: TokioMutex::new(in_rx),
            out_tx,
            wake,
        }
    }
}

#[async_trait::async_trait]
impl Transport for MemTransport {
    async fn read(&self) -> Result<Vec<u8>, TransportError> {
        let mut rx = self.in_rx.lock().await;
        tokio::select! {
            frame = rx.recv() => frame.ok_or(TransportError::Closed),
            _ = self.wake.notified() => Err(TransportError::Closed),
        }
    }

    async fn write(&self, frame: Vec<u8>) -> Result<(), TransportError> {
        self.out_tx.send(frame).await.map_err(|_| TransportError::Closed)
    }

    fn close(&self) {
        // notify_one stores a permit, so a read that starts after close
        // also ends immediately.
        self.wake.notify_one();
    }
}

// ─── client ────────────────────────────────────────────────────────────────

/// The test client: sends frames, answers its own requests, and collects
/// action echoes into one queue (Go: per-subscription queues; see module
/// doc).
struct TestClient {
    tx: mpsc::Sender<Vec<u8>>,
    next_id: Arc<AtomicI64>,
    client_seq: Arc<AtomicI64>,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<RpcMessage>>>>,
    events_rx: TokioMutex<mpsc::Receiver<ActionEnvelope>>,
    /// Set when the driver sees the host end the connection.
    done_rx: watch::Receiver<bool>,
}

impl TestClient {
    fn new(host_rx: mpsc::Receiver<Vec<u8>>, tx: mpsc::Sender<Vec<u8>>) -> Self {
        let pending: Arc<Mutex<HashMap<i64, oneshot::Sender<RpcMessage>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, events_rx) = mpsc::channel(4096);
        let (done_tx, done_rx) = watch::channel(false);
        tokio::spawn(driver(host_rx, pending.clone(), events_tx, done_tx));
        Self {
            tx,
            next_id: Arc::new(AtomicI64::new(0)),
            client_seq: Arc::new(AtomicI64::new(0)),
            pending,
            events_rx: TokioMutex::new(events_rx),
            done_rx,
        }
    }

    /// Go `client.Request`: returns the result, or the JSON-RPC error.
    async fn request(&self, method: &str, params: Value) -> Result<Value, JsonRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::AcqRel) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);
        let frame = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .expect("encode request");
        self.tx.send(frame).await.expect("host transport gone");
        let msg = tokio::time::timeout(WAIT_TIMEOUT, rx)
            .await
            .unwrap_or_else(|_| panic!("no response to {method} within WaitTimeout"))
            .expect("driver dropped the response");
        match msg.error {
            Some(err) => Err(err),
            None => Ok(msg.result.unwrap_or(Value::Null)),
        }
    }

    /// The request as a task, for tests that keep reading while it runs.
    fn request_handle(
        &self,
        method: &str,
        params: Value,
    ) -> tokio::task::JoinHandle<Result<Value, JsonRpcError>> {
        let tx = self.tx.clone();
        let pending = self.pending.clone();
        let next_id = self.next_id.clone();
        let method = method.to_string();
        tokio::spawn(async move {
            let id = next_id.fetch_add(1, Ordering::AcqRel) + 1;
            let (oneshot_tx, rx) = oneshot::channel();
            pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, oneshot_tx);
            let frame = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            }))
            .expect("encode request");
            if tx.send(frame).await.is_err() {
                panic!("host transport gone");
            }
            let msg = tokio::time::timeout(WAIT_TIMEOUT, rx)
                .await
                .unwrap_or_else(|_| panic!("no response to {method} within WaitTimeout"))
                .expect("driver dropped the response");
            match msg.error {
                Some(err) => Err(err),
                None => Ok(msg.result.unwrap_or(Value::Null)),
            }
        })
    }

    async fn notify(&self, method: &str, params: Value) {
        let frame = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .expect("encode notification");
        self.tx.send(frame).await.expect("host transport gone");
    }

    /// Go `client.Initialize`.
    async fn initialize(
        &self,
        client_id: &str,
        versions: &[&str],
        subs: &[&str],
    ) -> Result<InitializeResult, JsonRpcError> {
        let params = InitializeParams {
            channel: ROOT_RESOURCE_URI.to_string(),
            protocol_versions: versions.iter().map(|v| (*v).to_string()).collect(),
            client_id: client_id.to_string(),
            initial_subscriptions: subs.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        };
        let value = self
            .request("initialize", serde_json::to_value(params).expect("encode"))
            .await?;
        Ok(decode(value))
    }

    /// Go `client.Subscribe`.
    async fn subscribe(&self, channel: &str) -> Result<SubscribeResult, JsonRpcError> {
        let params = SubscribeParams {
            channel: channel.to_string(),
            ..Default::default()
        };
        let value = self
            .request("subscribe", serde_json::to_value(params).expect("encode"))
            .await?;
        Ok(decode(value))
    }

    /// Go `client.Unsubscribe` (a notification).
    async fn unsubscribe(&self, channel: &str) {
        self.notify("unsubscribe", json!({ "channel": channel })).await;
    }

    /// Go `client.Reconnect`.
    async fn reconnect(
        &self,
        client_id: &str,
        last_seen: i64,
        subs: &[&str],
    ) -> Result<ReconnectResult, JsonRpcError> {
        let params = ReconnectParams {
            channel: ROOT_RESOURCE_URI.to_string(),
            client_id: client_id.to_string(),
            last_seen_server_seq: last_seen,
            subscriptions: subs.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        };
        let value = self
            .request("reconnect", serde_json::to_value(params).expect("encode"))
            .await?;
        ReconnectResult::from_value(value).map_err(|e| JsonRpcError {
            code: ERROR_CODE_INTERNAL_ERROR,
            message: e,
            data: None,
        })
    }

    /// Go `client.Dispatch`: sends the action, returns its client seq.
    async fn dispatch(&self, channel: &str, action: &StateAction) -> i64 {
        let seq = self.client_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let params = DispatchActionParams {
            channel: channel.to_string(),
            client_seq: seq,
            action: action.clone(),
        };
        self.notify("dispatchAction", serde_json::to_value(params).expect("encode"))
            .await;
        seq
    }

    /// Go `ahptest.Accepted`: dispatch and report whether the host accepted
    /// it, from the echo's origin and rejection reason.
    async fn accepted(&self, channel: &str, action: &StateAction) -> bool {
        let seq = self.dispatch(channel, action).await;
        loop {
            let env = self.next_action().await;
            if env
                .origin
                .as_ref()
                .is_some_and(|origin| origin.client_seq == seq)
            {
                return env.rejection_reason.is_none();
            }
        }
    }

    /// Go `next`: the next action envelope (any channel; Go subscriptions
    /// queue per channel, tests here read in dispatch order).
    async fn next_action(&self) -> ActionEnvelope {
        let mut rx = self.events_rx.lock().await;
        tokio::time::timeout(WAIT_TIMEOUT, rx.recv())
            .await
            .expect("no action within WaitTimeout")
            .expect("event queue closed")
    }

    /// Waits until the host ends the connection (Go: read error).
    async fn wait_done(&self) {
        let mut done_rx = self.done_rx.clone();
        tokio::time::timeout(WAIT_TIMEOUT, done_rx.wait_for(|done| *done))
            .await
            .expect("the host did not close the connection within WaitTimeout")
            .expect("receiver gone");
    }
}

/// The driver task: routes responses to their waiters and action
/// notifications into the event queue.
async fn driver(
    mut host_rx: mpsc::Receiver<Vec<u8>>,
    pending: Arc<Mutex<HashMap<i64, oneshot::Sender<RpcMessage>>>>,
    events_tx: mpsc::Sender<ActionEnvelope>,
    done_tx: watch::Sender<bool>,
) {
    // Ends when the host drops the transport (every buffered frame is
    // delivered before `None`). A select on a close notice would be wrong:
    // select! picks randomly among ready branches, so a response written
    // just before the close could be dropped unread.
    while let Some(frame) = host_rx.recv().await {
        let Ok(msg) = serde_json::from_slice::<RpcMessage>(&frame) else {
            continue;
        };
        if msg.id.is_some() {
            if let Some(id) = msg.id.as_ref().and_then(Value::as_i64) {
                let waiter = pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(msg);
                }
            }
            continue;
        }
        if msg.method.as_deref() == Some("action") {
            if let Some(params) = &msg.params {
                if let Ok(env) = serde_json::from_value::<ActionEnvelope>(params.clone()) {
                    let _ = events_tx.send(env).await;
                }
            }
        }
    }
    let _ = done_tx.send(true);
}

// ─── host ──────────────────────────────────────────────────────────────────

/// Go `ahptest.Host`: a server under test.
struct Host {
    server: Arc<Server>,
    shutdown_tx: watch::Sender<bool>,
}

impl Host {
    /// Go `ahptest.Host.Dial`: connects a client that has not initialized.
    fn dial(&self) -> TestClient {
        let (client_tx, client_rx) = mpsc::channel(4096);
        let (host_tx, host_rx) = mpsc::channel(4096);
        let transport = Arc::new(MemTransport::new(client_rx, host_tx, Notify::new()));
        let client = TestClient::new(host_rx, client_tx);
        self.server
            .clone()
            .spawn_connection(transport, self.shutdown_tx.subscribe());
        client
    }

    /// Go `ahptest.Host.Connect`: connects and initializes as ClientID.
    async fn connect(&self, subs: &[&str]) -> (TestClient, InitializeResult) {
        let client = self.dial();
        let result = client
            .initialize(CLIENT_ID, &["1.0.0"], subs)
            .await
            .expect("initialize failed");
        (client, result)
    }
}

/// Go `serveNotes`: a server with the notes feature registered.
fn serve_notes() -> (Host, Notes) {
    let notes = Notes::new();
    let server = Server::new(Implementation {
        name: "test".to_string(),
        ..Default::default()
    });
    notes.register(&server);
    let (shutdown_tx, _) = watch::channel(false);
    (
        Host {
            server: Arc::new(server),
            shutdown_tx,
        },
        notes,
    )
}

// ─── the notes feature ─────────────────────────────────────────────────────

/// Go `note`: a channel of chat state. The fake reducer applies only
/// `chat/isReadChanged` — the protocol engine tests exercise routing, not
/// the chat state machine (the `reduce/` slice gates that).
struct Note {
    state: Mutex<ChatState>,
}

impl Note {
    fn new(uri: &str) -> Self {
        Self {
            state: Mutex::new(ChatState {
                resource: uri.to_string(),
                title: uri.to_string(),
                turns: Vec::new(),
                ..Default::default()
            }),
        }
    }
}

impl Channel for Note {
    fn snapshot(&self) -> SnapshotState {
        SnapshotState::ChatState(
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }

    fn reduce(&self, action: &StateAction) -> ReduceOutcome {
        if matches!(action, StateAction::ChatIsReadChanged(_)) {
            ReduceOutcome::Applied
        } else {
            ReduceOutcome::NoOp
        }
    }
}

/// Go `leadingNote`: has the follower's read state follow its own.
struct LeadingNote {
    note: Note,
}

impl Channel for LeadingNote {
    fn snapshot(&self) -> SnapshotState {
        self.note.snapshot()
    }

    fn reduce(&self, action: &StateAction) -> ReduceOutcome {
        self.note.reduce(action)
    }

    fn follower(&self) -> Option<&dyn Follower> {
        Some(self)
    }
}

impl Follower for LeadingNote {
    fn applied(&self, tx: &mut Tx<'_>, action: &StateAction) {
        if let StateAction::ChatIsReadChanged(a) = action {
            tx.dispatch(FOLLOWER.to_string(), read_action(a.is_read));
        }
    }
}

/// Go `releasableNote`: lives while it has subscribers.
struct ReleasableNote {
    note: Note,
    released: Arc<AtomicBool>,
}

impl Channel for ReleasableNote {
    fn snapshot(&self) -> SnapshotState {
        self.note.snapshot()
    }

    fn reduce(&self, action: &StateAction) -> ReduceOutcome {
        self.note.reduce(action)
    }

    fn releaser(&self) -> Option<&dyn Releaser> {
        Some(self)
    }
}

impl Releaser for ReleasableNote {
    fn release(&self) {
        self.released.store(true, Ordering::Release);
    }
}

/// Go `readAction`.
fn read_action(is_read: bool) -> StateAction {
    StateAction::ChatIsReadChanged(ChatIsReadChangedAction {
        r#type: ActionType::ChatIsReadChanged,
        is_read,
    })
}

/// Go `notes`: a feature serving three notes; only ClientID marks them
/// read.
#[derive(Clone)]
struct Notes {
    marked: Arc<AtomicI32>,
    released: Arc<AtomicBool>,
    /// Set once the "wait" query runs; the query answers once `proceed`
    /// is set, which [`Notes::release`] does.
    waiting: Arc<watch::Sender<bool>>,
    proceed: Arc<AtomicBool>,
    proceed_wake: Arc<Notify>,
}

impl Notes {
    fn new() -> Self {
        Self {
            marked: Arc::new(AtomicI32::new(0)),
            released: Arc::new(AtomicBool::new(false)),
            waiting: Arc::new(watch::channel(false).0),
            proceed: Arc::new(AtomicBool::new(false)),
            proceed_wake: Arc::new(Notify::new()),
        }
    }

    /// Go `f.release` (sync.OnceFunc around closing proceed).
    fn release(&self) {
        if !self.proceed.swap(true, Ordering::AcqRel) {
            self.proceed_wake.notify_one();
        }
    }

    /// Go `notes.Register`.
    fn register(&self, server: &Server) {
        server.hub().r#do(|tx| {
            let _ = tx.add(LEADER.to_string(), Arc::new(LeadingNote { note: Note::new(LEADER) }));
            let _ = tx.add(FOLLOWER.to_string(), Arc::new(Note::new(FOLLOWER)));
            let _ = tx.add(
                WATCHED.to_string(),
                Arc::new(ReleasableNote {
                    note: Note::new(WATCHED),
                    released: self.released.clone(),
                }),
            );
        });
        server.handle("whoami", |ctx: Ctx, _p: ListSessionsParams| async move {
            Ok(ctx.client_id().to_string())
        });
        let marked = self.marked.clone();
        server.handle_query("marked", move |_ctx: Ctx, _p: ListSessionsParams| {
            let marked = marked.clone();
            async move { Ok(marked.load(Ordering::Acquire)) }
        });
        let notes = self.clone();
        server.handle_query("wait", move |_ctx: Ctx, _p: ListSessionsParams| {
            let notes = notes.clone();
            async move {
                let _ = notes.waiting.send(true);
                loop {
                    if notes.proceed.load(Ordering::Acquire) {
                        break;
                    }
                    notes.proceed_wake.notified().await;
                }
                Ok("done".to_string())
            }
        });
        let marked = self.marked.clone();
        server.on_action(move |ctx: Ctx, _channel: URI, _action: ChatIsReadChangedAction| {
                let caller = ctx.client_id().to_string();
                let marked = marked.clone();
                Rule {
                    validate: Some(Arc::new(move |ch: &dyn Channel| {
                        if ch.releaser().is_some() {
                            Err(errorf(0, "watched notes are read-only"))
                        } else if caller != CLIENT_ID {
                            Err(errorf(0, format!("only {CLIENT_ID} marks notes")))
                        } else {
                            Ok(())
                        }
                    })),
                    effect: Some(Arc::new(move || {
                        marked.fetch_add(1, Ordering::AcqRel);
                    })),
                }
        });
        server.on_initialize(|r| {
            r.default_directory = Some("file:///notes".to_string());
        });
    }
}

// ─── the ten server tests ──────────────────────────────────────────────────

/// Go `TestInitializeSnapshotsAndAddsWhatFeaturesFill`.
#[tokio::test]
async fn initialize_snapshots_and_adds_what_features_fill() {
    let (host, _notes) = serve_notes();
    let (_client, result) = host.connect(&[ROOT_RESOURCE_URI, LEADER]).await;

    assert_eq!(result.protocol_version, "1.0.0");
    assert_eq!(
        result.server_info.as_ref().map(|info| info.name.as_str()),
        Some("test")
    );
    assert_eq!(result.default_directory.as_deref(), Some("file:///notes"));
    assert_eq!(result.snapshots.len(), 2);
    assert!(matches!(
        result.snapshots[0].state,
        SnapshotState::RootState(_)
    ));
    match &result.snapshots[1].state {
        SnapshotState::ChatState(chat) => {
            assert_eq!(chat.resource, LEADER);
        }
        other => panic!("want a chat state, got {other:?}"),
    }
}

/// Go `TestInitializeRejectsUnsupportedVersion` — over the raw connection:
/// the SDK may drop a response that arrives along with the connection's
/// close.
#[tokio::test]
async fn initialize_rejects_unsupported_version() {
    let (host, _notes) = serve_notes();
    let client = host.dial();

    let err = client
        .initialize(CLIENT_ID, &["7.0.0"], &[])
        .await
        .expect_err("want a version error");
    assert_eq!(
        err.code, ERROR_CODE_UNSUPPORTED_PROTOCOL_VERSION,
        "error: {err:?}"
    );
    let data = err.data.expect("error data");
    assert!(
        data.to_string().contains("1.0.0"),
        "supported versions in data: {data}"
    );

    client.wait_done().await;
}

/// Go `TestCommandsRequireInitialize`.
#[tokio::test]
async fn commands_require_initialize() {
    let (host, _notes) = serve_notes();
    let client = host.dial();

    let pong = client
        .request("ping", Value::Null)
        .await
        .expect("ping works before initialize");
    assert_eq!(pong, Value::Null);
    let err = client
        .request("whoami", json!({ "channel": ROOT_RESOURCE_URI }))
        .await
        .expect_err("want an invalid request");
    assert_eq!(err.code, ERROR_CODE_INVALID_REQUEST);
}

/// Go `TestCommandsKnowTheirCaller`.
#[tokio::test]
async fn commands_know_their_caller() {
    let (host, _notes) = serve_notes();
    let (client, _init) = host.connect(&[]).await;

    let caller = client
        .request("whoami", json!({ "channel": ROOT_RESOURCE_URI }))
        .await
        .expect("whoami");
    assert_eq!(caller, Value::String(CLIENT_ID.to_string()));

    let err = client
        .request("nothing", json!({ "channel": ROOT_RESOURCE_URI }))
        .await
        .expect_err("want method not found");
    assert_eq!(err.code, ERROR_CODE_METHOD_NOT_FOUND);
}

/// Go `TestActionRulesValidateThenApply`.
#[tokio::test]
async fn action_rules_validate_then_apply() {
    let (host, notes) = serve_notes();
    let (client, _init) = host.connect(&[]).await;
    client.subscribe(FOLLOWER).await.expect("subscribe");

    assert!(
        client.accepted(FOLLOWER, &read_action(true)).await,
        "c1 may mark notes"
    );
    eventually(|| notes.marked.load(Ordering::Acquire) == 1).await;

    let draft = StateAction::ChatDraftChanged(ChatDraftChangedAction {
        r#type: ActionType::ChatDraftChanged,
        ..Default::default()
    });
    client.dispatch(FOLLOWER, &draft).await;
    let env = client.next_action().await;
    assert_eq!(
        env.rejection_reason.as_deref(),
        Some("chat/draftChanged is not supported by this host")
    );

    let other = host.dial();
    other
        .initialize("someone-else", &["1.0.0"], &[FOLLOWER])
        .await
        .expect("initialize");
    assert!(
        !other.accepted(FOLLOWER, &read_action(false)).await,
        "only c1 marks notes"
    );

    assert_eq!(
        notes.marked.load(Ordering::Acquire),
        1,
        "rejected actions have no effect"
    );
}

/// Go `TestFollowersDispatchAfterTheCause`.
#[tokio::test]
async fn followers_dispatch_after_the_cause() {
    let (host, _notes) = serve_notes();
    let (client, _init) = host.connect(&[]).await;
    client.subscribe(LEADER).await.expect("subscribe leader");
    client.subscribe(FOLLOWER).await.expect("subscribe follower");

    let seq = client.dispatch(LEADER, &read_action(true)).await;

    let cause = client.next_action().await;
    let effect = client.next_action().await;
    assert_eq!(cause.channel, LEADER);
    assert!(
        cause
            .origin
            .as_ref()
            .is_some_and(|origin| origin.client_seq == seq),
        "the cause is the client's action"
    );
    assert_eq!(effect.channel, FOLLOWER);
    assert!(effect.origin.is_none(), "the follower's action is the server's");
    assert_eq!(effect.server_seq, cause.server_seq + 1);
}

/// Go `TestReleasableChannelGoesWithItsLastSubscriber`.
#[tokio::test]
async fn releasable_channel_goes_with_its_last_subscriber() {
    let (host, notes) = serve_notes();
    let (first, _init) = host.connect(&[WATCHED]).await;
    let (second, _init) = host.connect(&[WATCHED]).await;

    first.unsubscribe(WATCHED).await;
    // Handled in order: once answered, the unsubscribe was too.
    first
        .request("ping", Value::Null)
        .await
        .expect("ping after unsubscribe");
    assert!(
        !notes.released.load(Ordering::Acquire),
        "a subscriber remains"
    );

    second.unsubscribe(WATCHED).await;
    eventually(|| notes.released.load(Ordering::Acquire)).await;
    let err = first
        .request("subscribe", json!({ "channel": WATCHED }))
        .await
        .expect_err("want not found");
    assert_eq!(err.code, ERROR_CODE_NOT_FOUND);
}

/// Go `TestReconnectReplaysMissedActions`.
#[tokio::test]
async fn reconnect_replays_missed_actions() {
    let (host, _notes) = serve_notes();
    let (client, init) = host.connect(&[LEADER, FOLLOWER]).await;
    for read in [true, false, true] {
        assert!(client.accepted(LEADER, &read_action(read)).await);
    }

    let result = host
        .dial()
        .reconnect(CLIENT_ID, init.server_seq, &[FOLLOWER, "ahp-chat:/gone"])
        .await
        .expect("reconnect");
    match result {
        ReconnectResult::Replay(replay) => {
            assert_eq!(
                replay.missing,
                vec!["ahp-chat:/gone".to_string()],
                "the missing channel is reported"
            );
            assert_eq!(replay.actions.len(), 3, "only the follower's actions");
            for env in &replay.actions {
                assert_eq!(env.channel, FOLLOWER);
            }
        }
        other => panic!("want a replay, got {other:?}"),
    }
}

/// Go `TestReconnectFallsBackToSnapshots`.
#[tokio::test]
async fn reconnect_falls_back_to_snapshots() {
    let (host, _notes) = serve_notes();

    // The client saw a sequence the host never handed out.
    let result = host
        .dial()
        .reconnect(CLIENT_ID, 1_i64 << 40, &[LEADER])
        .await
        .expect("reconnect");
    match result {
        ReconnectResult::Snapshot(snapshots) => {
            assert_eq!(snapshots.snapshots.len(), 1);
            assert_eq!(snapshots.snapshots[0].resource, LEADER);
        }
        other => panic!("want snapshots, got {other:?}"),
    }
}

/// Go `TestQueriesDoNotHoldUpWhatFollows`.
#[tokio::test]
async fn queries_do_not_hold_up_what_follows() {
    let (host, notes) = serve_notes();
    let (client, _init) = host.connect(&[]).await;
    client.subscribe(FOLLOWER).await.expect("subscribe");
    let root = json!({ "channel": ROOT_RESOURCE_URI });

    let mut waiting = notes.waiting.subscribe();
    let wait_task = client.request_handle("wait", root.clone());
    tokio::time::timeout(WAIT_TIMEOUT, async {
        while !*waiting.borrow_and_update() {
            if waiting.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("the wait query never ran within WaitTimeout");

    assert!(
        client.accepted(FOLLOWER, &read_action(true)).await,
        "an action runs while a query waits"
    );
    let marked = client.request("marked", root.clone()).await.expect("marked");
    assert_eq!(marked.as_i64(), Some(1), "a query sees the changes requested before it");
    let caller = client
        .request("whoami", root)
        .await
        .expect("so does a command");
    assert_eq!(caller, Value::String(CLIENT_ID.to_string()));

    notes.release();
    let done = wait_task.await.expect("wait task panicked").expect("wait result");
    assert_eq!(done, Value::String("done".to_string()));
}