//! Port of `pkg/ahphost/terminals/terminals_test.go`, over the in-memory
//! transport seam (S-2). The `internal/ahptest` harness lives privately in
//! `protocol/tests.rs`, so the slice it needs (dial, initialize, request,
//! dispatch, action queue) is repeated here.
//!
//! Deviations: Go serves terminals under `trust.New` with workspace trust
//! off, which allows every folder; here an allow-all [`FolderPolicy`]
//! stands in (the trust feature is not on this branch yet). Go mirrors the
//! root channel with `ahp.ApplyActionToRoot`; the host's root reducer seam
//! (S-1) is given the `root/terminalsChanged` case it needs.
//! `main_test.go`'s `TestMain` (temp home) has no counterpart: nothing here
//! reads the home directory.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch, Mutex as TokioMutex, Notify};

use super::reduce::apply_action_to_terminal;
use super::{FolderPolicy, Sessions, Terminals};
use crate::ahphost::protocol::{
    Error, ReduceOutcome, RpcMessage, Server, Transport, TransportError,
};
use crate::ahphost::types::{
    ActionEnvelope, ActionType, CreateTerminalParams, DispatchActionParams, Implementation,
    InitializeParams, JsonRpcError, StateAction, TerminalClaim, TerminalClaimKind,
    TerminalClientClaim, TerminalContentPart, TerminalInfo, TerminalInputAction,
    TerminalLifecycleState, TerminalResizedAction, TerminalState, ERROR_CODE_INVALID_PARAMS,
    ERROR_CODE_NOT_FOUND, ROOT_RESOURCE_URI, URI,
};
use crate::ahphost::wire;

const TERMINAL_URI: &str = "ahp-terminal:/t1";
/// Go `ahptest.ClientID`.
const CLIENT_ID: &str = "c1";
/// Bounds every wait (Go: the test context's deadline).
const WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Go `noSessions`: no sessions to claim terminals for.
struct NoSessions;

impl Sessions for NoSessions {
    fn chat_session(&self, _: &URI) -> Option<URI> {
        None
    }
    fn on_session_disposed(&self, _: Box<dyn Fn(URI) + Send + Sync>) {}
}

/// Workspace trust off: every folder is allowed.
struct AllowAll;

impl FolderPolicy for AllowAll {
    fn check(&self, _: &str) -> Result<(), Error> {
        Ok(())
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

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<RpcMessage>>>>;

/// The slice of `ahp.Client` the test uses; action echoes of every
/// channel arrive on one queue.
struct Client {
    tx: mpsc::Sender<Vec<u8>>,
    next_id: AtomicI64,
    client_seq: AtomicI64,
    pending: Pending,
    events: TokioMutex<mpsc::Receiver<ActionEnvelope>>,
}

impl Client {
    async fn request(&self, method: &str, params: Value) -> Result<Value, JsonRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::AcqRel) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.tx
            .send(serde_json::to_vec(&frame).unwrap())
            .await
            .unwrap();
        let msg = tokio::time::timeout(WAIT_TIMEOUT, rx)
            .await
            .unwrap_or_else(|_| panic!("no response to {method}"))
            .unwrap();
        match msg.error {
            Some(err) => Err(err),
            None => Ok(msg.result.unwrap_or(Value::Null)),
        }
    }

    /// Go `ahptest.Dispatch`: sends a client action.
    async fn dispatch(&self, channel: &str, action: StateAction) {
        let seq = self.client_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let params = DispatchActionParams {
            channel: channel.to_string(),
            client_seq: seq,
            action,
        };
        let frame = json!({"jsonrpc": "2.0", "method": "dispatchAction", "params": params});
        self.tx
            .send(serde_json::to_vec(&frame).unwrap())
            .await
            .unwrap();
    }

    async fn next_action(&self) -> ActionEnvelope {
        let mut rx = self.events.lock().await;
        tokio::time::timeout(WAIT_TIMEOUT, rx.recv())
            .await
            .expect("no action in time")
            .expect("connection closed")
    }
}

async fn drive(
    mut rx: mpsc::Receiver<Vec<u8>>,
    pending: Pending,
    events: mpsc::Sender<ActionEnvelope>,
) {
    while let Some(frame) = rx.recv().await {
        let Ok(msg) = serde_json::from_slice::<RpcMessage>(&frame) else {
            continue;
        };
        if let Some(id) = msg.id.as_ref().and_then(Value::as_i64) {
            if let Some(waiter) = pending.lock().unwrap().remove(&id) {
                let _ = waiter.send(msg);
            }
            continue;
        }
        if msg.method.as_deref() == Some("action") {
            if let Some(env) = msg.params.and_then(|p| serde_json::from_value(p).ok()) {
                let _ = events.send(env).await;
            }
        }
    }
}

/// Go `startHost` + `Host.Connect`: serves terminals and connects as
/// `CLIENT_ID`, subscribed to the root.
async fn start_host(working_dir: &str) -> (Arc<Server>, Client, watch::Sender<bool>) {
    let server = Arc::new(Server::with_root_reducer(
        Implementation {
            name: "test".to_string(),
            ..Default::default()
        },
        Arc::new(|root, action| match action {
            // Go `ahp.ApplyActionToRoot`'s case for it.
            StateAction::RootTerminalsChanged(a) => {
                root.terminals = a.terminals.clone();
                ReduceOutcome::Applied
            }
            _ => ReduceOutcome::NoOp,
        }),
    ));
    Terminals::new(
        server.hub().clone(),
        working_dir,
        Arc::new(AllowAll),
        Arc::new(NoSessions),
    )
    .register(&server);

    let (client_tx, client_rx) = mpsc::channel(4096);
    let (host_tx, host_rx) = mpsc::channel(4096);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    server.spawn_connection(
        Arc::new(MemTransport {
            in_rx: TokioMutex::new(client_rx),
            out_tx: host_tx,
            wake: Notify::new(),
        }),
        shutdown_rx,
    );
    let pending: Pending = Arc::default();
    let (events_tx, events_rx) = mpsc::channel(4096);
    tokio::spawn(drive(host_rx, pending.clone(), events_tx));
    let client = Client {
        tx: client_tx,
        next_id: AtomicI64::new(0),
        client_seq: AtomicI64::new(0),
        pending,
        events: TokioMutex::new(events_rx),
    };
    let init = InitializeParams {
        channel: ROOT_RESOURCE_URI.to_string(),
        protocol_versions: vec!["1.0.0".to_string()],
        client_id: CLIENT_ID.to_string(),
        initial_subscriptions: vec![ROOT_RESOURCE_URI.to_string()],
        ..Default::default()
    };
    client
        .request("initialize", serde_json::to_value(init).unwrap())
        .await
        .expect("initialize");
    (server, client, shutdown_tx)
}

fn terminal_text(s: &TerminalState) -> String {
    s.content
        .iter()
        .filter_map(|part| match part {
            TerminalContentPart::Unclassified(u) => Some(u.value.as_str()),
            _ => None,
        })
        .collect()
}

/// Go `mirrorTerminal` (+ the root mirror): applies accepted actions until
/// `done` holds.
async fn mirror(
    client: &Client,
    state: &mut TerminalState,
    root: &mut Vec<TerminalInfo>,
    done: impl Fn(&TerminalState, &[TerminalInfo]) -> bool,
) {
    while !done(state, root) {
        let env = tokio::time::timeout(WAIT_TIMEOUT, client.next_action())
            .await
            .unwrap_or_else(|_| panic!("timed out; terminal shows {:?}", terminal_text(state)));
        if env.rejection_reason.is_some() {
            continue;
        }
        if env.channel == TERMINAL_URI {
            apply_action_to_terminal(state, &env.action);
        } else if let (ROOT_RESOURCE_URI, StateAction::RootTerminalsChanged(a)) =
            (env.channel.as_str(), &env.action)
        {
            *root = a.terminals.clone();
        }
    }
}

fn client_claim(client_id: &str) -> TerminalClaim {
    TerminalClaim::Client(TerminalClientClaim {
        kind: TerminalClaimKind::Client,
        client_id: client_id.to_string(),
    })
}

/// Go `TestTerminalRunsAShell`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_runs_a_shell() {
    // Go t.Setenv; nothing else in this crate reads SHELL.
    std::env::set_var("SHELL", "/bin/sh");
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let (server, client, _shutdown) = start_host(home.path().to_str().unwrap()).await;

    let create = CreateTerminalParams {
        channel: TERMINAL_URI.to_string(),
        claim: client_claim(CLIENT_ID),
        name: Some("build".to_string()),
        cwd: Some(wire::file_uri(cwd.path().to_str().unwrap())),
        cols: Some(100),
        rows: Some(30),
        ..Default::default()
    };
    client
        .request("createTerminal", serde_json::to_value(create).unwrap())
        .await
        .expect("createTerminal");
    let other = CreateTerminalParams {
        channel: "ahp-terminal:/t2".to_string(),
        claim: client_claim("someone-else"),
        ..Default::default()
    };
    let err = client
        .request("createTerminal", serde_json::to_value(other).unwrap())
        .await
        .unwrap_err();
    assert_eq!(err.code, ERROR_CODE_INVALID_PARAMS);

    // Decoded as a terminal's state directly, as Go does.
    let raw = client
        .request("subscribe", json!({ "channel": TERMINAL_URI }))
        .await
        .expect("subscribe");
    let mut state: TerminalState =
        serde_json::from_value(raw["snapshot"]["state"].clone()).unwrap();
    assert_eq!(state.title, "build");
    assert_eq!(state.is_pty, Some(true));

    let mut root = Vec::new();
    client
        .dispatch(
            TERMINAL_URI,
            StateAction::TerminalResized(TerminalResizedAction {
                r#type: ActionType::TerminalResized,
                cols: 120,
                rows: 40,
            }),
        )
        .await;
    client
        .dispatch(
            TERMINAL_URI,
            StateAction::TerminalInput(TerminalInputAction {
                r#type: ActionType::TerminalInput,
                data: "echo ahp-$((40+2))\n".to_string(),
            }),
        )
        .await;
    mirror(&client, &mut state, &mut root, |s, _| {
        terminal_text(s).contains("ahp-42")
    })
    .await;
    assert_eq!(state.cols, Some(120));

    client
        .dispatch(
            TERMINAL_URI,
            StateAction::TerminalInput(TerminalInputAction {
                r#type: ActionType::TerminalInput,
                data: "exit 3\n".to_string(),
            }),
        )
        .await;
    mirror(&client, &mut state, &mut root, |s, _| {
        matches!(s.lifecycle, TerminalLifecycleState::Exited(_))
    })
    .await;
    let TerminalLifecycleState::Exited(exited) = &state.lifecycle else {
        unreachable!()
    };
    assert_eq!(exited.exit_code, Some(3));

    // The root catalogue follows the terminal.
    mirror(&client, &mut state, &mut root, |_, root| {
        root.len() == 1 && matches!(root[0].lifecycle, TerminalLifecycleState::Exited(_))
    })
    .await;

    client
        .request("disposeTerminal", json!({ "channel": TERMINAL_URI }))
        .await
        .expect("disposeTerminal");
    let err = client
        .request("subscribe", json!({ "channel": TERMINAL_URI }))
        .await
        .unwrap_err();
    assert_eq!(err.code, ERROR_CODE_NOT_FOUND);
    server.close().await;
}

/// Pure helpers behind output retention and decoding (not in Go's tests;
/// they pin the ported edge cases of `latestLines`, `retention` and
/// `strings.ToValidUTF8`).
#[test]
fn output_retention_helpers() {
    use super::{latest_lines, to_valid_utf8, Retention, KEPT_OUTPUT, MAX_OUTPUT};

    assert_eq!(latest_lines(b"one\ntwo", 100), b"two");
    assert_eq!(latest_lines("é-tail".as_bytes(), 6), b"-tail".as_slice());
    assert_eq!(latest_lines(&[0x80, 0x80, b'a'], 10), b"a");
    assert_eq!(to_valid_utf8(b"a\xff\xfeb\xffc"), "a\u{FFFD}b\u{FFFD}c");

    let mut kept = Retention::default();
    assert_eq!(kept.output("hi").len(), 1);
    kept.record(&"x".repeat(MAX_OUTPUT));
    let actions = kept.output("line\nlast");
    assert!(matches!(actions[0], StateAction::TerminalCleared(_)));
    let StateAction::TerminalData(data) = &actions[1] else {
        panic!("{actions:?}");
    };
    assert_eq!(data.data, "last");
    assert!(kept.recent.len() <= 2 * KEPT_OUTPUT);
}
