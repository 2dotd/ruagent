//! Port of docker-agent `examples/mcp-events` (`main.go`, `http.go`): a
//! wire-level MCP Events (experimental SEP-3415) push demo server, over
//! line-delimited stdio JSON-RPC or a single-endpoint Streamable HTTP.
//!
//! Like Go, this stays SDK-free: rmcp has no hook for the custom Events
//! draft notifications either.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub const EXTENSION: &str = "io.modelcontextprotocol/events";
pub const SUBSCRIPTION_META: &str = "io.modelcontextprotocol/subscriptionId";
/// Go `len(s.streams) >= 16`.
pub const MAX_STREAMS: usize = 16;

/// Go `server.writer`: where JSON-RPC frames go (stdout line, HTTP body,
/// SSE frame).
pub type Sink = Arc<dyn Fn(Value) -> std::io::Result<()> + Send + Sync>;

/// Go `request`. `id` is kept raw (`None` = notification) so duplicate
/// detection compares the JSON text, like Go's `string(req.ID)`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: Option<Box<serde_json::value::RawValue>>,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

impl Request {
    fn id_value(&self) -> Value {
        self.id
            .as_ref()
            .and_then(|r| serde_json::from_str(r.get()).ok())
            .unwrap_or(Value::Null)
    }
    fn id_key(&self) -> String {
        self.id
            .as_ref()
            .map(|r| r.get().to_string())
            .unwrap_or_default()
    }
}

/// Go `server`.
#[derive(Clone)]
pub struct Server {
    writer: Sink,
    streams: Arc<Mutex<HashMap<String, CancellationToken>>>,
    workers: TaskTracker,
    /// Go `time.Second`: the tick unit, shortened in tests.
    unit: Duration,
}

impl Server {
    pub fn new(writer: Sink) -> Self {
        Self {
            writer,
            streams: Arc::default(),
            workers: TaskTracker::new(),
            unit: Duration::from_secs(1),
        }
    }

    /// Test seam: scales `interval_seconds` (Go always uses seconds).
    pub fn with_unit(mut self, unit: Duration) -> Self {
        self.unit = unit;
        self
    }

    /// Go `s.workers.Wait()`.
    pub async fn wait(&self) {
        self.workers.close();
        self.workers.wait().await;
    }

    fn write(&self, message: Value) -> std::io::Result<()> {
        (self.writer)(message)
    }

    fn result(&self, id: Value, result: Value) -> std::io::Result<()> {
        self.write(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn failure(&self, id: Value, code: i64, message: &str) -> std::io::Result<()> {
        self.write(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
    }

    fn notify(
        &self,
        method: &str,
        id: &Value,
        mut fields: Map<String, Value>,
    ) -> std::io::Result<()> {
        fields.insert("_meta".into(), json!({ SUBSCRIPTION_META: id }));
        self.write(json!({"jsonrpc": "2.0", "method": method, "params": fields}))
    }

    /// Go `(*server).handle`.
    pub fn handle(&self, ctx: &CancellationToken, req: Request) -> std::io::Result<()> {
        let id = req.id_value();
        match req.method.as_str() {
            "server/discover" => self.result(
                id,
                json!({
                    "resultType": "complete", "supportedVersions": ["2026-07-28"],
                    "capabilities": {"extensions": {EXTENSION: {}}},
                    "instructions": "Discover and subscribe to demo.message using the MCP event tools. The server sends three messages by default, one every five seconds.",
                    "ttlMs": 0, "cacheScope": "public",
                }),
            ),
            "tools/list" => self.result(
                id,
                json!({"resultType": "complete", "tools": [], "ttlMs": 0, "cacheScope": "public"}),
            ),
            "prompts/list" => self.result(
                id,
                json!({"resultType": "complete", "prompts": [], "ttlMs": 0, "cacheScope": "public"}),
            ),
            "events/list" => self.result(id, events_list()),
            "events/stream" => self.open_stream(ctx, &req, id),
            "notifications/cancelled" => {
                let key = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("requestId"))
                    .map(|v| v.to_string())
                    .ok_or_else(|| std::io::Error::other("notifications/cancelled: missing requestId"))?;
                if let Some(cancel) = self.streams.lock().unwrap().get(&key) {
                    cancel.cancel();
                }
                Ok(())
            }
            "ping" => self.result(id, json!({"resultType": "complete"})),
            _ => {
                if req.id.is_none() {
                    return Ok(());
                }
                self.failure(id, -32601, "Method not found")
            }
        }
    }

    fn open_stream(
        &self,
        ctx: &CancellationToken,
        req: &Request,
        id: Value,
    ) -> std::io::Result<()> {
        let Some((interval, count)) = stream_args(req.params.as_ref()) else {
            return self.failure(
                id,
                -32602,
                "Expected demo.message, interval_seconds 1..60, count 1..100",
            );
        };
        let lifetime = ctx.child_token();
        let key = req.id_key();
        {
            let mut streams = self.streams.lock().unwrap();
            if streams.len() >= MAX_STREAMS {
                drop(streams);
                return self.failure(id, -32025, "Subscription limit reached");
            }
            if streams.contains_key(&key) {
                drop(streams);
                return self.failure(id, -32600, "Duplicate request ID");
            }
            streams.insert(key.clone(), lifetime.clone());
        }
        let s = self.clone();
        self.workers.spawn(async move {
            if let Err(err) = s.stream(&lifetime, &id, interval, count).await {
                tracing::warn!("event stream: {err}");
            }
            lifetime.cancel();
            s.streams.lock().unwrap().remove(&key);
        });
        Ok(())
    }

    /// Go `(*server).stream`. Cancellation ends the stream silently (Go
    /// filters `context.Canceled`).
    async fn stream(
        &self,
        ctx: &CancellationToken,
        id: &Value,
        interval: u64,
        count: u64,
    ) -> std::io::Result<()> {
        // This emit-only source has no history: cursors are always null.
        self.notify(
            "notifications/events/active",
            id,
            obj(json!({"cursor": null, "truncated": false})),
        )?;
        let period = self.unit * interval as u32;
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        let hb = self.unit * 30;
        let mut heartbeat = tokio::time::interval_at(tokio::time::Instant::now() + hb, hb);
        let mut sequence = 1;
        while sequence <= count {
            tokio::select! {
                _ = ctx.cancelled() => return Ok(()),
                _ = heartbeat.tick() => {
                    self.notify("notifications/events/heartbeat", id, obj(json!({"cursor": null})))?;
                }
                _ = ticker.tick() => {
                    let now = chrono::Utc::now();
                    self.notify("notifications/events/event", id, obj(json!({
                        "eventId": format!("{id}-{}-{sequence}", now.timestamp_nanos_opt().unwrap_or_default()),
                        "name": "demo.message",
                        "timestamp": now.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
                        "cursor": null,
                        "data": {"message": format!("External update {sequence}: the demo job made progress."), "sequence": sequence},
                    })))?;
                    sequence += 1;
                }
            }
        }
        self.result(
            id.clone(),
            json!({"resultType": "complete", "_meta": { SUBSCRIPTION_META: id }}),
        )
    }
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn events_list() -> Value {
    json!({"resultType": "complete", "events": [{
        "name": "demo.message",
        "description": "A simulated external notification. Emits a finite number of messages, then closes the stream.",
        "delivery": ["push"],
        "inputSchema": {"type": "object", "properties": {
            "interval_seconds": {"type": "integer", "minimum": 1, "maximum": 60, "default": 5},
            "count": {"type": "integer", "minimum": 1, "maximum": 100, "default": 3},
        }, "additionalProperties": false},
        "payloadSchema": {"type": "object", "properties": {"message": {"type": "string"}, "sequence": {"type": "integer"}}, "required": ["message", "sequence"]},
    }]})
}

/// Go's `events/stream` param check: defaults 5s × 3, bounds 1..60 / 1..100.
fn stream_args(params: Option<&Value>) -> Option<(u64, u64)> {
    #[derive(Deserialize)]
    struct Args {
        #[serde(default = "five")]
        interval_seconds: i64,
        #[serde(default = "three")]
        count: i64,
    }
    fn five() -> i64 {
        5
    }
    fn three() -> i64 {
        3
    }
    #[derive(Deserialize)]
    struct Params {
        #[serde(default)]
        name: String,
        #[serde(default = "default_args")]
        arguments: Args,
    }
    fn default_args() -> Args {
        Args {
            interval_seconds: 5,
            count: 3,
        }
    }
    let p: Params = serde_json::from_value(params?.clone()).ok()?;
    let (i, c) = (p.arguments.interval_seconds, p.arguments.count);
    (p.name == "demo.message" && (1..=60).contains(&i) && (1..=100).contains(&c))
        .then_some((i as u64, c as u64))
}

/// Go `run`: serve line-delimited JSON-RPC until EOF, then cancel and wait
/// for the stream workers. A malformed line is fatal, as in Go.
pub async fn run<R: AsyncBufRead + Unpin>(
    ctx: &CancellationToken,
    reader: R,
    writer: Sink,
) -> std::io::Result<()> {
    let ctx = ctx.child_token();
    let s = Server::new(writer);
    let result = serve_lines(&ctx, &s, reader).await;
    ctx.cancel();
    s.wait().await;
    result
}

async fn serve_lines<R: AsyncBufRead + Unpin>(
    ctx: &CancellationToken,
    s: &Server,
    reader: R,
) -> std::io::Result<()> {
    let mut lines = reader.lines();
    while let Some(line) = lines.next_line().await? {
        if line.len() > 1024 * 1024 {
            return Err(std::io::Error::other("token too long"));
        }
        let req: Request = serde_json::from_str(&line)?;
        s.handle(ctx, req)?;
    }
    Ok(())
}

/// Sink writing one JSON document per line to stdout (Go `json.Encoder`).
pub fn stdout_sink() -> Sink {
    let out = Mutex::new(std::io::stdout());
    Arc::new(move |v: Value| {
        use std::io::Write;
        let mut out = out.lock().unwrap();
        serde_json::to_writer(&mut *out, &v)?;
        out.write_all(b"\n")?;
        out.flush()
    })
}

pub mod http {
    //! Port of `examples/mcp-events/http.go`: POST `/mcp` only; notifications
    //! answer 202; `events/stream` answers `text/event-stream` and holds the
    //! request open so stream cancellation follows the HTTP connection.

    use super::*;
    use axum::body::{Body, Bytes};
    use axum::http::{header, Method, StatusCode};
    use axum::response::{IntoResponse, Response};
    use futures::StreamExt;

    const MAX_BODY: usize = 1024 * 1024;

    /// Go `runHTTP`: listen on `address` until `ctx` is cancelled.
    pub async fn run(ctx: CancellationToken, address: &str) -> std::io::Result<()> {
        let listener = tokio::net::TcpListener::bind(address).await?;
        tracing::info!(url = %format!("http://{}/mcp", listener.local_addr()?), "MCP Events demo listening");
        axum::serve(listener, router())
            .with_graceful_shutdown(async move { ctx.cancelled().await })
            .await
    }

    pub fn router() -> axum::Router {
        axum::Router::new().fallback(serve)
    }

    /// Go `serveHTTP`.
    pub async fn serve(method: Method, uri: axum::http::Uri, body: Bytes) -> Response {
        if uri.path() != "/mcp" {
            return (StatusCode::NOT_FOUND, "404 page not found\n").into_response();
        }
        if method != Method::POST {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let req: Request = match (body.len() <= MAX_BODY)
            .then(|| serde_json::from_slice(&body).ok())
            .flatten()
        {
            Some(r) => r,
            None => return (StatusCode::BAD_REQUEST, "Invalid JSON-RPC request\n").into_response(),
        };
        tracing::info!(method = %req.method, "MCP request received");
        if req.id.is_none() {
            return StatusCode::ACCEPTED.into_response();
        }

        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let sink: Sink =
            Arc::new(move |v| tx.send(v).map_err(|_| std::io::Error::other("client gone")));
        let s = Server::new(sink);
        let sse = req.method == "events/stream";
        // Dropping the response body (client disconnect) cancels the stream.
        let ctx = CancellationToken::new();
        if let Err(err) = s.handle(&ctx, req) {
            tracing::info!("MCP request failed: {err}");
        }
        let guard = ctx.drop_guard();
        let frames = tokio_stream_from(rx).map(move |v| {
            let _keep = &guard;
            let text = v.to_string();
            Ok::<_, std::convert::Infallible>(if sse {
                Bytes::from(format!("event: message\ndata: {text}\n\n"))
            } else {
                Bytes::from(format!("{text}\n"))
            })
        });
        // The sender lives in the server's sink; release it once the workers
        // finish so the body ends (Go: `s.workers.Wait()`).
        tokio::spawn(async move {
            s.wait().await;
            drop(s);
        });
        let content_type = if sse {
            "text/event-stream"
        } else {
            "application/json"
        };
        let mut resp = Response::new(Body::from_stream(frames));
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, content_type.parse().unwrap());
        if sse {
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, "no-cache".parse().unwrap());
        }
        resp
    }

    fn tokio_stream_from(
        mut rx: tokio::sync::mpsc::UnboundedReceiver<Value>,
    ) -> impl futures::Stream<Item = Value> + Send {
        futures::stream::poll_fn(move |cx| rx.poll_recv(cx))
    }
}

#[cfg(test)]
#[path = "mcp_events_tests.rs"]
mod tests;
