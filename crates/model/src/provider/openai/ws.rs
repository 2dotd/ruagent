//! Port of `provider/openai/ws_pool.go` + `ws_stream.go`: the Responses API
//! over a persistent WebSocket (`provider_opts.transport: websocket`).
//!
//! The pool keeps one idle connection. A stream leases its connection
//! exclusively; overlapping requests dial extra connections. Only a lease
//! that saw a terminal event goes back to the idle slot, and only if the
//! handshake headers (auth) did not change meanwhile.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::{SinkExt, StreamExt};
use ruagent_core::{Context, Error, Result};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::httpclient::Event;
use crate::provider::oaistream::EventStream;

/// Go `wsMaxConnectionAge`: OpenAI enforces 60 minutes; reconnect earlier.
pub const WS_MAX_CONNECTION_AGE: Duration = Duration::from_secs(55 * 60);
/// Go `wsHandshakeTimeout`.
pub const WS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(45);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub type Headers = Vec<(String, String)>;
pub type HeaderFn = Arc<dyn Fn(&Context) -> BoxFuture<'static, Result<Headers>> + Send + Sync>;

/// Go `httpToWSURL`.
pub fn http_to_ws_url(base_url: &str) -> String {
    let mut u = base_url.trim_end_matches('/').to_owned();
    if let Some(rest) = u.strip_prefix("https://") {
        u = format!("wss://{rest}");
    } else if let Some(rest) = u.strip_prefix("http://") {
        u = format!("ws://{rest}");
    }
    if !u.ends_with("/responses") {
        u.push_str("/responses");
    }
    u
}

/// Go `isTerminalEvent`.
pub fn is_terminal_event(t: &str) -> bool {
    matches!(
        t,
        "response.completed" | "response.done" | "response.failed" | "response.incomplete"
    )
}

struct Conn {
    socket: Socket,
    created_at: Instant,
    headers: Headers,
    auth_gen: u64,
}

impl Conn {
    fn is_expired(&self) -> bool {
        self.created_at.elapsed() >= WS_MAX_CONNECTION_AGE
    }
}

#[derive(Default)]
struct PoolState {
    idle: Option<Conn>,
    last_headers: Option<Headers>,
    auth_gen: u64,
    close_gen: u64,
    /// Survives reconnects; sent as `previous_response_id` for server-side caching.
    last_response_id: String,
}

impl PoolState {
    fn invalidate_auth(&mut self, headers: Option<Headers>) {
        self.auth_gen += 1;
        self.last_headers = headers;
        self.last_response_id.clear();
        self.idle = None;
    }
}

/// Go `wsPool`.
pub struct WsPool {
    url: String,
    header_fn: HeaderFn,
    state: Arc<Mutex<PoolState>>,
}

impl WsPool {
    pub fn new(url: impl Into<String>, header_fn: HeaderFn) -> Self {
        Self {
            url: url.into(),
            header_fn,
            state: Arc::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn last_response_id(&self) -> String {
        self.lock().last_response_id.clone()
    }

    /// Go `Close`: idle connection dropped; later requests may reconnect.
    /// Active leases see the generation change and are not returned.
    pub fn close(&self) {
        let mut s = self.lock();
        s.close_gen += 1;
        s.auth_gen += 1;
        s.idle = None;
    }

    /// Go `Stream`: sends `response.create` on a reused or new connection.
    pub async fn stream(
        &self,
        ctx: &Context,
        mut body: serde_json::Map<String, Value>,
    ) -> Result<EventStream> {
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let close_gen = self.lock().close_gen;
        let headers = tokio::select! {
            biased;
            _ = ctx.cancelled() => return Err(Error::Cancelled),
            h = (self.header_fn)(ctx) => h,
        };
        let (idle, auth_gen) = {
            let mut s = self.lock();
            if s.close_gen != close_gen {
                return Err(Error::Provider(
                    "websocket pool closed during header resolution".into(),
                ));
            }
            let headers = match &headers {
                Ok(h) => h,
                Err(e) => {
                    if s.last_headers.is_some() || s.idle.is_some() {
                        s.invalidate_auth(None);
                    }
                    return Err(Error::Provider(format!("websocket pool: headers: {e}")));
                }
            };
            if s.last_headers.as_ref() != Some(headers) {
                tracing::debug!(
                    "WebSocket handshake headers changed, invalidating pooled connection"
                );
                s.invalidate_auth(Some(headers.clone()));
            }
            // An explicit (even null) caller value is never overwritten.
            if !s.last_response_id.is_empty() && !body.contains_key("previous_response_id") {
                body.insert(
                    "previous_response_id".into(),
                    Value::String(s.last_response_id.clone()),
                );
            }
            let idle = s
                .idle
                .take()
                .filter(|c| !c.is_expired() && &c.headers == headers);
            (idle, s.auth_gen)
        };
        let headers = headers?;
        body.remove("stream");
        body.insert("type".into(), Value::String("response.create".into()));
        let msg = Value::Object(body).to_string();

        let conn = match idle {
            Some(mut c) => match c.socket.send(WsMessage::text(msg.clone())).await {
                Ok(()) => c,
                Err(err) => {
                    tracing::warn!(error = %err, "Existing WebSocket connection failed, reconnecting");
                    self.dial(ctx, headers, auth_gen, &msg).await?
                }
            },
            None => self.dial(ctx, headers, auth_gen, &msg).await?,
        };
        Ok(lease_stream(self.state.clone(), conn))
    }

    async fn dial(
        &self,
        ctx: &Context,
        headers: Headers,
        auth_gen: u64,
        msg: &str,
    ) -> Result<Conn> {
        let mut req = self
            .url
            .as_str()
            .into_client_request()
            .map_err(|e| Error::Provider(format!("websocket dial {}: {e}", self.url)))?;
        for (k, v) in &headers {
            if let (Ok(name), Ok(value)) = (
                http::HeaderName::from_bytes(k.as_bytes()),
                http::HeaderValue::from_str(v),
            ) {
                req.headers_mut().insert(name, value);
            }
        }
        tracing::debug!(url = %self.url, "Opening WebSocket connection");
        let connect =
            tokio::time::timeout(WS_HANDSHAKE_TIMEOUT, tokio_tungstenite::connect_async(req));
        let (mut socket, _) = tokio::select! {
            biased;
            _ = ctx.cancelled() => return Err(Error::Cancelled),
            r = connect => r
                .map_err(|_| Error::Provider(format!("websocket dial {}: handshake timeout", self.url)))?
                .map_err(|e| Error::Provider(format!("websocket dial {}: {e}", self.url)))?,
        };
        socket
            .send(WsMessage::text(msg.to_owned()))
            .await
            .map_err(|e| Error::Provider(format!("websocket: write response.create: {e}")))?;
        Ok(Conn {
            socket,
            created_at: Instant::now(),
            headers,
            auth_gen,
        })
    }
}

/// Go `pooledStream`: exclusive lease, returned on drop only when complete.
struct Lease {
    pool: Arc<Mutex<PoolState>>,
    conn: Option<Conn>,
    completed: bool,
    done: bool,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else { return };
        let mut s = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        if self.completed && s.idle.is_none() && conn.auth_gen == s.auth_gen && !conn.is_expired() {
            s.idle = Some(conn);
        }
        // Otherwise the socket drops here, which closes it and unblocks peers.
    }
}

impl Lease {
    /// Go `wsStream.Next` + terminal tracking.
    async fn next(&mut self) -> Option<Result<Event>> {
        if self.done {
            return None;
        }
        let conn = self.conn.as_mut()?;
        loop {
            let frame = match conn.socket.next().await {
                None => {
                    self.done = true;
                    return None;
                }
                Some(Err(e)) => {
                    self.done = true;
                    return Some(Err(Error::Provider(format!("websocket read: {e}"))));
                }
                Some(Ok(f)) => f,
            };
            let data = match frame {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                WsMessage::Close(cf) => {
                    self.done = true;
                    let normal = match cf.as_ref() {
                        None => true,
                        Some(c) => matches!(
                            c.code,
                            CloseCode::Normal | CloseCode::Away | CloseCode::Status
                        ),
                    };
                    return (!normal)
                        .then(|| Err(Error::Provider(format!("websocket read: closed: {cf:?}"))));
                }
                _ => continue,
            };
            if data.trim().is_empty() {
                tracing::debug!("Ignoring empty WebSocket frame");
                continue;
            }
            let ev: Value = match serde_json::from_str(&data) {
                Ok(v) => v,
                Err(e) => {
                    self.done = true;
                    return Some(Err(Error::Provider(format!(
                        "websocket unmarshal event: {e}"
                    ))));
                }
            };
            let t = ev["type"].as_str().unwrap_or("");
            if t == "error" {
                self.done = true;
                let field = |k: &str| {
                    ev.get(k)
                        .or_else(|| ev.get("error").and_then(|e| e.get(k)))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned()
                };
                return Some(Err(Error::Provider(format!(
                    "openai websocket error: {} (param: {})",
                    field("message"),
                    field("param")
                ))));
            }
            if is_terminal_event(t) {
                self.done = true;
                self.completed = true;
                if let Some(id) = ev
                    .pointer("/response/id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let mut s = self.pool.lock().unwrap_or_else(|e| e.into_inner());
                    if self.conn.as_ref().is_some_and(|c| c.auth_gen == s.auth_gen) {
                        s.last_response_id = id.to_owned();
                    }
                }
            }
            return Some(Ok(Event {
                data,
                ..Default::default()
            }));
        }
    }
}

fn lease_stream(pool: Arc<Mutex<PoolState>>, conn: Conn) -> EventStream {
    let lease = Lease {
        pool,
        conn: Some(conn),
        completed: false,
        done: false,
    };
    Box::pin(futures::stream::unfold(lease, |mut l| async move {
        l.next().await.map(|r| (r, l))
    }))
}

#[cfg(test)]
mod tests;
