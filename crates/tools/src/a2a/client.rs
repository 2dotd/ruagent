//! The a2a-go v2 client surface the toolset uses: agent-card resolution
//! (`a2aclient/agentcard`), the client factory's transport selection
//! (`a2aclient/factory.go`), and the JSON-RPC streaming transports for
//! A2A 1.0 (`a2aclient/jsonrpc.go`) and 0.3 (`a2acompat/a2av0`).
//!
//! Only `SendStreamingMessage` is ported, with the wire fields the toolset
//! reads (names, skills, interfaces, message/task text). `ruagent-a2a`
//! holds the full protocol types but depends on this crate, so they can
//! not be shared here.

use std::collections::BTreeMap;
use std::time::Duration;

use futures::stream::BoxStream;
use futures::StreamExt;
use ruagent_core::context::Context;
use ruagent_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Go `a2a.Version`.
pub const VERSION: &str = "1.0";
/// Go `a2av0.Version`.
pub const V0_VERSION: &str = "0.3";
/// Go `a2a.TransportProtocolJSONRPC`.
pub const TRANSPORT_JSONRPC: &str = "JSONRPC";
/// Go `a2a.TransportProtocolHTTPJSON`.
pub const TRANSPORT_HTTP_JSON: &str = "HTTP+JSON";
/// Go `a2asrv.WellKnownAgentCardPath`.
pub const WELL_KNOWN_AGENT_CARD_PATH: &str = "/.well-known/agent-card.json";
/// Go `a2a.SvcParamVersion`.
const SVC_PARAM_VERSION: &str = "A2A-Version";

/// Go `a2a.AgentCard`, the fields the toolset reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentCard {
    pub name: String,
    pub description: String,
    pub skills: Vec<AgentSkill>,
    /// Go `[]*AgentInterface`: entries may be null on the wire.
    pub supported_interfaces: Vec<Option<AgentInterface>>,
}

/// Go `a2a.AgentSkill`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AgentSkill {
    pub id: String,
    pub name: String,
    pub description: String,
}

/// Go `a2a.AgentInterface`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct AgentInterface {
    pub url: String,
    #[serde(rename = "protocolBinding")]
    pub protocol_binding: String,
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
}

/// Go `a2a.MessageRole`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Agent,
}

/// Go `a2a.Part`: only text content is read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Part {
    text: Option<String>,
}

impl Part {
    /// Go `a2a.NewTextPart`.
    pub fn new_text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
        }
    }

    /// Go `Part.Text`: the text, or empty for other content.
    pub fn text(&self) -> &str {
        self.text.as_deref().unwrap_or("")
    }

    fn from_wire(v: &Value) -> Option<Self> {
        if v.is_null() {
            return None;
        }
        Some(Self {
            text: v.get("text").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// Go `a2a.Message`.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub id: String,
    pub role: MessageRole,
    /// Go `ContentParts` (`[]*Part`): entries may be null.
    pub parts: Vec<Option<Part>>,
}

impl Message {
    /// Go `a2a.NewMessage`.
    pub fn new(role: MessageRole, parts: Vec<Part>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            role,
            parts: parts.into_iter().map(Some).collect(),
        }
    }

    fn from_wire(v: &Value) -> Self {
        let role = match v.get("role").and_then(Value::as_str) {
            Some("ROLE_USER" | "user") => MessageRole::User,
            _ => MessageRole::Agent,
        };
        Self {
            id: str_field(v, "messageId"),
            role,
            parts: parts_of(v),
        }
    }
}

/// Go `a2a.TaskStatus`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskStatus {
    pub message: Option<Message>,
}

impl TaskStatus {
    fn from_wire(v: Option<&Value>) -> Self {
        Self {
            message: v
                .and_then(|s| s.get("message"))
                .filter(|m| !m.is_null())
                .map(Message::from_wire),
        }
    }
}

/// Go `a2a.Artifact`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Artifact {
    pub parts: Vec<Option<Part>>,
}

/// Go `a2a.Event`: what a stream yields.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Message(Message),
    Task { status: TaskStatus },
    StatusUpdate { status: TaskStatus },
    ArtifactUpdate { artifact: Option<Artifact> },
}

impl Event {
    /// Go `a2a.StreamResponse.UnmarshalJSON` (1.0: one wrapper field).
    fn from_v1(v: &Value) -> Result<Self> {
        let field = |name: &str| v.get(name).filter(|x| !x.is_null());
        let found: Vec<Event> = [
            field("message").map(|m| Event::Message(Message::from_wire(m))),
            field("task").map(|t| Event::Task {
                status: TaskStatus::from_wire(t.get("status")),
            }),
            field("statusUpdate").map(|u| Event::StatusUpdate {
                status: TaskStatus::from_wire(u.get("status")),
            }),
            field("artifactUpdate").map(|u| Event::ArtifactUpdate {
                artifact: artifact_of(u),
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        match <[Event; 1]>::try_from(found) {
            Ok([event]) => Ok(event),
            Err(found) if found.is_empty() => {
                Err(other("failed to unmarshal event: unknown event type"))
            }
            Err(_) => Err(other(
                "failed to unmarshal event: expected exactly one event",
            )),
        }
    }

    /// The 0.3 event union, discriminated by `kind` (`a2av0` conversions).
    fn from_v0(v: &Value) -> Result<Self> {
        match v.get("kind").and_then(Value::as_str).unwrap_or("") {
            "message" => Ok(Event::Message(Message::from_wire(v))),
            "task" => Ok(Event::Task {
                status: TaskStatus::from_wire(v.get("status")),
            }),
            "status-update" => Ok(Event::StatusUpdate {
                status: TaskStatus::from_wire(v.get("status")),
            }),
            "artifact-update" => Ok(Event::ArtifactUpdate {
                artifact: artifact_of(v),
            }),
            kind => Err(other(format!("unknown event kind {kind:?}"))),
        }
    }
}

fn artifact_of(v: &Value) -> Option<Artifact> {
    v.get("artifact")
        .filter(|a| !a.is_null())
        .map(|a| Artifact { parts: parts_of(a) })
}

fn parts_of(v: &Value) -> Vec<Option<Part>> {
    v.get("parts")
        .and_then(Value::as_array)
        .map(|parts| parts.iter().map(Part::from_wire).collect())
        .unwrap_or_default()
}

fn str_field(v: &Value, name: &str) -> String {
    v.get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Go `a2a.SendMessageRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct SendMessageRequest {
    pub message: Message,
}

impl SendMessageRequest {
    fn v1_wire(&self) -> Value {
        json!({ "message": {
            "messageId": self.message.id,
            "role": match self.message.role {
                MessageRole::User => "ROLE_USER",
                MessageRole::Agent => "ROLE_AGENT",
            },
            "parts": self.message.parts.iter().flatten()
                .map(|p| json!({ "text": p.text() })).collect::<Vec<_>>(),
        }})
    }

    /// Go `a2av0.FromV1SendMessageRequest`.
    fn v0_wire(&self) -> Value {
        json!({ "message": {
            "kind": "message",
            "messageId": self.message.id,
            "role": match self.message.role {
                MessageRole::User => "user",
                MessageRole::Agent => "agent",
            },
            "parts": self.message.parts.iter().flatten()
                .map(|p| json!({ "kind": "text", "text": p.text() })).collect::<Vec<_>>(),
        }})
    }
}

/// Go `streamingSender`: what the handler streams through.
pub trait StreamingSender: Send + Sync {
    fn send_streaming_message<'a>(
        &'a self,
        ctx: &'a Context,
        req: SendMessageRequest,
    ) -> BoxStream<'a, Result<Event>>;
}

fn other(msg: impl Into<String>) -> Error {
    Error::Other(anyhow::anyhow!(msg.into()))
}

// ─── card resolution ──────────────────────────────────────────────────────

/// Go `agentcard.ErrStatusNotOK`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("card request failed, status: {status}")]
pub struct ErrStatusNotOk {
    pub status_code: u16,
    pub status: String,
}

/// A failed card resolution: a non-OK status, or anything else.
#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error(transparent)]
    Status(ErrStatusNotOk),
    #[error("{0}")]
    Other(String),
}

/// Go `retryAfterRecorder`'s record: the status and Retry-After header of
/// the most recent >=400 card response (Go records it in a RoundTripper
/// because the SDK resolver drops the response; the port's resolver fills
/// it directly).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetryAfterRecorder {
    pub status: u16,
    pub retry_after: String,
}

/// Go `agentcard.Resolver.Resolve(ctx, baseURL, WithPath(path))`: GETs the
/// card at `baseURL` joined with `path` and parses it.
pub async fn resolve_card(
    client: &reqwest::Client,
    base_url: &str,
    path: &str,
    parse: fn(&[u8]) -> Result<AgentCard>,
    rec: &mut RetryAfterRecorder,
) -> std::result::Result<AgentCard, ResolveError> {
    let req_url = join_path(base_url, path)
        .map_err(|e| ResolveError::Other(format!("url construction failed: {e}")))?;
    let resp = client
        .get(req_url)
        .send()
        .await
        .map_err(|e| ResolveError::Other(format!("card request failed: {e}")))?;
    let status = resp.status();
    if status.as_u16() >= 400 {
        rec.status = status.as_u16();
        rec.retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
    }
    if status != reqwest::StatusCode::OK {
        return Err(ResolveError::Status(ErrStatusNotOk {
            status_code: status.as_u16(),
            status: status.to_string(),
        }));
    }
    let body = resp
        .bytes()
        .await
        .map_err(|e| ResolveError::Other(format!("failed to read card response: {e}")))?;
    parse(&body).map_err(|e| ResolveError::Other(format!("failed to parse agent card: {e}")))
}

/// Go `url.JoinPath(base, path)`.
fn join_path(base: &str, path: &str) -> std::result::Result<url::Url, url::ParseError> {
    let mut u = url::Url::parse(base)?;
    let joined = format!(
        "{}/{}",
        u.path().trim_end_matches('/'),
        path.trim_start_matches('/')
    );
    u.set_path(&joined);
    Ok(u)
}

// ─── client factory ───────────────────────────────────────────────────────

/// The client a factory returns: one transport to one interface.
pub struct Client {
    http: reqwest::Client,
    endpoint: AgentInterface,
    /// The protocol version the transport speaks (Go `selected.semver`).
    version: &'static str,
    headers: BTreeMap<String, String>,
}

/// Go `semver.Major` over `v`-prefixed versions: "v1", "v0", or "" when
/// the version is not semver.
fn semver_major(version: &str) -> String {
    let v = version.strip_prefix('v').unwrap_or(version);
    let mut parts = v.split('.');
    let valid = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match parts.next() {
        Some(major) if valid(major) && parts.all(valid) => format!("v{major}"),
        _ => String::new(),
    }
}

/// Go `a2aclient.NewFromCard` with the toolset's options: defaults
/// disabled, a JSON-RPC 1.0 transport and a JSON-RPC 0.3 compat
/// transport. Interfaces with a supported binding are tried newest
/// protocol version first, in card order otherwise; `headers` go to the
/// interface the factory selects.
pub fn new_from_card(
    card: &AgentCard,
    http: reqwest::Client,
    headers: BTreeMap<String, String>,
) -> Result<Client> {
    if card.supported_interfaces.is_empty() {
        return Err(other("agent card has no supported interfaces"));
    }
    let registered = [
        (VERSION, TRANSPORT_JSONRPC),
        (V0_VERSION, TRANSPORT_JSONRPC),
    ];
    let mut candidates: Vec<(&'static str, &AgentInterface)> = Vec::new();
    for iface in card.supported_interfaces.iter().flatten() {
        let exact = registered.iter().find(|(v, p)| {
            *p == iface.protocol_binding && semver_key(v) == semver_key(&iface.protocol_version)
        });
        let compatible = exact.or_else(|| {
            let major = semver_major(&semver_key(&iface.protocol_version));
            registered.iter().find(|(v, p)| {
                *p == iface.protocol_binding && !major.is_empty() && semver_major(v) == major
            })
        });
        if let Some((version, _)) = compatible {
            candidates.push((version, iface));
        }
    }
    if candidates.is_empty() {
        let protocols: Vec<String> = card
            .supported_interfaces
            .iter()
            .flatten()
            .map(|a| format!("{}_{}", a.protocol_binding, a.protocol_version))
            .collect();
        return Err(other(format!(
            "no compatible transports found: available transports - [{}]",
            protocols.join(",")
        )));
    }
    // Newest protocol version first; stable, so card order breaks ties.
    candidates.sort_by(|a, b| version_cmp(b.0, a.0));
    let (version, endpoint) = candidates[0];
    Ok(Client {
        http,
        endpoint: endpoint.clone(),
        version,
        headers,
    })
}

fn semver_key(version: &str) -> String {
    if version.starts_with('v') {
        version.to_string()
    } else {
        format!("v{version}")
    }
}

fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let nums = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    nums(a).cmp(&nums(b))
}

impl Client {
    /// The interface this client talks to.
    pub fn endpoint(&self) -> &AgentInterface {
        &self.endpoint
    }

    async fn open_stream(&self, req: &SendMessageRequest) -> Result<reqwest::Response> {
        let (method, params) = if self.version == VERSION {
            ("SendStreamingMessage", req.v1_wire())
        } else {
            ("message/stream", req.v0_wire())
        };
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
            "id": uuid::Uuid::new_v4().to_string(),
        });
        let mut request = self
            .http
            .post(&self.endpoint.url)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header(SVC_PARAM_VERSION, self.version)
            .json(&body);
        for (k, v) in &self.headers {
            request = request.header(k.as_str(), v.as_str());
        }
        let resp = request
            .send()
            .await
            .map_err(|e| other(format!("failed to send HTTP request: {e}")))?;
        if resp.status() != reqwest::StatusCode::OK {
            return Err(other(format!("unexpected HTTP status: {}", resp.status())));
        }
        Ok(resp)
    }
}

impl StreamingSender for Client {
    fn send_streaming_message<'a>(
        &'a self,
        _ctx: &'a Context,
        req: SendMessageRequest,
    ) -> BoxStream<'a, Result<Event>> {
        let v1 = self.version == VERSION;
        let stream = async_stream(move |tx| async move {
            let mut resp = match self.open_stream(&req).await {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            let mut parser = SseParser::default();
            loop {
                let chunk = match resp.chunk().await {
                    Ok(Some(c)) => c,
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(other(format!("failed to read stream: {e}"))));
                        return;
                    }
                };
                for data in parser.push(&chunk) {
                    let event = decode_frame(&data, v1);
                    let failed = event.is_err();
                    if tx.send(event).is_err() || failed {
                        return;
                    }
                }
            }
            for data in parser.finish() {
                let event = decode_frame(&data, v1);
                let failed = event.is_err();
                if tx.send(event).is_err() || failed {
                    return;
                }
            }
        });
        stream.boxed()
    }
}

/// Go `parseSSEStream` + `StreamResponse` decoding of one data frame.
fn decode_frame(data: &str, v1: bool) -> Result<Event> {
    #[derive(Deserialize)]
    struct ClientResponse {
        #[serde(default)]
        result: Option<Value>,
        #[serde(default)]
        error: Option<RpcError>,
    }
    #[derive(Deserialize, Serialize)]
    struct RpcError {
        #[serde(default)]
        code: i64,
        #[serde(default)]
        message: String,
    }
    let resp: ClientResponse =
        serde_json::from_str(data).map_err(|e| other(format!("failed to parse SSE data: {e}")))?;
    if let Some(err) = resp.error {
        return Err(other(format!("{} (code {})", err.message, err.code)));
    }
    let result = resp.result.unwrap_or(Value::Null);
    if v1 {
        Event::from_v1(&result)
    } else {
        Event::from_v0(&result)
    }
}

/// Go `sse.ParseDataStream`: `data:` lines, dispatched at a blank line.
#[derive(Default)]
struct SseParser {
    buf: Vec<u8>,
    data: Vec<String>,
}

impl SseParser {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            self.line(line.trim_end_matches(['\n', '\r']), &mut out);
        }
        out
    }

    fn line(&mut self, line: &str, out: &mut Vec<String>) {
        if line.is_empty() {
            if !self.data.is_empty() {
                out.push(self.data.join("\n"));
                self.data.clear();
            }
        } else if let Some(rest) = line.strip_prefix("data:") {
            self.data
                .push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        }
    }

    fn finish(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let rest = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
            self.line(rest.trim_end_matches('\r'), &mut out);
        }
        self.line("", &mut out);
        out
    }
}

/// A stream fed by a task through an unbounded channel (Go's `iter.Seq2`
/// generator); the task stops once the receiver is dropped.
fn async_stream<'a, F, Fut>(f: F) -> impl futures::Stream<Item = Result<Event>> + Send + 'a
where
    F: FnOnce(tokio::sync::mpsc::UnboundedSender<Result<Event>>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'a,
{
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let producer = f(tx);
    futures::stream::select(
        futures::stream::once(producer).filter_map(|()| async { None }),
        tokio_stream_from(rx),
    )
}

fn tokio_stream_from(
    rx: tokio::sync::mpsc::UnboundedReceiver<Result<Event>>,
) -> impl futures::Stream<Item = Result<Event>> + Send {
    futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) })
}

/// Go `httpclient.ClientForAllowPrivateIPs(timeout, allow)`.
pub fn http_client(timeout: Duration, allow_private_ips: bool) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(timeout);
    if !allow_private_ips {
        builder = builder.dns_resolver(std::sync::Arc::new(
            ruagent_platform::httpclient::ssrf::SsrfResolver::new(),
        ));
    }
    builder
        .build()
        .map_err(|e| other(format!("building A2A HTTP client: {e}")))
}
