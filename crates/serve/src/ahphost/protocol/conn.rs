//! Port of `pkg/ahphost/protocol/conn.go`: one client connection. Messages
//! are handled in arrival order, queries aside; frames go out through a
//! single writer.
//!
//! Seam S-2: Go holds a `*gorilla/websocket.Conn`. The port abstracts the
//! socket behind [`Transport`]; the axum upgrade adapter lands with the
//! server slice, and the protocol tests use an in-memory duplex pair.
//! Go's `SetReadLimit(maxMessageBytes)` is the transport's job (axum's
//! `max_message_size`), noted here for the adapter.

use std::{
    hash::{Hash, Hasher},
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        Arc, Mutex, Once,
    },
    time::Duration,
};

use tokio::{
    sync::{mpsc, Mutex as TokioMutex, Semaphore, watch},
    task::JoinSet,
};

use super::jsonrpc::{errorf, error_frame, result_frame, Error, RpcMessage};
use super::server::Server;

/// Go `maxMessageBytes`: bounds one inbound JSON-RPC message. Enforced by
/// the transport (see seam S-2).
pub const MAX_MESSAGE_BYTES: usize = 16 << 20;
/// Go `outboundQueue` / `outboundBytes` / `writeTimeout`: bound what waits
/// for a slow client; past either the connection is closed and the client
/// recovers with reconnect.
const OUTBOUND_QUEUE: usize = 4096;
const OUTBOUND_BYTES: i64 = 64 << 20;
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Go `maxQueries`: bounds the queries of a connection running at once;
/// past it, queries are refused until one ends.
const MAX_QUERIES: usize = 16;

/// Seam S-2: the socket behind a connection. Go: `*websocket.Conn`.
#[async_trait::async_trait]
pub trait Transport: Send + Sync + 'static {
    /// The next inbound text frame. `Err` ends the session (the Go read
    /// loop returns on any read error, including the read-limit breach).
    async fn read(&self) -> Result<Vec<u8>, TransportError>;
    /// Writes one text frame.
    async fn write(&self, frame: Vec<u8>) -> Result<(), TransportError>;
    /// Closes the transport: pending and future reads and writes end with
    /// `Err`. Must not block.
    fn close(&self);
}

/// Go's websocket errors, collapsed: the read/write loops treat every
/// failure alike (end the session).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    #[error("transport closed")]
    Closed,
    #[error("transport error: {0}")]
    Other(String),
}

/// Go's `peer` interface: pointer identity of the connection (Go's
/// `map[peer]struct{}` keys on the `*conn` pointer).
#[derive(Clone)]
pub struct PeerKey(Arc<Conn>);

impl PeerKey {
    pub(crate) fn new(conn: &Arc<Conn>) -> Self {
        Self(conn.clone())
    }

    /// Go `peer.send(frame)`: must not block.
    pub(crate) fn send(&self, frame: Vec<u8>) {
        self.0.send(frame)
    }

    /// Closes the underlying connection (Go `Server.Close`'s `c.close()`).
    pub(crate) fn close(&self) {
        self.0.close()
    }
}

impl PartialEq for PeerKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PeerKey {}

impl Hash for PeerKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.0) as usize).hash(state);
    }
}

impl std::fmt::Debug for PeerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PeerKey(..)")
    }
}

/// Go `conn`: one client connection.
pub(crate) struct Conn {
    server: Arc<Server>,
    transport: Arc<dyn Transport>,
    /// `None` is the flush-and-close sentinel (Go's `c.out <- nil`).
    out: mpsc::Sender<Option<Vec<u8>>>,
    out_rx: tokio::sync::Mutex<mpsc::Receiver<Option<Vec<u8>>>>,
    queued: AtomicI64,
    done: AtomicBool,
    close_once: Once,
    done_watch: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
    /// Holds a slot per running query (Go `queries chan struct{}`). An
    /// `Arc` so `try_acquire_owned` can hand out an owned permit.
    queries: Arc<Semaphore>,
    /// Go `running sync.WaitGroup`. A tokio mutex: the drain holds the
    /// guard across `join_next().await`, which a std guard (not `Send`)
    /// cannot do inside `tokio::spawn`.
    running: TokioMutex<JoinSet<()>>,
    /// Set before serving; the hub keys subscriptions on it. A
    /// `Mutex<Option<_>>`, not an `OnceLock`: `PeerKey` holds an
    /// `Arc<Conn>` back, so the connection must *take* its key at teardown
    /// or the cycle keeps the conn (and transport) alive forever.
    peer: Mutex<Option<PeerKey>>,

    // Owned by the read loop.
    client_id: Mutex<String>,
    initialized: AtomicBool,
}

impl Conn {
    pub(crate) fn new(server: Arc<Server>, transport: Arc<dyn Transport>) -> Arc<Self> {
        let (out, out_rx) = mpsc::channel(OUTBOUND_QUEUE);
        let (done_watch, done_rx) = watch::channel(false);
        Arc::new(Self {
            server,
            transport,
            out,
            out_rx: tokio::sync::Mutex::new(out_rx),
            queued: AtomicI64::new(0),
            done: AtomicBool::new(false),
            close_once: Once::new(),
            done_watch,
            done_rx,
            queries: Arc::new(Semaphore::new(MAX_QUERIES)),
            running: TokioMutex::new(JoinSet::new()),
            peer: Mutex::new(None),
            client_id: Mutex::new(String::new()),
            initialized: AtomicBool::new(false),
        })
    }

    pub(crate) fn set_peer(&self, peer: PeerKey) {
        *self.peer.lock().unwrap_or_else(|e| e.into_inner()) = Some(peer);
    }

    pub(crate) fn peer(&self) -> PeerKey {
        self.peer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .expect("connection served before peer registration")
    }

    /// Takes the key out, breaking the `Conn → PeerKey → Arc<Conn>` cycle.
    fn take_peer(&self) -> Option<PeerKey> {
        self.peer.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Go `conn.send`: queues a frame without blocking; a slow or full
    /// connection is closed and the client recovers with reconnect.
    fn send(&self, frame: Vec<u8>) {
        let len = frame.len() as i64;
        if self.done.load(Ordering::Acquire) {
            return;
        }
        if self.queued.fetch_add(len, Ordering::AcqRel) + len > OUTBOUND_BYTES {
            self.close_slow();
            return;
        }
        match self.out.try_send(Some(frame)) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => self.close_slow(),
            // The connection is gone; nothing to do (Go's `<-c.done` arm).
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }

    /// Go `conn.closeSlow`.
    fn close_slow(&self) {
        tracing::warn!(client_id = %self.client_id(), "Closing slow AHP client");
        self.close();
    }

    /// Go `conn.close`.
    pub(crate) fn close(&self) {
        self.close_once.call_once(|| {
            self.done.store(true, Ordering::Release);
            let _ = self.done_watch.send(true);
            self.transport.close();
        });
    }

    /// Go `conn.closeAfterFlush`: closes the connection once the frames
    /// queued so far are written.
    pub(crate) fn close_after_flush(&self) {
        if self.out.try_send(None).is_err() {
            self.close();
        }
    }

    /// Go `conn.reply`.
    pub(crate) fn reply(&self, id: Option<serde_json::Value>, result: serde_json::Value) {
        let id = id.unwrap_or(serde_json::Value::Null);
        self.send(result_frame(&id, &result));
    }

    /// Go `conn.replyError`.
    pub(crate) fn reply_error(&self, id: Option<serde_json::Value>, err: Error) {
        self.send(error_frame(id.as_ref(), &err));
    }

    pub(crate) fn client_id(&self) -> String {
        self.client_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn is_initialized(&self) -> bool {
        self.initialized.load(Ordering::Acquire)
    }

    /// Go `identify`'s conn half: records the client a connection serves.
    pub(crate) fn set_client_id(&self, client_id: String) {
        *self.client_id.lock().unwrap_or_else(|e| e.into_inner()) = client_id;
        self.initialized.store(true, Ordering::Release);
    }

    /// Go `conn.concurrently`: runs a query alongside what the connection
    /// reads next. Reports false, without waiting, when maxQueries already
    /// run: the read loop must go on to cancellations and confirmations.
    pub(crate) async fn concurrently(
        &self,
        query: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> bool {
        let Ok(permit) = self.queries.clone().try_acquire_owned() else {
            return false;
        };
        let mut running = self.running.lock().await;
        running.spawn(async move {
            let _permit = permit;
            query.await;
        });
        true
    }

    /// Go `conn.serve`: runs until the client leaves or the shutdown signal
    /// fires. Defers run LIFO: close, wait for running queries, drop from
    /// the hub.
    pub(crate) async fn serve(self: Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        let write_task = {
            let c = self.clone();
            tokio::spawn(async move {
                c.write_loop().await;
            })
        };
        let shutdown_task = {
            let c = self.clone();
            tokio::spawn(async move {
                // Go `context.AfterFunc(ctx, c.close)`.
                if shutdown.changed().await.is_ok() && *shutdown.borrow() {
                    c.close();
                }
            })
        };

        // read_loop consumes an Arc; keep one for the close/drain steps.
        let read_self = self.clone();
        read_self.read_loop().await;

        self.close();
        // Go `defer c.running.Wait()`: queries finish before the hub
        // forgets the connection.
        loop {
            let next = self.running.lock().await.join_next().await;
            if next.is_none() {
                break;
            }
        }
        // Go `defer c.server.hub.drop(c)`. Taking the key also breaks the
        // Conn → PeerKey → Arc<Conn> cycle, so the conn (and its transport)
        // drop and the client sees the connection end.
        if let Some(peer) = self.take_peer() {
            self.server.hub().remove_peer(&peer);
        }
        write_task.abort();
        shutdown_task.abort();
    }

    /// Go `conn.serve`'s read loop.
    async fn read_loop(self: Arc<Self>) {
        loop {
            if self.done.load(Ordering::Acquire) {
                return;
            }
            // The transport enforces maxMessageBytes (seam S-2).
            let Ok(data) = self.transport.read().await else {
                return;
            };
            let msg = match serde_json::from_slice::<RpcMessage>(&data) {
                Ok(msg) if msg.json_rpc == "2.0" => msg,
                _ => {
                    self.reply_error(None, errorf(super::jsonrpc::PARSE_ERROR, "parse error"));
                    continue;
                }
            };
            if msg.is_request() {
                self.server.handle_request(&self, &msg).await;
            } else if msg.is_notification() {
                self.server.handle_notification(&self, &msg).await;
            }
            // Responses to server requests: this host sends none.
        }
    }

    /// Go `conn.writeLoop`: the single writer, bounded by writeTimeout.
    async fn write_loop(self: Arc<Self>) {
        let mut rx = self.out_rx.lock().await;
        let mut done = self.done_rx.clone();
        loop {
            if self.done.load(Ordering::Acquire) {
                return;
            }
            tokio::select! {
                _ = done.changed() => {
                    if *done.borrow_and_update() || self.done.load(Ordering::Acquire) {
                        return;
                    }
                }
                item = rx.recv() => match item {
                    // All senders gone: nothing can ever be queued again.
                    None => return,
                    // The flush-and-close sentinel: frames ahead of it are
                    // already written (the channel is FIFO).
                    Some(None) => {
                        self.close();
                        return;
                    }
                    Some(Some(frame)) => {
                        let len = frame.len() as i64;
                        let written = tokio::time::timeout(
                            WRITE_TIMEOUT,
                            self.transport.write(frame),
                        )
                        .await;
                        match written {
                            Ok(Ok(())) => {
                                self.queued.fetch_sub(len, Ordering::AcqRel);
                            }
                            _ => {
                                self.close();
                                return;
                            }
                        }
                    }
                },
            }
        }
    }
}