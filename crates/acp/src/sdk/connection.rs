//! Port of acp-go-sdk `connection.go`: JSON-RPC 2.0 over line-delimited
//! JSON.
//!
//! - Inbound requests run concurrently, each with a context cancelled by the
//!   peer's `$/cancel_request` or by disconnect.
//! - Inbound notifications run one at a time, in order, from a bounded queue
//!   (overflow closes the connection).
//! - A response is only returned to the caller after every notification the
//!   peer sent before it has been handled (the "watermark" barrier), so e.g.
//!   `session/load` replay updates are seen before the load result.
//! - On disconnect, pending callers fail at once while already received
//!   notifications still drain (up to 5 s) before their context is cancelled.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio_util::sync::CancellationToken;

use super::errors::RequestError;

const NOTIFICATION_QUEUE_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const DEFAULT_MAX_QUEUED_NOTIFICATIONS: usize = 1024;
const MAX_PENDING_CANCEL_REQUESTS: usize = 1024;
const MAX_LINE: usize = 10 * 1024 * 1024;
pub(crate) const CANCEL_REQUEST_METHOD: &str = "$/cancel_request";

/// Go `anyMessage`; field order matches Go's JSON output.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct AnyMessage {
    #[serde(default)]
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RequestError>,
}

#[derive(Serialize, Deserialize)]
struct CancelRequestParams {
    #[serde(rename = "requestId")]
    request_id: Box<RawValue>,
}

/// Go `MethodHandler`: handles one inbound request or notification.
#[async_trait]
pub trait MethodHandler: Send + Sync {
    async fn handle(
        &self,
        ctx: Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Value, RequestError>;
}

struct Envelope {
    msg: AnyMessage,
    watermark: u64,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, oneshot::Sender<Envelope>>,
    inflight: HashMap<String, CancellationToken>,
    pending_cancel: VecDeque<String>,
    cause: Option<String>,
}

struct Inner {
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    handler: Option<Arc<dyn MethodHandler>>,
    next_id: AtomicU64,
    state: Mutex<State>,
    /// Connection lifetime (Go `ctx`).
    done: CancellationToken,
    /// Context for notification handlers (Go `inboundCtx`).
    inbound: CancellationToken,
    /// Highest notification sequence accepted into the queue.
    last_enqueued: Mutex<u64>,
    /// Highest notification sequence fully handled.
    completed: watch::Sender<u64>,
    cancel_signal: Notify,
    queue_capacity: usize,
}

/// Go `Connection`. Cheap to clone.
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

impl Connection {
    /// Go `NewConnection`: starts the reader, the notification worker and the
    /// cancel-request sender on the current tokio runtime.
    pub fn new<W, R>(handler: Option<Arc<dyn MethodHandler>>, peer_input: W, peer_output: R) -> Self
    where
        W: AsyncWrite + Send + Unpin + 'static,
        R: AsyncRead + Send + Unpin + 'static,
    {
        Self::with_queue_capacity(
            handler,
            peer_input,
            peer_output,
            DEFAULT_MAX_QUEUED_NOTIFICATIONS,
        )
    }

    pub(crate) fn with_queue_capacity<W, R>(
        handler: Option<Arc<dyn MethodHandler>>,
        peer_input: W,
        peer_output: R,
        queue_capacity: usize,
    ) -> Self
    where
        W: AsyncWrite + Send + Unpin + 'static,
        R: AsyncRead + Send + Unpin + 'static,
    {
        let (completed, _) = watch::channel(0);
        let inner = Arc::new(Inner {
            writer: tokio::sync::Mutex::new(Box::new(peer_input)),
            handler,
            next_id: AtomicU64::new(0),
            state: Mutex::new(State::default()),
            done: CancellationToken::new(),
            inbound: CancellationToken::new(),
            last_enqueued: Mutex::new(0),
            completed,
            cancel_signal: Notify::new(),
            queue_capacity,
        });
        let (tx, rx) = mpsc::channel(queue_capacity);
        let conn = Self { inner };
        tokio::spawn(conn.clone().send_cancel_requests());
        tokio::spawn(conn.clone().process_notifications(rx));
        tokio::spawn(conn.clone().receive(peer_output, tx));
        conn
    }

    /// Go `Done`: cancelled when the reader loop exits (peer disconnect).
    pub fn done(&self) -> CancellationToken {
        self.inner.done.clone()
    }

    /// Why the connection closed, once it has.
    pub fn close_cause(&self) -> Option<String> {
        self.state().cause.clone()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn receive<R: AsyncRead + Unpin>(self, r: R, tx: mpsc::Sender<(u64, AnyMessage)>) {
        let mut reader = BufReader::with_capacity(1024 * 1024, r);
        let mut line = Vec::new();
        let cause = loop {
            line.clear();
            match read_line_limited(&mut reader, &mut line).await {
                Ok(0) => break "peer connection closed".to_string(),
                Ok(_) => {}
                Err(e) => break e.to_string(),
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let msg: AnyMessage = match serde_json::from_slice(&line) {
                Ok(m) => m,
                Err(e) => {
                    tracing::error!(err = %e, raw = %String::from_utf8_lossy(&line), "failed to parse incoming message");
                    continue;
                }
            };

            // Handled inline so cancellation takes effect at once and does
            // not take part in notification ordering.
            if msg.id.is_none() && msg.method == CANCEL_REQUEST_METHOD {
                self.handle_cancel_request(&msg);
                continue;
            }

            match (&msg.id, msg.method.is_empty()) {
                (Some(_), true) => self.handle_response(msg),
                (Some(id), false) => {
                    let key = canonical_id_key(id.get()).unwrap_or_else(|e| {
                        tracing::error!(err = %e, id = %id.get(), "failed to canonicalize inbound request id");
                        id.get().to_string()
                    });
                    let token = self.inner.done.child_token();
                    self.state().inflight.insert(key.clone(), token.clone());
                    let conn = self.clone();
                    tokio::spawn(async move {
                        let mut ctx = Context::background();
                        ctx.cancel = token.clone();
                        conn.handle_inbound(ctx, msg).await;
                        conn.state().inflight.remove(&key);
                        token.cancel();
                    });
                }
                (None, false) => {
                    let mut last = self
                        .inner
                        .last_enqueued
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let seq = *last + 1;
                    match tx.try_send((seq, msg)) {
                        Ok(()) => *last = seq,
                        Err(_) => {
                            drop(last);
                            tracing::error!(
                                capacity = self.inner.queue_capacity,
                                "failed to queue notification; closing connection"
                            );
                            break "notification queue overflow".to_string();
                        }
                    }
                }
                (None, true) => {
                    tracing::error!(raw = %String::from_utf8_lossy(&line), "received message with neither id nor method");
                }
            }
        };
        drop(tx);
        self.shutdown_receive(cause);
    }

    fn shutdown_receive(&self, cause: String) {
        self.state().cause.get_or_insert(cause.clone());
        // Fail waiting callers first; the dropped sender lets the queue drain.
        self.inner.done.cancel();
        let final_seq = *self
            .inner
            .last_enqueued
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let conn = self.clone();
        // Notification handlers may block until cancelled, so never wait for
        // the drain on the reader task.
        tokio::spawn(async move {
            let mut rx = conn.inner.completed.subscribe();
            let _ = tokio::time::timeout(
                NOTIFICATION_QUEUE_DRAIN_TIMEOUT,
                rx.wait_for(|c| *c >= final_seq),
            )
            .await;
            conn.inner.inbound.cancel();
        });
        tracing::info!(cause = %cause, "connection closed");
    }

    async fn process_notifications(self, mut rx: mpsc::Receiver<(u64, AnyMessage)>) {
        while let Some((seq, msg)) = rx.recv().await {
            let mut ctx = Context::background();
            ctx.cancel = self.inner.inbound.clone();
            self.handle_inbound(ctx, msg).await;
            self.inner.completed.send_replace(seq);
        }
    }

    fn handle_response(&self, msg: AnyMessage) {
        let Some(id) = &msg.id else { return };
        let key = canonical_id_key(id.get()).unwrap_or_else(|e| {
            tracing::error!(err = %e, id = %id.get(), "failed to canonicalize response id");
            id.get().to_string()
        });
        let Some(tx) = self.state().pending.remove(&key) else {
            return;
        };
        let watermark = *self
            .inner
            .last_enqueued
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = tx.send(Envelope { msg, watermark });
    }

    fn handle_cancel_request(&self, msg: &AnyMessage) {
        let params: CancelRequestParams =
            match msg.params.as_ref().map(|p| serde_json::from_str(p.get())) {
                Some(Ok(p)) => p,
                Some(Err(e)) => {
                    tracing::error!(err = %e, "failed to parse $/cancel_request params");
                    return;
                }
                None => {
                    tracing::error!("received $/cancel_request without requestId");
                    return;
                }
            };
        let raw = params.request_id.get();
        if raw.trim().is_empty() {
            tracing::error!("received $/cancel_request without requestId");
            return;
        }
        let key = canonical_id_key(raw).unwrap_or_else(|_| raw.to_string());
        if let Some(token) = self.state().inflight.get(&key).cloned() {
            token.cancel();
        }
    }

    async fn handle_inbound(&self, ctx: Context, req: AnyMessage) {
        let mut res = AnyMessage {
            jsonrpc: "2.0".into(),
            id: req.id,
            ..Default::default()
        };
        let Some(handler) = &self.inner.handler else {
            if res.id.is_some() {
                res.error = Some(RequestError::method_not_found(&req.method));
                let _ = self.send_message(&res).await;
            }
            return;
        };
        let result = handler.handle(ctx, &req.method, req.params).await;
        if res.id.is_none() {
            if let Err(e) = result {
                // Per ACP, unknown extension notifications are ignored.
                if e.code == -32601 && req.method.starts_with('_') {
                    return;
                }
                tracing::error!(method = %req.method, err = %e, "failed to handle notification");
            }
            return;
        }
        match result {
            Ok(v) => match serde_json::value::to_raw_value(&v) {
                Ok(raw) => res.result = Some(raw),
                Err(e) => res.error = Some(RequestError::internal(e)),
            },
            Err(e) => res.error = Some(e),
        }
        let _ = self.send_message(&res).await;
    }

    async fn send_message(&self, msg: &AnyMessage) -> std::io::Result<()> {
        let mut msg_bytes = {
            let mut m = serde_json::to_vec(&MessageView(msg))?;
            m.push(b'\n');
            m
        };
        let mut w = self.inner.writer.lock().await;
        w.write_all(&msg_bytes).await?;
        msg_bytes.clear();
        w.flush().await
    }

    fn prepare_request(&self, method: &str, params: Option<Box<RawValue>>) -> (AnyMessage, String) {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let key = id.to_string();
        let msg = AnyMessage {
            jsonrpc: "2.0".into(),
            id: Some(RawValue::from_string(key.clone()).expect("integer is valid JSON")),
            method: method.into(),
            params,
            ..Default::default()
        };
        (msg, key)
    }

    /// Go `SendRequest` returning the raw result (absent result → `None`).
    pub async fn send_request_raw(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<Box<RawValue>>,
    ) -> Result<Option<Box<RawValue>>, RequestError> {
        let (msg, key) = self.prepare_request(method, params);
        let (tx, rx) = oneshot::channel();
        self.state().pending.insert(key.clone(), tx);
        // Dropping the caller's future (e.g. a timeout) must not leak the slot.
        let _guard = PendingGuard {
            conn: self,
            key: &key,
        };
        if let Err(e) = self.send_message(&msg).await {
            return Err(RequestError::internal(e));
        }
        let env = self.wait_for_response(ctx, rx, &key).await?;
        self.wait_notifications_up_to(ctx, env.watermark).await?;
        if let Some(e) = env.msg.error {
            return Err(e);
        }
        Ok(env.msg.result)
    }

    /// Go `SendRequest[T]`. A response without a result yields `T::default()`.
    pub async fn send_request<T, P>(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<&P>,
    ) -> Result<T, RequestError>
    where
        T: DeserializeOwned + Default,
        P: Serialize + ?Sized,
    {
        let params = encode_params(params)?;
        match self.send_request_raw(ctx, method, params).await? {
            Some(raw) => serde_json::from_str(raw.get()).map_err(RequestError::internal),
            None => Ok(T::default()),
        }
    }

    /// Go `SendRequestNoResult`.
    pub async fn send_request_no_result<P>(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<&P>,
    ) -> Result<(), RequestError>
    where
        P: Serialize + ?Sized,
    {
        let params = encode_params(params)?;
        self.send_request_raw(ctx, method, params).await.map(|_| ())
    }

    /// Go `SendNotification`.
    pub async fn send_notification<P>(
        &self,
        ctx: &Context,
        method: &str,
        params: Option<&P>,
    ) -> Result<(), RequestError>
    where
        P: Serialize + ?Sized,
    {
        if ctx.is_cancelled() {
            return Err(RequestError::internal("context canceled"));
        }
        let msg = AnyMessage {
            jsonrpc: "2.0".into(),
            method: method.into(),
            params: encode_params(params)?,
            ..Default::default()
        };
        self.send_message(&msg)
            .await
            .map_err(RequestError::internal)
    }

    async fn wait_for_response(
        &self,
        ctx: &Context,
        rx: oneshot::Receiver<Envelope>,
        key: &str,
    ) -> Result<Envelope, RequestError> {
        let disconnected = || RequestError::internal("peer disconnected before response");
        tokio::select! {
            biased;
            r = rx => match r {
                Ok(env) => Ok(env),
                Err(_) => Err(disconnected()),
            },
            _ = self.inner.done.cancelled() => {
                self.state().pending.remove(key);
                Err(disconnected())
            }
            _ = ctx.cancel.cancelled() => {
                // Prefer reporting the disconnect, and do not queue a cancel
                // notification to a dead peer.
                if self.inner.done.is_cancelled() {
                    self.state().pending.remove(key);
                    return Err(disconnected());
                }
                self.send_cancel_request(key);
                self.state().pending.remove(key);
                Err(RequestError::request_cancelled(Some(serde_json::json!({"error": "context canceled"}))))
            }
        }
    }

    async fn wait_notifications_up_to(
        &self,
        ctx: &Context,
        target: u64,
    ) -> Result<(), RequestError> {
        if target == 0 {
            return Ok(());
        }
        let mut rx = self.inner.completed.subscribe();
        tokio::select! {
            biased;
            r = rx.wait_for(|c| *c >= target) => match r {
                Ok(_) => Ok(()),
                Err(_) => Err(RequestError::internal("peer disconnected while waiting for pre-response notifications")),
            },
            _ = self.inner.done.cancelled() => {
                // The drain may still finish; only fail if it has not.
                if *self.inner.completed.borrow() >= target {
                    return Ok(());
                }
                Err(RequestError::internal("peer disconnected while waiting for pre-response notifications"))
            }
            _ = ctx.cancel.cancelled() => Err(RequestError::request_cancelled(Some(serde_json::json!({"error": "context canceled"})))),
        }
    }

    fn send_cancel_request(&self, key: &str) {
        if key.trim().is_empty() || self.inner.done.is_cancelled() {
            return;
        }
        {
            let mut st = self.state();
            if st.pending_cancel.len() >= MAX_PENDING_CANCEL_REQUESTS {
                tracing::debug!(
                    queue_len = MAX_PENDING_CANCEL_REQUESTS,
                    "dropping $/cancel_request due to full queue"
                );
                return;
            }
            st.pending_cancel.push_back(key.to_string());
        }
        self.inner.cancel_signal.notify_one();
    }

    /// Sends queued `$/cancel_request` notifications off the caller's path,
    /// so a peer that stopped reading cannot block a cancelled caller.
    async fn send_cancel_requests(self) {
        loop {
            tokio::select! {
                _ = self.inner.done.cancelled() => return,
                _ = self.inner.cancel_signal.notified() => {}
            }
            loop {
                let Some(key) = self.state().pending_cancel.pop_front() else {
                    break;
                };
                let Ok(raw) = RawValue::from_string(key) else {
                    continue;
                };
                let params = CancelRequestParams { request_id: raw };
                let bg = Context::background();
                let send = self.send_notification(&bg, CANCEL_REQUEST_METHOD, Some(&params));
                tokio::select! {
                    _ = self.inner.done.cancelled() => return,
                    r = send => if let Err(e) = r {
                        tracing::debug!(err = %e, "failed to send $/cancel_request");
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.state().pending.len()
    }

    #[cfg(test)]
    pub(crate) fn pending_cancel_snapshot(&self) -> Vec<String> {
        self.state().pending_cancel.iter().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn queue_cancel_for_test(&self, key: &str) {
        self.send_cancel_request(key);
    }
}

struct PendingGuard<'a> {
    conn: &'a Connection,
    key: &'a str,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.conn.state().pending.remove(self.key);
    }
}

/// Serializes `AnyMessage` with `jsonrpc` always "2.0" (Go `sendMessage`).
struct MessageView<'a>(&'a AnyMessage);

impl Serialize for MessageView<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let m = self.0;
        let mut st = s.serialize_struct("anyMessage", 6)?;
        st.serialize_field("jsonrpc", "2.0")?;
        if let Some(id) = &m.id {
            st.serialize_field("id", id)?;
        }
        if !m.method.is_empty() {
            st.serialize_field("method", &m.method)?;
        }
        if let Some(p) = &m.params {
            st.serialize_field("params", p)?;
        }
        if let Some(r) = &m.result {
            st.serialize_field("result", r)?;
        }
        if let Some(e) = &m.error {
            st.serialize_field("error", e)?;
        }
        st.end()
    }
}

fn encode_params<P: Serialize + ?Sized>(
    params: Option<&P>,
) -> Result<Option<Box<RawValue>>, RequestError> {
    params
        .map(|p| serde_json::value::to_raw_value(p))
        .transpose()
        .map_err(|e| {
            RequestError::invalid_params(Some(serde_json::json!({"error": e.to_string()})))
        })
}

/// `read_until('\n')` capped at Go's 10 MiB scanner buffer.
async fn read_line_limited<R: AsyncBufReadExt + Unpin>(
    r: &mut R,
    out: &mut Vec<u8>,
) -> std::io::Result<usize> {
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Ok(out.len());
        }
        let (done, used) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (true, i + 1),
            None => (false, buf.len()),
        };
        out.extend_from_slice(&buf[..used]);
        r.consume(used);
        if out.len() > MAX_LINE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "bufio.Scanner: token too long",
            ));
        }
        if done {
            if out.ends_with(b"\n") {
                out.pop();
                if out.ends_with(b"\r") {
                    out.pop();
                }
            }
            // Signal "line read" even for an empty line.
            return Ok(out.len().max(1));
        }
    }
}

// ---- JSON-RPC id canonicalization (Go canonicalJSONRPCIDKey) ----

const MAX_ID_KEY_LEN: usize = 4096;
const MAX_ID_ABS_EXP10: i64 = 4096;

/// Go `canonicalJSONRPCIDKey`: equal ids (`1`, `1.0`, `10e-1`, `"a"` vs
/// `"\u0061"`) map to the same key so cancels and responses match.
pub(crate) fn canonical_id_key(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty json-rpc id".into());
    }
    // Numbers go through the exact decimal parser: serde_json would reject
    // or round ids like 1e4097 that Go keeps as json.Number.
    if trimmed.starts_with(['-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9']) {
        return canonical_numeric_id_key(trimmed);
    }
    let v: Value = serde_json::from_str(trimmed).map_err(|e| e.to_string())?;
    match v {
        Value::Null => Ok("null".into()),
        Value::String(s) => serde_json::to_string(&s).map_err(|e| e.to_string()),
        Value::Number(_) => canonical_numeric_id_key(trimmed),
        _ => Err("json-rpc id must be string, number, or null".into()),
    }
}

fn canonical_numeric_id_key(raw: &str) -> Result<String, String> {
    let (negative, digits, exp10) = parse_numeric_id(raw.trim())?;
    format_canonical_numeric_id(negative, digits, exp10)
}

const INVALID_NUMERIC: &str = "invalid json-rpc numeric id";
const NUMERIC_TOO_LARGE: &str = "json-rpc numeric id too large";

fn parse_numeric_id(raw: &str) -> Result<(bool, String, i64), String> {
    let b = raw.as_bytes();
    let bad = || INVALID_NUMERIC.to_string();
    if b.is_empty() {
        return Err(bad());
    }
    let mut i = 0;
    let mut negative = false;
    if b[0] == b'-' {
        negative = true;
        i += 1;
        if i >= b.len() {
            return Err(bad());
        }
    }
    let int_start = i;
    match b[i] {
        b'0' => {
            i += 1;
            if i < b.len() && b[i].is_ascii_digit() {
                return Err(bad());
            }
        }
        b'1'..=b'9' => {
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        }
        _ => return Err(bad()),
    }
    let int_digits = &raw[int_start..i];
    let mut frac_digits = "";
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if s == i {
            return Err(bad());
        }
        frac_digits = &raw[s..i];
    }
    let mut exponent: i64 = 0;
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i >= b.len() {
            return Err(bad());
        }
        let mut sign = 1;
        if b[i] == b'+' || b[i] == b'-' {
            if b[i] == b'-' {
                sign = -1;
            }
            i += 1;
            if i >= b.len() {
                return Err(bad());
            }
        }
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if s == i {
            return Err(bad());
        }
        let mut mag: i64 = 0;
        for d in raw[s..i].bytes() {
            let d = (d - b'0') as i64;
            if mag > (MAX_ID_ABS_EXP10 - d) / 10 {
                return Err(NUMERIC_TOO_LARGE.into());
            }
            mag = mag * 10 + d;
        }
        exponent = sign * mag;
    }
    if i != b.len() {
        return Err(bad());
    }
    let digits = format!("{int_digits}{frac_digits}")
        .trim_start_matches('0')
        .to_string();
    if digits.is_empty() {
        return Ok((false, String::new(), 0));
    }
    if digits.len() > MAX_ID_KEY_LEN {
        return Err(NUMERIC_TOO_LARGE.into());
    }
    Ok((negative, digits, exponent - frac_digits.len() as i64))
}

fn format_canonical_numeric_id(
    negative: bool,
    mut digits: String,
    mut exp10: i64,
) -> Result<String, String> {
    while digits.ends_with('0') {
        digits.pop();
        exp10 += 1;
    }
    if digits.is_empty() {
        return Ok("0".into());
    }
    let sign = if negative { "-" } else { "" };
    let max = MAX_ID_KEY_LEN as i64;
    let len = digits.len() as i64;
    if exp10 >= 0 {
        if exp10 > max - len {
            return Err(NUMERIC_TOO_LARGE.into());
        }
        return Ok(format!("{sign}{digits}{}", "0".repeat(exp10 as usize)));
    }
    let scale = -exp10;
    if scale > max {
        return Err(NUMERIC_TOO_LARGE.into());
    }
    if len > scale {
        let (int_part, frac_part) = digits.split_at((len - scale) as usize);
        return Ok(format!("{sign}{int_part}.{frac_part}"));
    }
    let zeros = scale - len;
    if zeros > max - len - 2 {
        return Err(NUMERIC_TOO_LARGE.into());
    }
    Ok(format!("{sign}0.{}{digits}", "0".repeat(zeros as usize)))
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
