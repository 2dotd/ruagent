//! Port of the `internal/ahptest` harness and the `ahp.Client` surface the
//! chats tests use, over an in-memory transport (seam S-2) instead of a
//! WebSocket. Like Go's client, events go to per-channel subscriptions,
//! routed by each notification's `channel`.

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

use crate::ahphost::protocol::{RpcMessage, Server, Transport, TransportError};
use crate::ahphost::types::{
    ActionEnvelope, DispatchActionParams, Implementation, InitializeParams, InitializeResult,
    JsonRpcError, SessionAddedParams, SessionRemovedParams, StateAction, SubscribeResult,
    ROOT_RESOURCE_URI,
};

/// Go `ahptest.WaitTimeout`.
pub(crate) const WAIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Go `ahptest.Tick`.
pub(crate) const TICK: Duration = Duration::from_millis(10);
/// Go `ahptest.ClientID`.
pub(crate) const CLIENT_ID: &str = "c1";

/// Go `assert.Eventually`.
pub(crate) async fn eventually(pred: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while !pred() {
        assert!(
            Instant::now() < deadline,
            "condition not met within WaitTimeout"
        );
        tokio::time::sleep(TICK).await;
    }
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

/// Go `ahp.SubscriptionEvent`.
#[derive(Debug, Clone)]
pub(crate) enum SubEvent {
    Action(Box<ActionEnvelope>),
    SessionAdded(#[allow(dead_code)] Box<SessionAddedParams>),
    SessionRemoved(#[allow(dead_code)] SessionRemovedParams),
    SessionSummaryChanged(#[allow(dead_code)] Value),
}

/// Go `ahp.Subscription`.
pub(crate) struct Subscription {
    rx: mpsc::UnboundedReceiver<SubEvent>,
}

impl Subscription {
    /// The next event, or None after WaitTimeout.
    pub(crate) async fn next(&mut self) -> Option<SubEvent> {
        tokio::time::timeout(WAIT_TIMEOUT, self.rx.recv())
            .await
            .ok()
            .flatten()
    }

    /// The next event; panics after WaitTimeout (Go `t.Fatal`).
    pub(crate) async fn expect(&mut self, what: &str) -> SubEvent {
        self.next()
            .await
            .unwrap_or_else(|| panic!("timed out waiting for {what}"))
    }
}

type Subs = Arc<Mutex<HashMap<String, Vec<mpsc::UnboundedSender<SubEvent>>>>>;
type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<RpcMessage>>>>;

/// Go `ahp.Client`.
pub(crate) struct TestClient {
    tx: mpsc::Sender<Vec<u8>>,
    next_id: AtomicI64,
    client_seq: AtomicI64,
    pending: Pending,
    subs: Subs,
}

impl TestClient {
    fn new(host_rx: mpsc::Receiver<Vec<u8>>, tx: mpsc::Sender<Vec<u8>>) -> Self {
        let pending: Pending = Arc::default();
        let subs: Subs = Arc::default();
        tokio::spawn(driver(host_rx, pending.clone(), subs.clone()));
        Self {
            tx,
            next_id: AtomicI64::new(0),
            client_seq: AtomicI64::new(0),
            pending,
            subs,
        }
    }

    /// Go `client.Request`.
    pub(crate) async fn request(
        &self,
        method: &str,
        params: impl serde::Serialize,
    ) -> Result<Value, JsonRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::AcqRel) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let frame = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": id, "method": method,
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

    /// Go `client.Request` with a decoded result.
    pub(crate) async fn request_into<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: impl serde::Serialize,
    ) -> Result<T, JsonRpcError> {
        let value = self.request(method, params).await?;
        Ok(serde_json::from_value(value).expect("decode result"))
    }

    /// Go `client.AttachSubscription`.
    pub(crate) fn attach_subscription(&self, uri: &str) -> Subscription {
        let (tx, rx) = mpsc::unbounded_channel();
        self.subs
            .lock()
            .unwrap()
            .entry(uri.to_string())
            .or_default()
            .push(tx);
        Subscription { rx }
    }

    /// Go `client.Subscribe`.
    pub(crate) async fn subscribe(
        &self,
        uri: &str,
    ) -> Result<(SubscribeResult, Subscription), JsonRpcError> {
        let sub = self.attach_subscription(uri);
        let result = self
            .request_into::<SubscribeResult>("subscribe", json!({ "channel": uri }))
            .await?;
        Ok((result, sub))
    }

    /// Go `client.Dispatch` / `ahptest.Dispatch`: sends an action and
    /// returns its client seq.
    pub(crate) async fn dispatch(&self, channel: &str, action: StateAction) -> i64 {
        let seq = self.client_seq.fetch_add(1, Ordering::AcqRel);
        let params = DispatchActionParams {
            channel: channel.to_string(),
            client_seq: seq,
            action,
        };
        let frame = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": serde_json::to_value(params).expect("encode"),
        }))
        .expect("encode notification");
        self.tx.send(frame).await.expect("host transport gone");
        seq
    }

    /// Go `ahptest.Accepted`: dispatches an action and reports whether the
    /// host accepted it, from its echo on sub.
    pub(crate) async fn accepted(
        &self,
        sub: &mut Subscription,
        channel: &str,
        action: StateAction,
    ) -> bool {
        let seq = self.dispatch(channel, action).await;
        loop {
            if let SubEvent::Action(env) = sub.expect("echo").await {
                if env.origin.as_ref().is_some_and(|o| o.client_seq == seq) {
                    return env.rejection_reason.is_none();
                }
            }
        }
    }
}

/// Go `Client.handleNotification` + `fanOut`.
async fn driver(mut host_rx: mpsc::Receiver<Vec<u8>>, pending: Pending, subs: Subs) {
    while let Some(frame) = host_rx.recv().await {
        let Ok(msg) = serde_json::from_slice::<RpcMessage>(&frame) else {
            continue;
        };
        if let Some(id) = msg.id.as_ref().and_then(Value::as_i64) {
            if let Some(waiter) = pending.lock().unwrap().remove(&id) {
                let _ = waiter.send(msg);
            }
            continue;
        }
        let Some(params) = msg.params.clone() else {
            continue;
        };
        let event = match msg.method.as_deref() {
            Some("action") => serde_json::from_value(params.clone())
                .ok()
                .map(SubEvent::Action),
            Some("root/sessionAdded") => serde_json::from_value(params.clone())
                .ok()
                .map(|p| SubEvent::SessionAdded(Box::new(p))),
            Some("root/sessionRemoved") => serde_json::from_value(params.clone())
                .ok()
                .map(SubEvent::SessionRemoved),
            Some("root/sessionSummaryChanged") => {
                Some(SubEvent::SessionSummaryChanged(params.clone()))
            }
            _ => None,
        };
        let Some(event) = event else {
            continue;
        };
        let channel = params
            .get("channel")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if let Some(list) = subs.lock().unwrap().get_mut(&channel) {
            list.retain(|tx| tx.send(event.clone()).is_ok());
        }
    }
}

/// Go `ahptest.Host`: a server under test.
pub(crate) struct Host {
    pub(crate) server: Arc<Server>,
    shutdown_tx: watch::Sender<bool>,
}

impl Host {
    /// Go `ahptest.Serve`.
    pub(crate) fn serve(register: impl FnOnce(&Server)) -> Self {
        let server = Server::with_root_reducer(
            Implementation {
                name: "test".to_string(),
                ..Default::default()
            },
            Arc::new(crate::ahphost::reduce::apply_action_to_root),
        );
        register(&server);
        Self {
            server: Arc::new(server),
            shutdown_tx: watch::channel(false).0,
        }
    }

    /// Go `Host.Dial`.
    pub(crate) fn dial(&self) -> TestClient {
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

    /// Go `Host.Connect`: connects and initializes as ClientID.
    pub(crate) async fn connect(&self, subs: &[&str]) -> (TestClient, InitializeResult) {
        let client = self.dial();
        let result = client
            .request_into::<InitializeResult>(
                "initialize",
                InitializeParams {
                    channel: ROOT_RESOURCE_URI.to_string(),
                    protocol_versions: vec!["1.0.0".to_string()],
                    client_id: CLIENT_ID.to_string(),
                    initial_subscriptions: subs.iter().map(|s| s.to_string()).collect(),
                    ..Default::default()
                },
            )
            .await
            .expect("initialize failed");
        (client, result)
    }
}

/// Go `ahptest.RPCCode`.
pub(crate) fn rpc_code<T: std::fmt::Debug>(r: Result<T, JsonRpcError>) -> i32 {
    match r {
        Err(e) => e.code,
        Ok(v) => panic!("want a JSON-RPC error, got {v:?}"),
    }
}

/// Go `ahptest.ActionType`: the wire type of an action.
pub(crate) fn action_type(action: &StateAction) -> String {
    crate::ahphost::protocol::action_type(action)
}
