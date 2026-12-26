//! Port of `pkg/ahphost/protocol/server.go`: the Server serves the commands
//! and actions features register on a hub. Registration happens while the
//! host is assembled, before it serves.
//!
//! A client's commands and actions run in the order they arrive, except
//! queries, which run concurrently: a slow read never holds up what comes
//! after it. A query sees every change requested before it, and may see
//! changes requested after it.
//!
//! Seam S-3 (`Ctx`): Go threads the client ID and the server's cancellation
//! context through `context.Context`; the port passes a [`Ctx`] carrying
//! the client ID. Cancellation reaches long-running work through the
//! connection's shutdown signal (seam S-2) instead.

use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use serde_json::Value;
use tokio::sync::{oneshot, watch};

use super::conn::{Conn, PeerKey, Transport};
use super::hub::{self, Hub, RootReducer};
use super::jsonrpc::{
    decode_params, errorf, invalid_params, Error, RpcMessage,
};
use crate::ahphost::types::{
    ActionOrigin, ActionType, ChatIsReadChangedAction, DispatchActionParams, InitializeParams,
    InitializeResult, Implementation, ReconnectParams, ReconnectResult,
    ReconnectSnapshotResult, StateAction, SubscribeParams, SubscribeResult, UnsubscribeParams,
    UnsupportedProtocolVersionErrorData, URI, ERROR_CODE_INTERNAL_ERROR,
    ERROR_CODE_INVALID_REQUEST, ERROR_CODE_METHOD_NOT_FOUND, ERROR_CODE_NOT_FOUND,
    ERROR_CODE_UNSUPPORTED_PROTOCOL_VERSION,
};

/// Go `Rule.Validate`'s signature: a check on the action's channel, run
/// under the hub lock.
pub type ValidateFn = dyn Fn(&dyn hub::Channel) -> Result<(), Error> + Send + Sync;
/// Go `Rule.Effect`'s signature.
pub type EffectFn = dyn Fn() + Send + Sync;
/// Go `Server.initializers` entries: fill negotiated results at initialize.
pub type InitializerFn = dyn Fn(&mut InitializeResult) + Send + Sync;
/// Go `Server.disconnects` entries: fired when a client's last connection
/// leaves.
pub type DisconnectFn = dyn Fn(String) + Send + Sync;

/// Go `Rule`: how a client action is checked, and what it does once applied.
#[derive(Clone, Default)]
pub struct Rule {
    /// Go `Rule.Validate`: runs under the hub lock with the action's
    /// channel. None accepts the action on any channel.
    pub validate: Option<Arc<ValidateFn>>,
    /// Go `Rule.Effect`: runs once the action is applied and echoed, after
    /// the effects of the actions the channel accepted before it.
    pub effect: Option<Arc<EffectFn>>,
}

/// Go `Reject`: the rule of an action that is always refused. The message
/// is what clients see as the rejection reason.
pub fn reject(err: Error) -> Rule {
    Rule {
        validate: Some(Arc::new(move |_| Err(err.clone()))),
        effect: None,
    }
}

/// Go `Caller(ctx)`: the ID of the client a command or action comes from.
#[derive(Debug, Clone)]
pub struct Ctx {
    client_id: String,
}

impl Ctx {
    pub(crate) fn new(client_id: String) -> Self {
        Self { client_id }
    }

    /// Go `protocol.Caller`.
    pub fn client_id(&self) -> &str {
        &self.client_id
    }
}

/// Go `actionType`: the wire type of an action, as sent.
pub fn action_type(action: &StateAction) -> String {
    let Ok(raw) = serde_json::to_value(action) else {
        return "unknown action".to_string();
    };
    raw.get("type")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .unwrap_or("unknown action")
        .to_string()
}

/// Seam: Go keys an action's rule on `reflect.TypeFor[A]()`. The port keys
/// on the action's wire type; every action type names its protocol action
/// type here, so the key can not drift from what [`action_type`] reads off
/// the wire — both come from the protocol's own [`ActionType`] enum.
pub trait ActionKind {
    /// The protocol action type this Rust action belongs to.
    fn action_type() -> ActionType;
}

impl ActionKind for ChatIsReadChangedAction {
    fn action_type() -> ActionType {
        ActionType::ChatIsReadChanged
    }
}

/// Go `method`: a registered command. Results travel as pre-encoded values
/// (the wrappers serialise them), so a method is one boxed future.
type MethodRun =
    Arc<dyn Fn(Ctx, Value) -> Pin<Box<dyn std::future::Future<Output = Result<Value, Error>> + Send>> + Send + Sync>;

#[derive(Clone)]
struct Method {
    run: MethodRun,
    /// query marks a read-only method, which may run alongside others.
    query: bool,
}

/// Go `actionRule`: the rule of one client action type, built per dispatch.
type ActionRule = Arc<dyn Fn(&Ctx, &URI, &StateAction) -> Rule + Send + Sync>;

/// Go `Server`.
pub struct Server {
    hub: Arc<Hub>,
    info: Implementation,
    methods: Mutex<HashMap<String, Method>>,
    rules: Mutex<HashMap<String, ActionRule>>,
    initializers: Mutex<Vec<Arc<InitializerFn>>>,
    closers: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    disconnects: Mutex<Vec<Arc<DisconnectFn>>>,

    mu: Mutex<State>,
    /// One oneshot per connection still handling messages (Go
    /// `served sync.WaitGroup`); Close waits on them.
    served: Mutex<Vec<oneshot::Receiver<()>>>,
    shutdown_tx: watch::Sender<bool>,
    closing: AtomicBool,
}

struct State {
    conns: HashSet<PeerKey>,
    /// ids are the clients of initialized connections.
    ids: HashMap<PeerKey, String>,
    closing: bool,
}

impl Server {
    /// Go `NewServer`, with the seam S-1 noop root reducer.
    pub fn new(info: Implementation) -> Self {
        Self::with_root_reducer(info, hub::noop_root_reducer())
    }

    /// Go `NewServer` once the `ahp` reducers slice lands: the root channel
    /// reduces with the ported `ahp.ApplyActionToRoot`.
    pub fn with_root_reducer(info: Implementation, root_reducer: RootReducer) -> Self {
        Self {
            hub: Arc::new(Hub::new(root_reducer)),
            info,
            methods: Mutex::new(HashMap::new()),
            rules: Mutex::new(HashMap::new()),
            initializers: Mutex::new(Vec::new()),
            closers: Mutex::new(Vec::new()),
            disconnects: Mutex::new(Vec::new()),
            mu: Mutex::new(State {
                conns: HashSet::new(),
                ids: HashMap::new(),
                closing: false,
            }),
            served: Mutex::new(Vec::new()),
            shutdown_tx: watch::channel(false).0,
            closing: AtomicBool::new(false),
        }
    }

    /// Go `Server.Hub`.
    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    // ─── registration ──────────────────────────────────────────────────────

    /// Go `Handle`: registers a command. The run future receives the
    /// caller's [`Ctx`] (Go's ctx carrying the caller) and decoded params.
    pub fn handle<P, R, F, Fut>(&self, name: &str, run: F)
    where
        P: serde::de::DeserializeOwned + Send + 'static,
        R: serde::Serialize + Send + 'static,
        F: Fn(Ctx, P) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<R, Error>> + Send + 'static,
    {
        let run = Arc::new(run);
        self.register(name, Method {
            query: false,
            run: Arc::new(move |ctx, raw| {
                let run = run.clone();
                Box::pin(async move {
                    let p = decode_params(Some(&raw))?;
                    let r = run(ctx, p).await?;
                    serde_json::to_value(r)
                        .map_err(|e| errorf(ERROR_CODE_INTERNAL_ERROR, e.to_string()))
                })
            }),
        })
    }

    /// Go `HandleQuery`: registers a command that changes nothing, so may
    /// run concurrently with others.
    pub fn handle_query<P, R, F, Fut>(&self, name: &str, run: F)
    where
        P: serde::de::DeserializeOwned + Send + 'static,
        R: serde::Serialize + Send + 'static,
        F: Fn(Ctx, P) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<R, Error>> + Send + 'static,
    {
        let run = Arc::new(run);
        self.register(name, Method {
            query: true,
            run: Arc::new(move |ctx, raw| {
                let run = run.clone();
                Box::pin(async move {
                    let p = decode_params(Some(&raw))?;
                    let r = run(ctx, p).await?;
                    serde_json::to_value(r)
                        .map_err(|e| errorf(ERROR_CODE_INTERNAL_ERROR, e.to_string()))
                })
            }),
        })
    }

    /// Go `HandleCommand`: registers a command whose result is null.
    pub fn handle_command<P, F, Fut>(&self, name: &str, run: F)
    where
        P: serde::de::DeserializeOwned + Send + 'static,
        F: Fn(Ctx, P) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<(), Error>> + Send + 'static,
    {
        let run = Arc::new(run);
        self.handle(name, move |ctx, p| {
            let run = run.clone();
            async move {
                run(ctx, p).await?;
                Ok(Value::Null)
            }
        })
    }

    /// Go `OnAction`: registers the rule of a client action type. Actions
    /// with no rule are rejected. The rule is built per dispatch, before
    /// the hub lock is taken (the rule closure runs, then its Validate
    /// runs under the lock).
    ///
    /// Seam (ledger): Go asserts `action.Value.(A)` at dispatch; the port
    /// decodes the dispatched action back into `A` through its JSON form,
    /// and refuses (rather than panics) if the decode fails.
    pub fn on_action<A, F>(&self, rule: F)
    where
        A: ActionKind + serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
        F: Fn(Ctx, URI, A) -> Rule + Send + Sync + 'static,
    {
        let wire = A::action_type().as_wire().to_string();
        let mut rules = self.rules.lock().unwrap_or_else(|e| e.into_inner());
        if rules.contains_key(&wire) {
            panic!("AHP action {wire} registered twice");
        }
        rules.insert(
            wire,
            Arc::new(move |ctx, channel, action| {
                match serde_json::to_value(action)
                    .and_then(|v| serde_json::from_value::<A>(v))
                {
                    Ok(concrete) => rule(ctx.clone(), channel.clone(), concrete),
                    // Unreachable while the key matches the action's own
                    // wire type; refuse rather than panic (Go asserts).
                    Err(_) => reject(errorf(
                        ERROR_CODE_INTERNAL_ERROR,
                        format!("{} is not supported by this host", action_type(action)),
                    )),
                }
            }),
        );
    }

    /// Go `OnInitialize`: adds to every initialize result. It runs under
    /// the hub lock and must not call the hub.
    pub fn on_initialize(&self, fill: impl Fn(&mut InitializeResult) + Send + Sync + 'static) {
        self.initializers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::new(fill));
    }

    /// Go `OnDisconnect`: runs when a client's last connection ends,
    /// outside shutdown.
    pub fn on_disconnect(&self, fn_: impl Fn(String) + Send + Sync + 'static) {
        self.disconnects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::new(fn_));
    }

    /// Go `OnClose`: runs at shutdown, after every client is disconnected,
    /// in the reverse order of registration.
    ///
    /// Seam S-4: Go's closer takes a ctx bounding what features flush; the
    /// port's closers are plain functions — bound `Server::close` with
    /// `tokio::time::timeout` if a flush must not run forever.
    pub fn on_close(&self, fn_: impl Fn() + Send + Sync + 'static) {
        self.closers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::new(fn_));
    }

    fn register(&self, name: &str, m: Method) {
        let mut methods = self.methods.lock().unwrap_or_else(|e| e.into_inner());
        if methods.contains_key(name) {
            panic!("AHP method {name} registered twice");
        }
        methods.insert(name.to_string(), m);
    }

    // ─── serving ───────────────────────────────────────────────────────────

    /// Go `Server.Handler`'s per-connection half, minus the HTTP upgrade
    /// (seam S-3: the axum adapter lands with the server slice): registers
    /// the connection and serves it until the transport ends, the shutdown
    /// signal fires, or the server closes.
    pub fn spawn_connection(
        self: &Arc<Self>,
        transport: Arc<dyn Transport>,
        shutdown: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let (tx, rx) = oneshot::channel();
        self.served.lock().unwrap_or_else(|e| e.into_inner()).push(rx);
        let server = self.clone();
        tokio::spawn(async move {
            server.serve_connection(transport, shutdown).await;
            let _ = tx.send(());
        })
    }

    async fn serve_connection(
        self: Arc<Self>,
        transport: Arc<dyn Transport>,
        shutdown: watch::Receiver<bool>,
    ) {
        let conn = Conn::new(self.clone(), transport);
        let peer = PeerKey::new(&conn);
        if !self.add_conn(&peer) {
            conn.close();
            return;
        }
        // Only register the key once the server accepted the connection:
        // on the refused path `conn` must stay droppable (no cycle).
        conn.set_peer(peer.clone());
        conn.serve(shutdown).await;
        // Go: `if id := s.removeConn(c); id != "" { disconnects }`.
        if let Some(id) = self.remove_conn(&peer) {
            let disconnects: Vec<Arc<dyn Fn(String) + Send + Sync>> = self
                .disconnects
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            for fn_ in disconnects {
                fn_(id.clone());
            }
        }
    }

    /// Go `Server.addConn`.
    fn add_conn(&self, conn: &PeerKey) -> bool {
        let mut st = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        if st.closing {
            return false;
        }
        st.conns.insert(conn.clone());
        true
    }

    /// Go `Server.removeConn`: forgets a connection. Returns its client
    /// when that client has no other connection left, outside shutdown.
    fn remove_conn(&self, conn: &PeerKey) -> Option<String> {
        let mut st = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        st.conns.remove(conn);
        let id = st.ids.remove(conn)?;
        if id.is_empty() || st.closing {
            return None;
        }
        if st.ids.values().any(|other| *other == id) {
            return None;
        }
        Some(id)
    }

    /// Go `Server.identify`: records the client a connection serves.
    fn identify(&self, conn: &Arc<Conn>, client_id: String) {
        conn.set_client_id(client_id.clone());
        self.mu
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ids
            .insert(conn.peer(), client_id);
    }

    /// Go `Server.Close`: disconnects every client and waits for what they
    /// asked to finish, closes the features, then releases what channels
    /// remain releasable.
    pub async fn close(self: &Arc<Self>) {
        self.closing.store(true, Ordering::Release);
        let _ = self.shutdown_tx.send(true);
        let (conns, rxes) = {
            let mut st = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            st.closing = true;
            let conns: Vec<PeerKey> = st.conns.drain().collect();
            let rxes = std::mem::take(&mut *self.served.lock().unwrap_or_else(|e| e.into_inner()));
            (conns, rxes)
        };
        for peer in &conns {
            peer.close();
        }
        for rx in rxes {
            let _ = rx.await;
        }
        let closers: Vec<Arc<dyn Fn() + Send + Sync>> = self
            .closers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for fn_ in closers.into_iter().rev() {
            fn_();
        }
        self.hub.release_all();
    }

    // ─── request handling ──────────────────────────────────────────────────

    /// Go `Server.handleRequest`.
    pub(crate) async fn handle_request(self: &Arc<Self>, conn: &Arc<Conn>, msg: &RpcMessage) {
        let method = msg.method.as_deref().unwrap_or("");
        if (method == "initialize" || method == "reconnect") && conn.is_initialized() {
            // A connection serves one client: its identity is what cleanup
            // keys on.
            conn.reply_error(
                msg.id.clone(),
                errorf(ERROR_CODE_INVALID_REQUEST, "the connection is already initialized"),
            );
            return;
        }
        match method {
            "initialize" => return self.initialize(conn, msg).await,
            "reconnect" => return self.reconnect(conn, msg).await,
            "ping" => return conn.reply(msg.id.clone(), Value::Null),
            _ => {}
        }
        if !conn.is_initialized() {
            conn.reply_error(
                msg.id.clone(),
                errorf(ERROR_CODE_INVALID_REQUEST, "initialize first"),
            );
            return;
        }
        if method == "subscribe" {
            // Answered under the hub lock, ahead of the channel's next
            // actions.
            return self.subscribe(conn, msg).await;
        }

        let m = self
            .methods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(method)
            .cloned();
        let Some(m) = m else {
            tracing::warn!(method = method, client_id = %conn.client_id(), "Unsupported AHP method");
            conn.reply_error(
                msg.id.clone(),
                errorf(
                    ERROR_CODE_METHOD_NOT_FOUND,
                    format!("method \"{method}\" is not supported by this host"),
                ),
            );
            return;
        };
        let ctx = Ctx::new(conn.client_id());
        let id = msg.id.clone();
        // The answer closure needs its own copy; `id` stays here for the
        // query-refusal path below.
        let id_for_answer = id.clone();
        let params = msg.params.clone().unwrap_or(Value::Null);
        let answer = move || {
            let run = m.run.clone();
            let conn = conn.clone();
            let ctx = ctx.clone();
            let id = id_for_answer.clone();
            async move {
                match run(ctx, params).await {
                    Ok(result) => conn.reply(id, result),
                    Err(err) => conn.reply_error(id, err),
                }
            }
        };
        if m.query {
            let refused_id = id.clone();
            if !conn.concurrently(Box::pin(answer())).await {
                conn.reply_error(
                    refused_id,
                    errorf(
                        ERROR_CODE_INTERNAL_ERROR,
                        "too many requests in flight; retry once one completes",
                    ),
                );
            }
            return;
        }
        answer().await;
    }

    /// Go `Server.handleNotification`.
    pub(crate) async fn handle_notification(self: &Arc<Self>, conn: &Arc<Conn>, msg: &RpcMessage) {
        if !conn.is_initialized() {
            return;
        }
        match msg.method.as_deref().unwrap_or("") {
            "unsubscribe" => {
                if let Ok(p) = decode_params::<UnsubscribeParams>(msg.params.as_ref()) {
                    self.hub.unsubscribe(&conn.peer(), &p.channel);
                }
            }
            "dispatchAction" => {
                if let Ok(p) = decode_params::<DispatchActionParams>(msg.params.as_ref()) {
                    let ctx = Ctx::new(conn.client_id());
                    self.dispatch_action(ctx, conn, p).await;
                }
            }
            _ => {}
        }
    }

    /// Go `Server.dispatchAction`: validates a client action, applies and
    /// echoes it, then carries out its effect. A rejected action is echoed
    /// with its reason and has no effect.
    async fn dispatch_action(
        self: &Arc<Self>,
        ctx: Ctx,
        conn: &Arc<Conn>,
        p: DispatchActionParams,
    ) {
        let rule = self.rule(&ctx, &p.channel, &p.action);
        let origin = ActionOrigin {
            client_id: ctx.client_id().to_string(),
            client_seq: p.client_seq,
        };
        match self
            .hub
            .dispatch_client(&conn.peer(), &p.channel, &p.action, origin, &rule)
        {
            Ok(queue) => {
                // Go drains on the connection's goroutine: the read loop
                // waits for the effects, as in the port (D-7).
                queue.drain();
            }
            Err(hub::ClientDispatchError::ChannelNotFound) => {}
            Err(hub::ClientDispatchError::Rejected(reason)) => {
                tracing::warn!(
                    action = action_type(&p.action),
                    channel = %p.channel,
                    client_id = %ctx.client_id(),
                    reason = %reason,
                    "Rejected AHP action",
                );
            }
        }
    }

    /// Go `Server.rule`.
    fn rule(&self, ctx: &Ctx, channel: &URI, action: &StateAction) -> Rule {
        let wire = action_type(action);
        let f = self
            .rules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&wire)
            .cloned();
        match f {
            Some(f) => f(ctx, channel, action),
            None => reject(errorf(0, format!("{wire} is not supported by this host"))),
        }
    }

    /// Go `Server.initialize`.
    async fn initialize(self: &Arc<Self>, conn: &Arc<Conn>, msg: &RpcMessage) {
        let p: InitializeParams = match decode_params(msg.params.as_ref()) {
            Ok(p) => p,
            Err(e) => {
                conn.reply_error(msg.id.clone(), e);
                return;
            }
        };
        let version = match crate::ahphost::types::negotiate_protocol_version(&p.protocol_versions)
        {
            Ok(Some(v)) => v,
            _ => {
                conn.reply_error(
                    msg.id.clone(),
                    errorf(
                        ERROR_CODE_UNSUPPORTED_PROTOCOL_VERSION,
                        "no supported protocol version offered",
                    )
                    .with_data(
                        serde_json::to_value(UnsupportedProtocolVersionErrorData {
                            supported_versions: crate::ahphost::types::supported_protocol_versions()
                                .into_iter()
                                .map(str::to_string)
                                .collect(),
                        })
                        .unwrap_or(Value::Null),
                    ),
                );
                conn.close_after_flush();
                return;
            }
        };
        if p.client_id.is_empty() {
            conn.reply_error(msg.id.clone(), invalid_params("clientId is required"));
            return;
        }
        self.identify(conn, p.client_id.clone());

        let server = self.clone();
        let conn = conn.clone();
        let id = msg.id.clone();
        self.hub.subscribe(conn.peer(), &p.initial_subscriptions, move |seq, snapshots| {
            let mut result = InitializeResult {
                protocol_version: version.clone(),
                server_seq: seq,
                server_info: Some(server.info.clone()),
                snapshots,
                ..InitializeResult::default()
            };
            let initializers: Vec<Arc<InitializerFn>> = server
                .initializers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            for fill in initializers {
                fill(&mut result);
            }
            let value = serde_json::to_value(&result).unwrap_or(Value::Null);
            conn.reply(id.clone(), value);
        });
    }

    /// Go `Server.reconnect`. Windowed subscriptions are not offered:
    /// `p.windows` is ignored, and so left out of the result.
    async fn reconnect(self: &Arc<Self>, conn: &Arc<Conn>, msg: &RpcMessage) {
        let p: ReconnectParams = match decode_params(msg.params.as_ref()) {
            Ok(p) => p,
            Err(e) => {
                conn.reply_error(msg.id.clone(), e);
                return;
            }
        };
        if p.client_id.is_empty() {
            conn.reply_error(msg.id.clone(), invalid_params("clientId is required"));
            return;
        }
        self.identify(conn, p.client_id.clone());

        let conn = conn.clone();
        let id = msg.id.clone();
        self.hub.resume(
            conn.peer(),
            p.last_seen_server_seq,
            &p.subscriptions,
            move |replay, snapshots, missing| {
                if let Some(actions) = replay {
                    // Go replies with the raw params objects, untyped.
                    let value = serde_json::json!({
                        "type": "replay",
                        "actions": actions,
                        "missing": missing,
                    });
                    conn.reply(id.clone(), value);
                    return;
                }
                let result = ReconnectResult::Snapshot(ReconnectSnapshotResult {
                    snapshots,
                    ..ReconnectSnapshotResult::default()
                });
                let value = serde_json::to_value(&result).unwrap_or(Value::Null);
                conn.reply(id.clone(), value);
            },
        );
    }

    /// Go `Server.subscribe`. delivery, view and flowControl are hints:
    /// every update is sent as it happens, with every retained turn.
    async fn subscribe(self: &Arc<Self>, conn: &Arc<Conn>, msg: &RpcMessage) {
        let p: SubscribeParams = match decode_params(msg.params.as_ref()) {
            Ok(p) => p,
            Err(e) => {
                conn.reply_error(msg.id.clone(), e);
                return;
            }
        };
        let channel = p.channel.clone();
        let conn = conn.clone();
        let id = msg.id.clone();
        // A cloned single-element array: the closure below moves `channel`,
        // so the slice cannot borrow it (`from_ref` would not compile).
        let uris = [channel.clone()];
        self.hub.subscribe(conn.peer(), &uris, move |_seq, snapshots| {
            if snapshots.is_empty() {
                conn.reply_error(
                    id.clone(),
                    errorf(ERROR_CODE_NOT_FOUND, format!("no channel {channel}")),
                );
                return;
            }
            let result = SubscribeResult {
                snapshot: snapshots.into_iter().next(),
                ..SubscribeResult::default()
            };
            let value = serde_json::to_value(&result).unwrap_or(Value::Null);
            conn.reply(id.clone(), value);
        });
    }
}

/// Go `Pure`: adapts a command that depends on its params only.
pub fn pure<P, R, F, Fut>(run: F) -> impl Fn(Ctx, P) -> Fut
where
    F: Fn(P) -> Fut + Copy,
    Fut: std::future::Future<Output = Result<R, Error>>,
{
    move |_ctx, p| run(p)
}