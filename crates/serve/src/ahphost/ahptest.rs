//! Port of `pkg/ahphost/internal/ahptest` (`ahptest.go`): serves AHP
//! features to tests and connects clients to them, over an in-memory
//! duplex transport (seam S-2) instead of a WebSocket.
//!
//! Shared by the feature slices' tests (files, trust, terminals, …). The
//! protocol engine's own tests keep their private copy in
//! `protocol/tests.rs`.
//!
//! Mapping:
//! - `ahptest.Serve` → [`Host::serve`]; `Host.Connect`/`Dial` →
//!   [`Host::connect`]/[`Host::dial`].
//! - `ahp.Client` → [`TestClient`]: a driver task routes responses to their
//!   waiters and `"action"` notifications into one event queue (Go queues
//!   per subscription; tests filter by channel instead).
//! - `ahptest.Accepted` → [`TestClient::accepted`]; `ahptest.RPCCode` is the
//!   `code` of the returned [`JsonRpcError`].
//! - Seam S-1: the root reducer here applies `root/configChanged` as
//!   `ahp.ApplyActionToRoot` does, until the reducers slice lands.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch, Mutex as TokioMutex, Notify};

use super::protocol::conn::{Transport, TransportError};
use super::protocol::hub::{ReduceOutcome, RootReducer};
use super::protocol::{RpcMessage, Server};
use super::types::{
    ActionEnvelope, DispatchActionParams, Implementation, InitializeParams, InitializeResult,
    JsonRpcError, RootState, StateAction, SubscribeParams, SubscribeResult, ROOT_RESOURCE_URI,
};

/// Go `ahptest.WaitTimeout`.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Go `ahptest.Tick`.
pub const TICK: Duration = Duration::from_millis(10);
/// Go `ahptest.ClientID`.
pub const CLIENT_ID: &str = "c1";

/// `assert.Eventually` with Tick/WaitTimeout.
pub async fn eventually(what: &str, pred: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while !pred() {
        assert!(Instant::now() < deadline, "not within WaitTimeout: {what}");
        tokio::time::sleep(TICK).await;
    }
}

/// The root reducer of `ahp.ApplyActionToRoot`, as far as features under
/// test need it: `root/configChanged` merges (or replaces) config values.
pub fn root_reducer() -> RootReducer {
    Arc::new(|state: &mut RootState, action: &StateAction| {
        let StateAction::RootConfigChanged(a) = action else {
            return ReduceOutcome::OutOfScope;
        };
        let Some(config) = state.config.as_mut() else {
            return ReduceOutcome::NoOp;
        };
        if a.replace == Some(true) {
            config.values.clear();
        }
        for (k, v) in &a.config {
            config.values.insert(k.clone(), v.clone());
        }
        ReduceOutcome::Applied
    })
}

struct MemTransport {
    in_rx: TokioMutex<mpsc::Receiver<Vec<u8>>>,
    out_tx: mpsc::Sender<Vec<u8>>,
    wake: Notify,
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
        self.out_tx
            .send(frame)
            .await
            .map_err(|_| TransportError::Closed)
    }

    fn close(&self) {
        self.wake.notify_one();
    }
}

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<RpcMessage>>>>;

/// Go `ahp.Client`, as tests drive it.
pub struct TestClient {
    tx: mpsc::Sender<Vec<u8>>,
    next_id: AtomicI64,
    client_seq: AtomicI64,
    pending: Pending,
    events_rx: TokioMutex<mpsc::Receiver<ActionEnvelope>>,
}

impl TestClient {
    fn new(host_rx: mpsc::Receiver<Vec<u8>>, tx: mpsc::Sender<Vec<u8>>) -> Self {
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, events_rx) = mpsc::channel(4096);
        tokio::spawn(driver(host_rx, pending.clone(), events_tx));
        Self {
            tx,
            next_id: AtomicI64::new(0),
            client_seq: AtomicI64::new(0),
            pending,
            events_rx: TokioMutex::new(events_rx),
        }
    }

    /// Go `client.Request`: the result, or the JSON-RPC error.
    pub async fn request(
        &self,
        method: &str,
        params: impl serde::Serialize,
    ) -> Result<Value, JsonRpcError> {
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
            "params": serde_json::to_value(params).expect("encode params"),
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

    /// [`Self::request`], decoding the result.
    pub async fn request_as<R: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: impl serde::Serialize,
    ) -> Result<R, JsonRpcError> {
        let value = self.request(method, params).await?;
        Ok(serde_json::from_value(value).expect("decode result"))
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

    /// Go `client.Subscribe`.
    pub async fn subscribe(&self, channel: &str) -> Result<SubscribeResult, JsonRpcError> {
        self.request_as(
            "subscribe",
            SubscribeParams {
                channel: channel.to_string(),
                ..Default::default()
            },
        )
        .await
    }

    /// Go `client.Unsubscribe` (a notification).
    pub async fn unsubscribe(&self, channel: &str) {
        self.notify("unsubscribe", json!({ "channel": channel }))
            .await;
    }

    /// Go `ahptest.Dispatch`: sends an action, returns its client seq.
    pub async fn dispatch(&self, channel: &str, action: &StateAction) -> i64 {
        let seq = self.client_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let params = DispatchActionParams {
            channel: channel.to_string(),
            client_seq: seq,
            action: action.clone(),
        };
        self.notify(
            "dispatchAction",
            serde_json::to_value(params).expect("encode"),
        )
        .await;
        seq
    }

    /// Go `ahptest.Accepted`: dispatches an action and reports whether the
    /// host accepted it, from its echo.
    pub async fn accepted(&self, channel: &str, action: &StateAction) -> bool {
        let seq = self.dispatch(channel, action).await;
        loop {
            let env = self.next_action().await;
            if env.origin.as_ref().is_some_and(|o| o.client_seq == seq) {
                return env.rejection_reason.is_none();
            }
        }
    }

    /// The next action envelope, of any channel.
    pub async fn next_action(&self) -> ActionEnvelope {
        let mut rx = self.events_rx.lock().await;
        tokio::time::timeout(WAIT_TIMEOUT, rx.recv())
            .await
            .expect("no action within WaitTimeout")
            .expect("event queue closed")
    }
}

async fn driver(
    mut host_rx: mpsc::Receiver<Vec<u8>>,
    pending: Pending,
    events_tx: mpsc::Sender<ActionEnvelope>,
) {
    // Ends only once every buffered frame is read (see protocol/tests.rs:
    // a select on a close notice could drop a response).
    while let Some(frame) = host_rx.recv().await {
        let Ok(msg) = serde_json::from_slice::<RpcMessage>(&frame) else {
            continue;
        };
        if let Some(id) = msg.id.as_ref() {
            let waiter = id.as_i64().and_then(|id| {
                pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id)
            });
            if let Some(waiter) = waiter {
                let _ = waiter.send(msg);
            }
            continue;
        }
        if msg.method.as_deref() != Some("action") {
            continue;
        }
        let Some(params) = msg.params else {
            continue;
        };
        if let Ok(env) = serde_json::from_value::<ActionEnvelope>(params) {
            let _ = events_tx.send(env).await;
        }
    }
}

/// Go `ahptest.Host`: a server under test.
pub struct Host {
    pub server: Arc<Server>,
    shutdown_tx: watch::Sender<bool>,
}

impl Host {
    /// Go `ahptest.Serve`: serves what register adds to a new server.
    pub fn serve(register: impl FnOnce(&Server)) -> Self {
        let server = Server::with_root_reducer(
            Implementation {
                name: "test".to_string(),
                ..Default::default()
            },
            root_reducer(),
        );
        register(&server);
        Self {
            server: Arc::new(server),
            shutdown_tx: watch::channel(false).0,
        }
    }

    /// Go `Host.Dial`: a client that has not initialized.
    pub fn dial(&self) -> TestClient {
        let (client_tx, client_rx) = mpsc::channel(4096);
        let (host_tx, host_rx) = mpsc::channel(4096);
        let transport = Arc::new(MemTransport {
            in_rx: TokioMutex::new(client_rx),
            out_tx: host_tx,
            wake: Notify::new(),
        });
        let client = TestClient::new(host_rx, client_tx);
        self.server
            .clone()
            .spawn_connection(transport, self.shutdown_tx.subscribe());
        client
    }

    /// Go `Host.Connect`: connects and initializes as [`CLIENT_ID`].
    pub async fn connect(&self, subscriptions: &[&str]) -> (TestClient, InitializeResult) {
        let client = self.dial();
        let result = client
            .request_as(
                "initialize",
                InitializeParams {
                    channel: ROOT_RESOURCE_URI.to_string(),
                    protocol_versions: vec!["1.0.0".to_string()],
                    client_id: CLIENT_ID.to_string(),
                    initial_subscriptions: subscriptions.iter().map(|s| s.to_string()).collect(),
                    ..Default::default()
                },
            )
            .await
            .expect("initialize failed");
        (client, result)
    }
}
