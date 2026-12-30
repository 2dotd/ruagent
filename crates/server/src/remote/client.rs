//! Port of docker-agent `pkg/runtime/remote/client.go`: the HTTP client for
//! the docker agent server API — CRUD endpoints, the run-agent SSE stream,
//! and the reconnecting session-event stream. Implements [`Backend`].
//!
//! Deviations (ledger §5):
//! - Go's `*http.Client` total `Timeout` has no reqwest equivalent: the
//!   client-level deadline becomes a per-request `.timeout` on non-streaming
//!   requests (the earlier of [`Client::timeout_for`] and the configured
//!   timeout); streaming requests apply none (Go's `streamingHTTPClient`
//!   zeroes `Timeout`).
//! - Request URLs are assembled manually from url-crate parts to mirror Go's
//!   `URL.String()` byte-for-byte (no trailing slash for empty paths, escape
//!   sets per Go 1.26's generated encoding table). url-crate itself deviates:
//!   it lowercases the host, drops explicit default ports, and tolerates
//!   escapes Go rejects.
//! - SSE reads go through `reqwest::Response::chunk` (no `stream` feature);
//!   lines are reassembled by [`SseLineReader`] in place of
//!   `bufio.Scanner`.
//! - Cancellation during a request send surfaces as
//!   [`ruagent_core::Error::Cancelled`] instead of Go's
//!   `performing request: context canceled` text (codebase convention, e.g.
//!   session_manager.rs).
//! - `Event::SessionTitle` requires `session_id` on the Rust wire, so test
//!   wires for that variant carry `"session_id":""` where Go relied on the
//!   zero value (client_test.go ports).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::anyhow;
use async_trait::async_trait;
use ruagent_config::latest::Config;
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error};
use ruagent_runtime::runtime::event::EVENT_TYPES;
use ruagent_runtime::runtime::{ElicitationAction, Event};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::mpsc;
use url::Url;

use super::remote_client::Backend;
use super::{DEFAULT_EVENT_CHANNEL_CAPACITY, MAX_SSE_LINE_BYTES};
use crate::api::{
    AddMessageRequest, AddSummaryRequest, Agent, BatchDeleteSessionsRequest,
    BatchExportSessionsRequest, CreateAgentConfigRequest, CreateAgentConfigResponse,
    CreateAgentRequest, CreateAgentResponse, DeleteAgentRequest, DeleteAgentResponse,
    DesktopTokenResponse, EditAgentConfigRequest, EditAgentConfigResponse, ExportAgentsResponse,
    HealthResponse, ImportAgentRequest, ImportAgentResponse, Message, PullAgentRequest,
    PullAgentResponse, PushAgentRequest, PushAgentResponse, QueueDepthResponse, ReadyResponse,
    ResumeElicitationRequest, ResumeSessionRequest, RunAgentRequest, SessionResponse,
    SessionSnapshotResponse, SessionsResponse, SetSessionStarredRequest, SteerSessionRequest,
    UpdateMessageRequest, UpdateSessionTitleRequest, UpdateSessionTitleResponse,
    UpdateSessionTokensRequest,
};

/// Go's zero-value `time.Time` in RFC 3339 form. `AgentContext.timestamp` is
/// required on the Rust wire; Go's zero time decodes from this string, so it
/// is injected into event payloads that omit `timestamp`.
const GO_ZERO_TIME: &str = "0001-01-01T00:00:00Z";

/// Go `sessionEventGapError`.
pub(super) const SESSION_EVENT_GAP_ERROR: &str =
    "session event stream has a gap; reload the session snapshot before reconnecting";

/// Go's incomplete-run error text (client.go:440).
pub(super) const INCOMPLETE_STREAM_ERROR: &str =
    "remote agent stream ended before completion; the response may be incomplete";

/// Go's reconnect backoff: 250ms doubling to a 5s cap.
const RETRY_BASE_DELAY: Duration = Duration::from_millis(250);
const RETRY_MAX_DELAY: Duration = Duration::from_secs(5);

/// Go `remote.ErrorResponse` (client.go:92): the plain `{"error": "..."}`
/// envelope. Distinct from [`crate::api::ErrorResponse`] (`{code, message}`,
/// the server-side API error type).
#[derive(Debug, Default, serde::Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: String,
}

/// Go's `API error (%d): %s` / `HTTP error %d: %s` pair, shared by
/// `doRequest` and `sessionEventHTTPError.Error`.
fn http_status_error(status: u16, body: &str) -> anyhow::Error {
    match serde_json::from_str::<ErrorBody>(body) {
        Ok(parsed) if !parsed.error.is_empty() => {
            anyhow!("API error ({status}): {}", parsed.error)
        }
        _ => anyhow!("HTTP error {status}: {body}"),
    }
}

/// Go `sessionEventHTTPError`: carries status+body so the reconnect loop can
/// classify 4xx (terminal, except 429) vs 5xx/429 (retry).
#[derive(Debug)]
pub(crate) struct SessionEventHttpError {
    pub(crate) status: u16,
    pub(crate) body: String,
}

impl std::fmt::Display for SessionEventHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match serde_json::from_str::<ErrorBody>(&self.body) {
            Ok(parsed) if !parsed.error.is_empty() => write!(
                f,
                "API error ({status}): {error}",
                status = self.status,
                error = parsed.error
            ),
            _ => write!(f, "HTTP error {}: {}", self.status, self.body),
        }
    }
}

impl std::error::Error for SessionEventHttpError {}

/// Go's `bufio.ErrTooLong`, latched by [`SseLineReader`] when a single line
/// exceeds [`MAX_SSE_LINE_BYTES`]. Message differs from Go's "bufio.Scanner:
/// token too long" (no scanner in Rust); not asserted by tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineTooLong;

impl std::fmt::Display for LineTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "SSE line exceeded the maximum of {MAX_SSE_LINE_BYTES} bytes"
        )
    }
}

impl std::error::Error for LineTooLong {}

/// Incremental `\n`-terminated line reader replacing Go's
/// `bufio.Scanner` + `scanner.Buffer(..., maxSSELineBytes)`. [`SseLineReader::feed`]
/// yields complete lines as chunks arrive; a line longer than
/// [`MAX_SSE_LINE_BYTES`] latches a sticky [`LineTooLong`] (Go's
/// `scanner.Err()`) and discards the rest of the buffer, matching the
/// scanner's stop-on-error consumption. [`SseLineReader::finish`] yields the
/// trailing unterminated line Go's scanner returns at EOF.
pub(crate) struct SseLineReader {
    buf: Vec<u8>,
    err: Option<LineTooLong>,
}

impl SseLineReader {
    pub(crate) fn new() -> Self {
        Self {
            buf: Vec::new(),
            err: None,
        }
    }

    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(chunk);
        let mut lines = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop(); // strip '\n'
            if line.last() == Some(&b'\r') {
                line.pop(); // Go's ScanLines drops a trailing '\r'
            }
            if line.len() > MAX_SSE_LINE_BYTES {
                // The scanner stops consuming on ErrTooLong: discard the
                // remainder of the buffer.
                self.err = Some(LineTooLong);
                self.buf.clear();
                return lines;
            }
            lines.push(line);
        }
        lines
    }

    /// Whether a [`LineTooLong`] has been latched (Go's `scanner.Err()`).
    pub(crate) fn errored(&self) -> bool {
        self.err.is_some()
    }

    /// Go's scanner yields the final unterminated line at EOF.
    pub(crate) fn finish(&mut self) -> Vec<Vec<u8>> {
        if self.err.is_some() {
            self.buf.clear();
            return Vec::new();
        }
        let mut line = std::mem::take(&mut self.buf);
        if line.is_empty() {
            return Vec::new();
        }
        if line.ends_with(b"\r") {
            line.pop();
        }
        if line.len() > MAX_SSE_LINE_BYTES {
            self.err = Some(LineTooLong);
            return Vec::new();
        }
        vec![line]
    }
}

/// Go's `agentruntime.Error(...)` wire event. [`Event::Error`] carries no
/// agent context, so `session_id`/`code` stay empty.
pub(super) fn error_event(message: impl Into<String>) -> Event {
    Event::Error {
        session_id: String::new(),
        error: message.into(),
        code: String::new(),
    }
}

/// Deserialize a full [`Event`] from a wire object, injecting Go's zero
/// timestamp when absent so `AgentContext` (required `timestamp`) decodes
/// like Go's zero-value `time.Time`.
fn decode_event_value(payload: &Value) -> anyhow::Result<Event> {
    let mut wire = payload
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow!("invalid type: expected an object"))?;
    if !wire.contains_key("timestamp") {
        wire.insert("timestamp".into(), GO_ZERO_TIME.into());
    }
    Ok(serde_json::from_value::<Event>(Value::Object(wire))?)
}

/// Go's two-step decode (`NewEvent(type)` lookup, then full unmarshal) as
/// one value-level step:
/// - non-object JSON (other than `null`) fails like Go's first unmarshal;
/// - `null` / missing / non-string / unregistered `type` → `Ok(None)`
///   (Go: zero struct → `NewEvent("")` miss → skip);
/// - otherwise [`decode_event_value`].
fn decode_sse_event(payload: &Value) -> anyhow::Result<Option<Event>> {
    let obj = match payload {
        Value::Object(obj) => obj,
        // Go: unmarshaling `null` into a struct is a no-op → type "" → skip.
        Value::Null => return Ok(None),
        _ => return Err(anyhow!("invalid type: expected an object")),
    };
    let kind = match obj.get("type") {
        None | Some(Value::Null) => return Ok(None), // NewEvent("") → miss
        Some(v) => v
            .as_str()
            .ok_or_else(|| anyhow!("invalid type: expected a string"))?,
    };
    if !EVENT_TYPES.contains(&kind) {
        return Ok(None);
    }
    let event = decode_event_value(payload)?;
    if kind == "elicitation_request" {
        record_elicitation_meta(obj);
    }
    Ok(Some(event))
}

/// What the Rust `Event::ElicitationRequest` drops from Go's
/// `ElicitationRequestEvent`: its `meta` and `session_id`, which the remote
/// runtime's OAuth tracking (`trackOAuthElicitation`) reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElicitationMeta {
    pub meta: Map<String, Value>,
    pub session_id: String,
}

/// Bound of the side-table, Go `remoteHistoryMaxElicitations`.
const MAX_ELICITATION_METAS: usize = 4096;

/// Elicitation IDs are unique per request (Go `requestElicitation`), so one
/// process-wide table serves every client.
fn elicitation_metas() -> &'static Mutex<HashMap<String, ElicitationMeta>> {
    static METAS: OnceLock<Mutex<HashMap<String, ElicitationMeta>>> = OnceLock::new();
    METAS.get_or_init(Default::default)
}

fn record_elicitation_meta(obj: &Map<String, Value>) {
    let id = obj
        .get("elicitation_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(Value::Object(meta)) = obj.get("meta") else {
        return;
    };
    if id.is_empty() || meta.is_empty() {
        return;
    }
    let mut metas = elicitation_metas()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if metas.len() < MAX_ELICITATION_METAS || metas.contains_key(id) {
        metas.insert(
            id.to_string(),
            ElicitationMeta {
                meta: meta.clone(),
                session_id: obj
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
        );
    }
}

/// Removes and returns the `meta`/`session_id` a decoded elicitation request
/// carried on the wire.
fn take_elicitation_meta(elicitation_id: &str) -> Option<ElicitationMeta> {
    elicitation_metas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(elicitation_id)
}

/// Go's `sendClientEvent`: send, or abort on ctx cancellation. Deviation: a
/// dropped receiver makes `send` fail (Go's send on a closed channel would
/// panic — impossible there because the producer owns the close); treated
/// like cancellation.
async fn send_event(ctx: &Context, tx: &mpsc::Sender<Event>, event: Event) -> bool {
    tokio::select! {
        biased;
        result = tx.send(event) => result.is_ok(),
        _ = ctx.cancelled() => false,
    }
}

/// Go's `waitEventStreamRetry`.
pub(super) async fn wait_event_stream_retry(ctx: &Context, delay: Duration) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => true,
        _ = ctx.cancelled() => false,
    }
}

/// Go's `string(action)` (`tools.ElicitationAction` is a string enum);
/// serde's lowercase rename yields the same wire text.
fn elicitation_action_wire(action: ElicitationAction) -> &'static str {
    match action {
        ElicitationAction::Accept => "accept",
        ElicitationAction::Decline => "decline",
        ElicitationAction::Cancel => "cancel",
    }
}

const UPPER_HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Go's `path.Clean` — segment-stack equivalent verified against Go 1.26 on
/// a 48-case corpus: collapse `/` runs, resolve `.`/`..`, keep a leading
/// `..` only when unrooted, empty → ".".
fn go_clean(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let rooted = path.starts_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => match stack.last() {
                Some(&"..") => stack.push(".."),
                Some(_) => {
                    stack.pop();
                }
                None if !rooted => stack.push(".."),
                None => {} // rooted: ".." at the root is dropped
            },
            segment => stack.push(segment),
        }
    }
    if rooted {
        format!("/{}", stack.join("/"))
    } else if stack.is_empty() {
        ".".to_string()
    } else {
        stack.join("/")
    }
}

/// Go's `path.Join(a, b)`: skip empty elements (`""` when none is non-empty),
/// else `Clean` the `/`-joined pair.
fn join_path(base: &str, element: &str) -> String {
    let joined = match (base.is_empty(), element.is_empty()) {
        (true, true) => return String::new(),
        (true, false) => element.to_string(),
        (false, true) => base.to_string(),
        (false, false) => format!("{base}/{element}"),
    };
    go_clean(&joined)
}

/// Go's `escape(s, mode)` core: bytes passing `keep` are copied, everything
/// else becomes `%XX` (uppercase hex). Space is special only in query mode
/// (handled by the caller).
fn escape_bytes(s: &str, keep: impl Fn(u8) -> bool) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if keep(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(UPPER_HEX[(b >> 4) as usize] as char);
            out.push(UPPER_HEX[(b & 15) as usize] as char);
        }
    }
    out
}

/// Go's `url.URL.EscapedPath()` for a URL without `RawPath`:
/// `escape(path, encodePath)` with the Issue 11202 special case — a path
/// equal to `"*"` is kept verbatim. Keep set (alnum + `-_.~` + `$&+,/:;=@`)
/// mirrors Go 1.26's generated encoding table; note `*` is escaped inside a
/// longer path.
fn escape_go_path(s: &str) -> String {
    if s == "*" {
        return "*".to_string();
    }
    escape_bytes(s, |b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_'
                    | b'.'
                    | b'~'
                    | b'$'
                    | b'&'
                    | b'+'
                    | b','
                    | b'/'
                    | b':'
                    | b';'
                    | b'='
                    | b'@'
            )
    })
}

/// Go's `url.PathEscape` (`escape(s, encodePathSegment)`): alnum + `-_.~` +
/// `$&=+:@` are kept; `,;/*/` and everything else are escaped.
fn path_escape(s: &str) -> String {
    escape_bytes(s, |b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'~' | b'$' | b'&' | b'=' | b'+' | b':' | b'@'
            )
    })
}

/// Go's `url.Values.Encode` component escaping (`escape(s,
/// encodeQueryComponent)`): alnum + `-_.~` kept; space → `+`.
fn go_query_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            b => {
                out.push('%');
                out.push(UPPER_HEX[(b >> 4) as usize] as char);
                out.push(UPPER_HEX[(b & 15) as usize] as char);
            }
        }
    }
    out
}

/// Go's `url.QueryUnescape`: `+` → space, `%XX` → byte. Invalid escapes (or
/// non-UTF-8 results — Go keeps invalid UTF-8 bytes in strings) fail the
/// pair; `parseQuery` drops such pairs and keeps parsing.
fn query_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 3 <= bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16)?;
                let lo = (bytes[i + 2] as char).to_digit(16)?;
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Go's `url.ParseQuery` as reflected by `url::Url::query`: split on `&`,
/// skip empty segments, skip segments containing `;` (checked before the
/// `=` split; the resulting error is ignored by `Query()`), split the rest
/// at the first `=`, unescape key+value; pairs with invalid escapes drop.
fn go_query_parse(raw: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for segment in raw.split('&') {
        if segment.is_empty() || segment.contains(';') {
            continue;
        }
        let (key, value) = match segment.split_once('=') {
            Some((k, v)) => (k, v),
            None => (segment, ""),
        };
        if let (Some(k), Some(v)) = (query_unescape(key), query_unescape(value)) {
            pairs.push((k, v));
        }
    }
    pairs
}

/// Go's `url.Values.Encode`: keys sorted bytewise, per-key values in
/// insertion order, every pair written as `key=value` (an empty value still
/// writes `=`).
fn go_query_encode(pairs: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = pairs.iter().collect();
    // Stable: equal keys keep insertion order (Go sorts keys only).
    sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut out = String::new();
    for (i, (key, value)) in sorted.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(&go_query_encode_component(key));
        out.push('=');
        out.push_str(&go_query_encode_component(value));
    }
    out
}

/// Go's `Client` (client.go:27). `Clone` so the stream tasks can hold it.
#[derive(Clone)]
pub struct Client {
    base_url: Url,
    http: reqwest::Client,
    auth_token: String,
    /// Go's `httpClient.Timeout` (default 30s). reqwest has no client-level
    /// timeout, so this is applied per-request on non-streaming calls (the
    /// earlier of this and [`Client::timeout_for`]).
    timeout: Duration,
}

/// Go's `ClientOption` (client.go:34).
pub type ClientOption = Box<dyn FnOnce(&mut Client) + Send>;

/// Go's `WithHTTPClient` (client.go:37).
pub fn with_http_client(http: reqwest::Client) -> ClientOption {
    Box::new(move |client: &mut Client| client.http = http)
}

/// Go's `WithAuthToken` (client.go:44).
pub fn with_auth_token(token: impl Into<String> + Send + 'static) -> ClientOption {
    Box::new(move |client: &mut Client| client.auth_token = token.into())
}

/// Go's `WithTimeout` (client.go:51). Deviation: Go mutates the shared
/// `httpClient.Timeout` (visible to other holders of that client); Rust sets
/// the client's own field, leaving the supplied `reqwest::Client` untouched.
pub fn with_timeout(timeout: Duration) -> ClientOption {
    Box::new(move |client: &mut Client| client.timeout = timeout)
}

/// Go's `NewClient` (client.go:71): default `http.Client{Timeout: 30s}`.
pub fn new_client(
    base_url: &str,
    options: impl IntoIterator<Item = ClientOption>,
) -> anyhow::Result<Client> {
    let base_url = Url::parse(base_url).map_err(|e| anyhow!("invalid base URL: {e}"))?;
    let mut client = Client {
        base_url,
        http: reqwest::Client::new(),
        auth_token: String::new(),
        timeout: Duration::from_secs(30),
    };
    for option in options {
        option(&mut client);
    }
    Ok(client)
}

impl Client {
    /// Go's `url.URL.String()` assembly for a request URL: scheme, `//`,
    /// userinfo, host, explicit port, escaped path, raw query. Assembled by hand
    /// from url-crate parts because url-crate's own serialization deviates from
    /// Go (it drops explicit default ports and re-normalizes the path); this
    /// mirrors `URL.String()` byte-for-byte for the client's inputs.
    fn request_url(&self, path: &str, query: Option<&str>) -> String {
        let mut out = String::new();
        out.push_str(self.base_url.scheme());
        out.push_str("://");
        if !self.base_url.username().is_empty() {
            out.push_str(self.base_url.username());
            if let Some(password) = self.base_url.password() {
                out.push(':');
                out.push_str(password);
            }
            out.push('@');
        }
        out.push_str(self.base_url.host_str().unwrap_or_default());
        if let Some(port) = self.base_url.port() {
            out.push(':');
            out.push_str(&port.to_string());
        }
        if !path.is_empty() {
            if !path.starts_with('/') {
                // Go's String() inserts "/" before a non-empty path when an
                // authority is present.
                out.push('/');
            }
            out.push_str(path);
        }
        if let Some(query) = query.filter(|q| !q.is_empty()) {
            out.push('?');
            out.push_str(query);
        }
        out
    }

    /// The decoded base path in Go's terms. url-crate normalizes a missing path
    /// to "/" (WHATWG) where Go's `url.Parse` leaves it ""; both give identical
    /// `path.Join` results for this client's non-empty endpoints.
    fn base_path(&self) -> String {
        let path = self.base_url.path();
        if path == "/" {
            String::new()
        } else {
            path.to_string()
        }
    }

    /// Go's `u.Path = path.Join(u.Path, endpoint)` followed by `EscapedPath()`.
    fn assemble_path(&self, endpoint: &str) -> String {
        escape_go_path(&join_path(&self.base_path(), endpoint))
    }

    /// Go's `openSessionEventStream` query rebuild: the base query minus `since`,
    /// re-encoded (keys sorted, values insertion-ordered).
    fn events_query(&self) -> String {
        let Some(raw) = self.base_url.query() else {
            return String::new();
        };
        let pairs: Vec<(String, String)> = go_query_parse(raw)
            .into_iter()
            .filter(|(key, _)| key != "since")
            .collect();
        go_query_encode(&pairs)
    }

    /// Go's `timeoutFor` (client.go:61).
    fn timeout_for(&self, category: &str) -> Duration {
        if category == "metadata" || category == "crud" {
            Duration::from_secs(30)
        } else {
            Duration::from_secs(5 * 60)
        }
    }

    /// Go's `doRequest` (client.go:97): `doRequestWithTimeout(..., "crud")`.
    async fn do_request<B, R>(
        &self,
        ctx: &Context,
        method: reqwest::Method,
        endpoint: &str,
        body: Option<&B>,
        result: Option<&mut R>,
    ) -> anyhow::Result<()>
    where
        B: Serialize,
        R: DeserializeOwned,
    {
        self.do_request_with_timeout(ctx, method, endpoint, body, result, "crud")
            .await
    }

    /// Go's `doRequestWithTimeout` (client.go:102).
    ///
    /// Deviation: Go's `http.Client.Timeout` is a client-wide deadline;
    /// reqwest has no equivalent, so the effective deadline is the earlier of
    /// the configured client timeout and the category timeout, applied
    /// per-request via `.timeout`.
    async fn do_request_with_timeout<B, R>(
        &self,
        ctx: &Context,
        method: reqwest::Method,
        endpoint: &str,
        body: Option<&B>,
        result: Option<&mut R>,
        timeout_category: &str,
    ) -> anyhow::Result<()>
    where
        B: Serialize,
        R: DeserializeOwned,
    {
        let json_body = match body {
            Some(body) => Some(
                serde_json::to_vec(body).map_err(|e| anyhow!("marshaling request body: {e}"))?,
            ),
            None => None,
        };

        // Keep an endpoint's query string out of the path: path.Join would
        // escape the "?" into the path and drop the query.
        let (endpoint_path, endpoint_query) = match endpoint.split_once('?') {
            Some((path, query)) => (path, query),
            None => (endpoint, ""),
        };
        let path = self.assemble_path(endpoint_path);
        let url = self.request_url(&path, Some(endpoint_query));

        let timeout = self.timeout_for(timeout_category).min(self.timeout);
        let mut builder = self.http.request(method, &url).timeout(timeout);
        if json_body.is_some() {
            builder = builder.header("Content-Type", "application/json");
        }
        if !self.auth_token.is_empty() {
            builder = builder.header("Authorization", format!("Bearer {}", self.auth_token));
        }
        if let Some(json_body) = json_body {
            builder = builder.body(json_body);
        }

        let response = tokio::select! {
            biased;
            sent = builder.send() => {
                sent.map_err(|e| anyhow!("performing request: {e}"))?
            }
            _ = ctx.cancelled() => return Err(Error::Cancelled.into()),
        };

        // Read the status before `text()` consumes the response.
        let status = response.status().as_u16();
        let body_text = tokio::select! {
            biased;
            text = response.text() => {
                text.map_err(|e| anyhow!("reading response body: {e}"))?
            }
            _ = ctx.cancelled() => return Err(Error::Cancelled.into()),
        };

        if status >= 400 {
            return Err(http_status_error(status, &body_text));
        }

        if let Some(result) = result {
            *result = serde_json::from_str(&body_text)
                .map_err(|e| anyhow!("unmarshaling response: {e}"))?;
        }

        Ok(())
    }
}

/// Go's exported `Client` API (client.go:165-878). These inherent methods
/// shadow the [`Backend`] trait methods of the same name (the trait impl
/// below delegates to them); the extra methods are the client surface the
/// `remote_runtime` slice consumes. `allow(dead_code)`: Go exports the whole
/// surface, the port consumes it slice by slice — the not-yet-consumed
/// methods stay for parity instead of landing piecemeal.
#[allow(dead_code)]
impl Client {
    /// Go `GetAgents` (client.go:166).
    pub(crate) async fn get_agents(&self, ctx: &Context) -> anyhow::Result<Vec<Agent>> {
        let mut agents = Vec::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            "/api/agents",
            None::<&Value>,
            Some(&mut agents),
        )
        .await?;
        Ok(agents)
    }

    /// Go `GetAgent` (client.go:173).
    pub(crate) async fn get_agent(&self, ctx: &Context, id: &str) -> anyhow::Result<Config> {
        let endpoint = format!("/api/agents/{id}");
        let mut config = Config::default();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut config),
        )
        .await?;
        Ok(config)
    }

    /// Go `CreateAgent` (client.go:180).
    pub(crate) async fn create_agent(
        &self,
        ctx: &Context,
        prompt: &str,
    ) -> anyhow::Result<CreateAgentResponse> {
        let req = CreateAgentRequest {
            prompt: prompt.to_string(),
        };
        let mut resp = CreateAgentResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/agents",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `CreateAgentConfig` (client.go:188).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_agent_config(
        &self,
        ctx: &Context,
        filename: &str,
        model: &str,
        description: &str,
        instruction: &str,
    ) -> anyhow::Result<CreateAgentConfigResponse> {
        let req = CreateAgentConfigRequest {
            filename: filename.to_string(),
            model: model.to_string(),
            description: description.to_string(),
            instruction: instruction.to_string(),
        };
        let mut resp = CreateAgentConfigResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/agents/config",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `EditAgentConfig` (client.go:201).
    pub(crate) async fn edit_agent_config(
        &self,
        ctx: &Context,
        filename: &str,
        config: Config,
    ) -> anyhow::Result<EditAgentConfigResponse> {
        let req = EditAgentConfigRequest {
            agent_config: config,
            filename: filename.to_string(),
        };
        let mut resp = EditAgentConfigResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::PUT,
            "/api/agents/config",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `ImportAgent` (client.go:212).
    pub(crate) async fn import_agent(
        &self,
        ctx: &Context,
        file_path: &str,
    ) -> anyhow::Result<ImportAgentResponse> {
        let req = ImportAgentRequest {
            file_path: file_path.to_string(),
        };
        let mut resp = ImportAgentResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/agents/import",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `ExportAgents` (client.go:220).
    pub(crate) async fn export_agents(
        &self,
        ctx: &Context,
    ) -> anyhow::Result<ExportAgentsResponse> {
        let mut resp = ExportAgentsResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/agents/export",
            None::<&Value>,
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `PullAgent` (client.go:227).
    pub(crate) async fn pull_agent(
        &self,
        ctx: &Context,
        name: &str,
    ) -> anyhow::Result<PullAgentResponse> {
        let req = PullAgentRequest {
            name: name.to_string(),
        };
        let mut resp = PullAgentResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/agents/pull",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `PushAgent` (client.go:235).
    pub(crate) async fn push_agent(
        &self,
        ctx: &Context,
        filepath: &str,
        tag: &str,
    ) -> anyhow::Result<PushAgentResponse> {
        let req = PushAgentRequest {
            filepath: filepath.to_string(),
            tag: tag.to_string(),
        };
        let mut resp = PushAgentResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/agents/push",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `DeleteAgent` (client.go:243).
    pub(crate) async fn delete_agent(
        &self,
        ctx: &Context,
        file_path: &str,
    ) -> anyhow::Result<DeleteAgentResponse> {
        let req = DeleteAgentRequest {
            file_path: file_path.to_string(),
        };
        let mut resp = DeleteAgentResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::DELETE,
            "/api/agents",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `GetSessions` (client.go:251).
    pub(crate) async fn get_sessions(
        &self,
        ctx: &Context,
    ) -> anyhow::Result<Vec<SessionsResponse>> {
        let mut sessions = Vec::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            "/api/sessions",
            None::<&Value>,
            Some(&mut sessions),
        )
        .await?;
        Ok(sessions)
    }

    /// Go `GetActiveSessions` (client.go:260): only sessions attached to the
    /// remote run, never historical store sessions.
    pub(crate) async fn get_active_sessions(
        &self,
        ctx: &Context,
    ) -> anyhow::Result<Vec<SessionsResponse>> {
        let mut sessions = Vec::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            "/api/sessions?active=true",
            None::<&Value>,
            Some(&mut sessions),
        )
        .await?;
        Ok(sessions)
    }

    /// Go `GetSession` (client.go:267).
    pub(crate) async fn get_session(
        &self,
        ctx: &Context,
        id: &str,
    ) -> anyhow::Result<SessionResponse> {
        let endpoint = format!("/api/sessions/{id}");
        // SessionResponse has no `Default`, so decode via an intermediate
        // value (Go unmarshals directly; behavior is equivalent).
        let mut value = Value::Null;
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut value),
        )
        .await?;
        serde_json::from_value(value).map_err(|e| anyhow!("unmarshaling response: {e}"))
    }

    /// Go `CreateSession` (client.go:274).
    pub(crate) async fn create_session(
        &self,
        ctx: &Context,
        sess: &Session,
    ) -> anyhow::Result<Session> {
        // Session has no `Default`, so decode via an intermediate value.
        let mut value = Value::Null;
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/sessions",
            Some(sess),
            Some(&mut value),
        )
        .await?;
        serde_json::from_value(value).map_err(|e| anyhow!("unmarshaling response: {e}"))
    }

    /// Go `ResumeSession` (client.go:281).
    pub(crate) async fn resume_session(
        &self,
        ctx: &Context,
        id: &str,
        confirmation: &str,
        reason: &str,
        tool_name: &str,
    ) -> anyhow::Result<()> {
        let req = ResumeSessionRequest {
            confirmation: confirmation.to_string(),
            reason: reason.to_string(),
            tool_name: tool_name.to_string(),
        };
        let endpoint = format!("/api/sessions/{id}/resume");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `SteerSession` (client.go:287).
    pub(crate) async fn steer_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[Message],
    ) -> anyhow::Result<()> {
        let req = SteerSessionRequest {
            messages: messages.to_vec(),
        };
        let endpoint = format!("/api/sessions/{session_id}/steer");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `FollowUpSession` (client.go:293).
    pub(crate) async fn follow_up_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[Message],
    ) -> anyhow::Result<()> {
        let req = SteerSessionRequest {
            messages: messages.to_vec(),
        };
        let endpoint = format!("/api/sessions/{session_id}/followup");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `DeleteSession` (client.go:299).
    pub(crate) async fn delete_session(&self, ctx: &Context, id: &str) -> anyhow::Result<()> {
        let endpoint = format!("/api/sessions/{id}");
        self.do_request(
            ctx,
            reqwest::Method::DELETE,
            &endpoint,
            None::<&Value>,
            None::<&mut Value>,
        )
        .await
    }

    /// Go `GetDesktopToken` (client.go:304).
    pub(crate) async fn get_desktop_token(
        &self,
        ctx: &Context,
    ) -> anyhow::Result<DesktopTokenResponse> {
        let mut resp = DesktopTokenResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            "/api/desktop/token",
            None::<&Value>,
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }
}

/// Go's anonymous `{available_tools int}` response (client.go:483).
#[derive(Debug, serde::Deserialize)]
struct ToolCountResponse {
    available_tools: usize,
}

/// Go's anonymous `{result string}` response (client.go:728).
#[derive(Debug, serde::Deserialize)]
struct McpPromptResult {
    result: String,
}

/// Go's exported `Client` API, second block (client.go:448+). `allow(dead_code)`:
/// `get_all_sessions` backs `RemoteSessionStore`; the health/ready/batch/queue
/// methods are the not-yet-consumed parity surface (see the first impl block).
#[allow(dead_code)]
impl Client {
    /// Go `GetAllSessions` (client.go:448).
    pub(crate) async fn get_all_sessions(&self, ctx: &Context) -> anyhow::Result<Vec<Session>> {
        let mut sessions = Vec::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            "/api/sessions",
            None::<&Value>,
            Some(&mut sessions),
        )
        .await?;
        Ok(sessions)
    }

    /// Go `DeleteRemoteSession` (client.go:455).
    pub(crate) async fn delete_remote_session(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let endpoint = format!("/api/sessions/{session_id}");
        self.do_request(
            ctx,
            reqwest::Method::DELETE,
            &endpoint,
            None::<&Value>,
            None::<&mut Value>,
        )
        .await
    }

    /// Go `ResumeElicitation` (client.go:459).
    pub(crate) async fn resume_elicitation(
        &self,
        ctx: &Context,
        session_id: &str,
        action: ElicitationAction,
        content: Map<String, Value>,
        elicitation_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let req = ResumeElicitationRequest {
            action: elicitation_action_wire(action).to_string(),
            content: Some(content),
            elicitation_id: elicitation_id.unwrap_or_default().to_string(),
        };
        let endpoint = format!("/api/sessions/{session_id}/elicitation");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `UpdateSessionTitle` (client.go:465): discards the committed state.
    pub(crate) async fn update_session_title(
        &self,
        ctx: &Context,
        session_id: &str,
        title: &str,
    ) -> anyhow::Result<()> {
        self.update_session_title_with_state(ctx, session_id, title)
            .await
            .map(|_| ())
    }

    /// Go `UpdateSessionTitleWithState` (client.go:472).
    pub(crate) async fn update_session_title_with_state(
        &self,
        ctx: &Context,
        session_id: &str,
        title: &str,
    ) -> anyhow::Result<UpdateSessionTitleResponse> {
        let req = UpdateSessionTitleRequest {
            title: title.to_string(),
        };
        let mut resp = UpdateSessionTitleResponse::default();
        let endpoint = format!("/api/sessions/{session_id}/title");
        self.do_request(
            ctx,
            reqwest::Method::PATCH,
            &endpoint,
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `GetAgentToolCount` (client.go:482). Both path segments are
    /// `url.PathEscape`d (the only endpoint that escapes ids).
    pub(crate) async fn get_agent_tool_count(
        &self,
        ctx: &Context,
        agent_filename: &str,
        agent_name: &str,
    ) -> anyhow::Result<usize> {
        let endpoint = format!(
            "/api/agents/{}/{}/tools/count",
            path_escape(agent_filename),
            path_escape(agent_name)
        );
        let mut resp = ToolCountResponse { available_tools: 0 };
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut resp),
        )
        .await?;
        Ok(resp.available_tools)
    }

    /// Go `GetSessionSnapshot` (client.go:496).
    pub(crate) async fn get_session_snapshot(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<SessionSnapshotResponse> {
        let endpoint = format!("/api/sessions/{session_id}/snapshot");
        // SessionSnapshotResponse has no `Default`, so decode via an
        // intermediate value.
        let mut value = Value::Null;
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut value),
        )
        .await?;
        serde_json::from_value(value).map_err(|e| anyhow!("unmarshaling response: {e}"))
    }

    /// Go `GetSessionTools` (client.go:703).
    pub(crate) async fn get_session_tools(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Vec<Tool>> {
        let endpoint = format!("/api/sessions/{session_id}/tools");
        let mut tools = Vec::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut tools),
        )
        .await?;
        Ok(tools)
    }

    /// Go `GetAvailableModels` (client.go:711).
    pub(crate) async fn get_available_models(&self, ctx: &Context) -> anyhow::Result<Vec<String>> {
        let mut models = Vec::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            "/api/models",
            None::<&Value>,
            Some(&mut models),
        )
        .await?;
        Ok(models)
    }

    /// Go `GetSessionMCPPrompts` (client.go:718).
    pub(crate) async fn get_session_mcp_prompts(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Map<String, Value>> {
        let endpoint = format!("/api/sessions/{session_id}/mcp/prompts");
        let mut prompts = Map::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut prompts),
        )
        .await?;
        Ok(prompts)
    }

    /// Go `ExecuteSessionMCPPrompt` (client.go:726). `prompt_name` is raw
    /// (Go `fmt.Sprintf`, no escaping).
    pub(crate) async fn execute_session_mcp_prompt(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt_name: &str,
        args: std::collections::HashMap<String, String>,
    ) -> anyhow::Result<String> {
        let endpoint = format!("/api/sessions/{session_id}/mcp/prompts/{prompt_name}/execute");
        let mut result = McpPromptResult {
            result: String::new(),
        };
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            Some(&args),
            Some(&mut result),
        )
        .await?;
        Ok(result.result)
    }

    /// Go `GetSessionSkills` (client.go:736).
    pub(crate) async fn get_session_skills(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Map<String, Value>> {
        let endpoint = format!("/api/sessions/{session_id}/skills");
        let mut skills = Map::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut skills),
        )
        .await?;
        Ok(skills)
    }

    /// Go `CompactSession` (client.go:744).
    pub(crate) async fn compact_session(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let endpoint = format!("/api/sessions/{session_id}/compact");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            None::<&Value>,
            None::<&mut Value>,
        )
        .await
    }

    /// Go `GetSessionToolsets` (client.go:750).
    pub(crate) async fn get_session_toolsets(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Vec<Map<String, Value>>> {
        let endpoint = format!("/api/sessions/{session_id}/toolsets");
        let mut toolsets = Vec::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut toolsets),
        )
        .await?;
        Ok(toolsets)
    }

    /// Go `RestartSessionToolset` (client.go:758).
    pub(crate) async fn restart_session_toolset(
        &self,
        ctx: &Context,
        session_id: &str,
        toolset_name: &str,
    ) -> anyhow::Result<()> {
        let endpoint = format!("/api/sessions/{session_id}/toolsets/{toolset_name}/restart");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            None::<&Value>,
            None::<&mut Value>,
        )
        .await
    }

    /// Go `PauseSession` (client.go:764).
    pub(crate) async fn pause_session(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let endpoint = format!("/api/sessions/{session_id}/pause");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            None::<&Value>,
            None::<&mut Value>,
        )
        .await
    }

    /// Go `GetSessionSnapshots` (client.go:770).
    pub(crate) async fn get_session_snapshots(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Vec<Map<String, Value>>> {
        let endpoint = format!("/api/sessions/{session_id}/snapshots");
        let mut snapshots = Vec::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut snapshots),
        )
        .await?;
        Ok(snapshots)
    }

    /// Go `UndoSession` (client.go:778).
    pub(crate) async fn undo_session(&self, ctx: &Context, session_id: &str) -> anyhow::Result<()> {
        let endpoint = format!("/api/sessions/{session_id}/undo");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            None::<&Value>,
            None::<&mut Value>,
        )
        .await
    }

    /// Go `ResetSession` (client.go:784).
    pub(crate) async fn reset_session(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let endpoint = format!("/api/sessions/{session_id}/reset");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            None::<&Value>,
            None::<&mut Value>,
        )
        .await
    }

    /// Go `AddMessage` (client.go:790).
    pub(crate) async fn add_message(
        &self,
        ctx: &Context,
        session_id: &str,
        msg: &SessionMessage,
    ) -> anyhow::Result<()> {
        let req = AddMessageRequest {
            message: Some(msg.clone()),
        };
        let endpoint = format!("/api/sessions/{session_id}/messages");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `UpdateMessage` (client.go:797).
    pub(crate) async fn update_message(
        &self,
        ctx: &Context,
        session_id: &str,
        msg_id: &str,
        msg: &SessionMessage,
    ) -> anyhow::Result<()> {
        let req = UpdateMessageRequest {
            message: Some(msg.clone()),
        };
        let endpoint = format!("/api/sessions/{session_id}/messages/{msg_id}");
        self.do_request(
            ctx,
            reqwest::Method::PATCH,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `AddSummary` (client.go:804). `tokens` mirrors `first_kept_entry`
    /// under its legacy wire name.
    pub(crate) async fn add_summary(
        &self,
        ctx: &Context,
        session_id: &str,
        item: Item,
    ) -> anyhow::Result<()> {
        let req = AddSummaryRequest {
            summary: item.summary,
            tokens: item.first_kept_entry as i64,
            first_kept_entry: item.first_kept_entry as i64,
            cost: item.cost,
            model: item.model,
            usage: item.usage,
            ..Default::default()
        };
        let endpoint = format!("/api/sessions/{session_id}/summaries");
        self.do_request(
            ctx,
            reqwest::Method::POST,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `UpdateSessionTokens` (client.go:820).
    pub(crate) async fn update_session_tokens(
        &self,
        ctx: &Context,
        session_id: &str,
        input_tokens: i64,
        output_tokens: i64,
        cost: f64,
    ) -> anyhow::Result<()> {
        let req = UpdateSessionTokensRequest {
            input_tokens,
            output_tokens,
            cost,
        };
        let endpoint = format!("/api/sessions/{session_id}/tokens");
        self.do_request(
            ctx,
            reqwest::Method::PATCH,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `SetSessionStarred` (client.go:827).
    pub(crate) async fn set_session_starred(
        &self,
        ctx: &Context,
        session_id: &str,
        starred: bool,
    ) -> anyhow::Result<()> {
        let req = SetSessionStarredRequest { starred };
        let endpoint = format!("/api/sessions/{session_id}/starred");
        self.do_request(
            ctx,
            reqwest::Method::PATCH,
            &endpoint,
            Some(&req),
            None::<&mut Value>,
        )
        .await
    }

    /// Go `Health` (client.go:834): discards the response body.
    pub(crate) async fn health(&self, ctx: &Context) -> anyhow::Result<()> {
        let mut resp = HealthResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            "/health",
            None::<&Value>,
            Some(&mut resp),
        )
        .await?;
        Ok(())
    }

    /// Go `Ready` (client.go:840).
    pub(crate) async fn ready(&self, ctx: &Context) -> anyhow::Result<ReadyResponse> {
        let mut resp = ReadyResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            "/ready",
            None::<&Value>,
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `GetSessionRecoveryData` (client.go:849).
    pub(crate) async fn get_session_recovery_data(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Map<String, Value>> {
        let endpoint = format!("/api/sessions/{session_id}/recovery");
        let mut data = Map::new();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut data),
        )
        .await?;
        Ok(data)
    }

    /// Go `BatchDeleteSessions` (client.go:857).
    pub(crate) async fn batch_delete_sessions(
        &self,
        ctx: &Context,
        session_ids: &[String],
    ) -> anyhow::Result<Map<String, Value>> {
        let req = BatchDeleteSessionsRequest {
            session_ids: session_ids.to_vec(),
        };
        let mut resp = Map::new();
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/sessions/batch/delete",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `BatchExportSessions` (client.go:865).
    pub(crate) async fn batch_export_sessions(
        &self,
        ctx: &Context,
        session_ids: &[String],
        format: &str,
    ) -> anyhow::Result<Map<String, Value>> {
        let req = BatchExportSessionsRequest {
            session_ids: session_ids.to_vec(),
            format: format.to_string(),
        };
        let mut resp = Map::new();
        self.do_request(
            ctx,
            reqwest::Method::POST,
            "/api/sessions/batch/export",
            Some(&req),
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }

    /// Go `GetSessionQueueStatus` (client.go:873).
    pub(crate) async fn get_session_queue_status(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<QueueDepthResponse> {
        let endpoint = format!("/api/sessions/{session_id}/queue");
        let mut resp = QueueDepthResponse::default();
        self.do_request(
            ctx,
            reqwest::Method::GET,
            &endpoint,
            None::<&Value>,
            Some(&mut resp),
        )
        .await?;
        Ok(resp)
    }
}

/// Outcome of processing one run-agent SSE line.
enum RunAgentLine {
    Continue,
    Stop,
}

/// Outcome of processing one session-event SSE line.
enum SessionEventLine {
    Continue,
    Terminal,
}

impl Client {
    /// Go `RunAgent` (client.go:315).
    pub(crate) async fn run_agent(
        &self,
        ctx: &Context,
        session_id: &str,
        agent: &str,
        messages: &[Message],
        model: &str,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        self.run_agent_with_agent_name(ctx, session_id, agent, "", messages, model)
            .await
    }

    /// Go `RunAgentWithAgentName` / `runAgentWithAgentName` (client.go:322):
    /// POSTs the run, then tails the SSE stream in a task. EOF without a root
    /// StreamStopped is reported as incomplete; a run is never resubmitted.
    pub(crate) async fn run_agent_with_agent_name(
        &self,
        ctx: &Context,
        session_id: &str,
        agent: &str,
        agent_name: &str,
        messages: &[Message],
        model: &str,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        let mut endpoint = format!("/api/sessions/{session_id}/agent/{agent}");
        if !agent_name.is_empty() {
            endpoint.push('/');
            endpoint.push_str(agent_name);
        }

        let json_body = serde_json::to_vec(&RunAgentRequest {
            messages: messages.to_vec(),
            model: model.to_string(),
        })
        .map_err(|e| anyhow!("marshaling messages: {e}"))?;

        let path = self.assemble_path(&endpoint);
        // The base query survives (Go copies the URL and only rewrites the
        // path).
        let url = self.request_url(&path, self.base_url.query());

        let mut builder = self
            .http
            .request(reqwest::Method::POST, &url)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header("Cache-Control", "no-cache")
            .body(json_body);
        if !self.auth_token.is_empty() {
            builder = builder.header("Authorization", format!("Bearer {}", self.auth_token));
        }

        // Streaming: no timeout (Go's streamingHTTPClient zeroes Timeout).
        let response = tokio::select! {
            biased;
            sent = builder.send() => sent.map_err(|e| anyhow!("performing request: {e}"))?,
            _ = ctx.cancelled() => return Err(Error::Cancelled.into()),
        };

        let status = response.status().as_u16();
        if status >= 400 {
            let body = response
                .text()
                .await
                .map_err(|e| anyhow!("reading error response body: {e}"))?;
            return Err(http_status_error(status, &body));
        }

        let (tx, rx) = mpsc::channel(DEFAULT_EVENT_CHANNEL_CAPACITY);
        let task_ctx = ctx.clone();
        let session_id = session_id.to_string();
        tokio::spawn(async move {
            read_run_agent_stream(&task_ctx, response, tx, &session_id).await;
        });
        Ok(rx)
    }

    /// Go `StreamSessionEvents` (client.go:508).
    pub(crate) async fn stream_session_events(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        self.stream_session_events_inner(ctx, session_id, None)
            .await
    }

    /// Go `StreamSessionEventsSince` (client.go:514).
    pub(crate) async fn stream_session_events_since(
        &self,
        ctx: &Context,
        session_id: &str,
        since: u64,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        self.stream_session_events_inner(ctx, session_id, Some(since))
            .await
    }

    /// Go `openSessionEventStream` (client.go:558): GET `/events` with the
    /// base query minus `since`, re-encoded. A >=400 status is returned as a
    /// [`SessionEventHttpError`] so the reconnect loop can classify it.
    async fn open_session_event_stream(
        &self,
        ctx: &Context,
        session_id: &str,
        since: Option<u64>,
    ) -> anyhow::Result<reqwest::Response> {
        let endpoint = format!("/api/sessions/{session_id}/events");
        let path = self.assemble_path(&endpoint);
        // The explicit cursor must win over a query inherited from the base
        // URL.
        let query = self.events_query();
        let url = self.request_url(&path, Some(&query));

        let mut builder = self
            .http
            .request(reqwest::Method::GET, &url)
            .header("Accept", "text/event-stream")
            .header("Cache-Control", "no-cache");
        if let Some(since) = since {
            builder = builder.header("Last-Event-ID", since.to_string());
        }
        if !self.auth_token.is_empty() {
            builder = builder.header("Authorization", format!("Bearer {}", self.auth_token));
        }

        let response = tokio::select! {
            biased;
            sent = builder.send() => sent.map_err(|e| anyhow!("performing request: {e}"))?,
            _ = ctx.cancelled() => return Err(Error::Cancelled.into()),
        };

        let status = response.status().as_u16();
        if status >= 400 {
            let body = response
                .text()
                .await
                .map_err(|e| anyhow!("reading error response body: {e}"))?;
            return Err(SessionEventHttpError { status, body }.into());
        }
        Ok(response)
    }

    /// Go `streamSessionEvents` (client.go:592): open the stream, then run a
    /// reconnect loop in a task. Sequenced streams reconnect after transport
    /// drops; a gap or a 4xx (except 429) is terminal.
    async fn stream_session_events_inner(
        &self,
        ctx: &Context,
        session_id: &str,
        since: Option<u64>,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        let response = self
            .open_session_event_stream(ctx, session_id, since)
            .await?;
        let (tx, rx) = mpsc::channel(DEFAULT_EVENT_CHANNEL_CAPACITY);
        let task_ctx = ctx.clone();
        let this = self.clone();
        let session_id = session_id.to_string();
        tokio::spawn(async move {
            let mut since = since;
            let mut response = response;
            let mut delay = RETRY_BASE_DELAY;
            loop {
                // Go: defer resp.Body.Close() inside readSessionEventStream —
                // the response is taken by value and dropped there.
                let (terminal, read_err) =
                    read_session_event_stream(&task_ctx, response, &tx, &mut since).await;
                if terminal || task_ctx.is_cancelled() {
                    return;
                }
                if let Some(err) = &read_err {
                    if err.is::<LineTooLong>() {
                        let _ = send_event(
                            &task_ctx,
                            &tx,
                            error_event(format!("reading event stream: {err}")),
                        )
                        .await;
                        return;
                    }
                }
                // Replaying without a cursor can duplicate answers on older
                // servers.
                if since.is_none() {
                    if let Some(err) = read_err {
                        let _ = send_event(
                            &task_ctx,
                            &tx,
                            error_event(format!("reading event stream: {err}")),
                        )
                        .await;
                    }
                    return;
                }
                loop {
                    if !wait_event_stream_retry(&task_ctx, delay).await {
                        return;
                    }
                    match this
                        .open_session_event_stream(&task_ctx, &session_id, since)
                        .await
                    {
                        Ok(next) => {
                            response = next;
                            break;
                        }
                        Err(err) => {
                            // Go: errors.As(err, &httpErr) — a 4xx (except
                            // 429) is terminal.
                            if let Some(http_err) = err.downcast_ref::<SessionEventHttpError>() {
                                if http_err.status >= 400
                                    && http_err.status < 500
                                    && http_err.status != 429
                                {
                                    let _ = send_event(
                                        &task_ctx,
                                        &tx,
                                        error_event(format!(
                                            "reconnecting session event stream: {err}"
                                        )),
                                    )
                                    .await;
                                    return;
                                }
                            }
                            delay = std::cmp::min(delay * 2, RETRY_MAX_DELAY);
                        }
                    }
                }
            }
        });
        Ok(rx)
    }
}

/// Go's run-agent goroutine (client.go:374-442): scan the SSE stream, decode
/// events, track root StreamStopped / Error, and surface an incomplete-stream
/// error at EOF.
async fn read_run_agent_stream(
    ctx: &Context,
    mut response: reqwest::Response,
    tx: mpsc::Sender<Event>,
    session_id: &str,
) {
    // Go: defer close(eventChan) + defer resp.Body.Close() — dropping the
    // response closes the body, dropping tx closes the channel.
    let mut reader = SseLineReader::new();
    let mut saw_root_stop = false;
    let mut saw_error = false;
    let mut stream_error: Option<anyhow::Error> = None;

    'read: loop {
        let chunk = tokio::select! {
            biased;
            chunk = response.chunk() => chunk,
            // Cancellation: Go's scanner fails with a ctx error and
            // `ctx.Err() != nil` suppresses the error event. End silently.
            _ = ctx.cancelled() => return,
        };
        // reqwest: Ok(Some(bytes)) = data, Ok(None) = EOF, Err = transport.
        match chunk {
            Ok(Some(bytes)) => {
                for line in reader.feed(&bytes) {
                    match process_run_agent_line(
                        ctx,
                        &tx,
                        &mut saw_root_stop,
                        &mut saw_error,
                        &line,
                        session_id,
                    )
                    .await
                    {
                        RunAgentLine::Continue => {}
                        RunAgentLine::Stop => break 'read,
                    }
                }
                if reader.errored() {
                    stream_error = Some(LineTooLong.into());
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                stream_error = Some(e.into());
                break;
            }
        }
    }

    if stream_error.is_none() {
        // EOF: process the trailing unterminated line (Go's scanner yields it).
        for line in reader.finish() {
            match process_run_agent_line(
                ctx,
                &tx,
                &mut saw_root_stop,
                &mut saw_error,
                &line,
                session_id,
            )
            .await
            {
                RunAgentLine::Continue => {}
                RunAgentLine::Stop => return,
            }
        }
    }

    if let Some(err) = stream_error {
        if !ctx.is_cancelled() {
            let _ = send_event(
                ctx,
                &tx,
                error_event(format!("reading event stream: {err}")),
            )
            .await;
        }
        return;
    }
    if !ctx.is_cancelled() && !saw_root_stop && !saw_error {
        let _ = send_event(ctx, &tx, error_event(INCOMPLETE_STREAM_ERROR)).await;
    }
}

/// Process one run-agent SSE line. Mirrors client.go:384-427.
async fn process_run_agent_line(
    ctx: &Context,
    tx: &mpsc::Sender<Event>,
    saw_root_stop: &mut bool,
    saw_error: &mut bool,
    line: &[u8],
    session_id: &str,
) -> RunAgentLine {
    // Go: skip empty lines and ':'-leading lines (SSE comments / pings).
    if line.is_empty() || line[0] == b':' {
        return RunAgentLine::Continue;
    }
    // Go: CutPrefix "data: " (with the space).
    let Some(after) = line.strip_prefix(b"data: ") else {
        return RunAgentLine::Continue;
    };
    tracing::debug!(event = %String::from_utf8_lossy(after), "remote agent event");

    // Go: two-step decode (base type lookup, then full unmarshal); both
    // failures surface the same "decoding remote agent event" error.
    let decoded = match serde_json::from_slice::<Value>(after) {
        Ok(v) => decode_sse_event(&v),
        Err(e) => Err(anyhow!(e)),
    };
    let event = match decoded {
        Ok(None) => return RunAgentLine::Continue, // unregistered / empty type
        Ok(Some(event)) => event,
        Err(e) => {
            let _ = send_event(
                ctx,
                tx,
                error_event(format!("decoding remote agent event: {e}")),
            )
            .await;
            return RunAgentLine::Stop;
        }
    };

    match &event {
        Event::StreamStopped {
            session_id: ev_sid, ..
        } => {
            *saw_root_stop = *saw_root_stop || ev_sid.is_empty() || ev_sid == session_id;
        }
        Event::Error { .. } => *saw_error = true,
        _ => {}
    }
    if !send_event(ctx, tx, event).await {
        return RunAgentLine::Stop;
    }
    RunAgentLine::Continue
}

/// Go's `readSessionEventStream` (client.go:637): reads SSE lines, updates
/// `since` as events are delivered, and returns `(terminal, read_error)`. The
/// response is taken by value — dropping it closes the body (Go's
/// `defer resp.Body.Close()`).
async fn read_session_event_stream(
    ctx: &Context,
    mut response: reqwest::Response,
    tx: &mpsc::Sender<Event>,
    since: &mut Option<u64>,
) -> (bool, Option<anyhow::Error>) {
    let mut reader = SseLineReader::new();
    let mut id: Option<u64> = None;
    let mut saw_data = false;
    let mut stream_error: Option<anyhow::Error> = None;

    loop {
        let chunk = tokio::select! {
            biased;
            chunk = response.chunk() => chunk,
            // Cancellation: Go's body read fails with a ctx error →
            // (false, err); the caller sees ctx cancelled and returns.
            _ = ctx.cancelled() => return (false, Some(Error::Cancelled.into())),
        };
        // reqwest: Ok(Some(bytes)) = data, Ok(None) = EOF, Err = transport.
        match chunk {
            Ok(Some(bytes)) => {
                for line in reader.feed(&bytes) {
                    match process_session_event_line(ctx, tx, &mut id, &mut saw_data, since, &line)
                        .await
                    {
                        SessionEventLine::Continue => {}
                        SessionEventLine::Terminal => return (true, None),
                    }
                }
                if reader.errored() {
                    stream_error = Some(LineTooLong.into());
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                stream_error = Some(e.into());
                break;
            }
        }
    }

    if stream_error.is_none() {
        // EOF: process the trailing unterminated line.
        for line in reader.finish() {
            match process_session_event_line(ctx, tx, &mut id, &mut saw_data, since, &line).await {
                SessionEventLine::Continue => {}
                SessionEventLine::Terminal => return (true, None),
            }
        }
    }

    if since.is_none() && !saw_data {
        // No event was delivered, so resuming from zero cannot duplicate it.
        *since = Some(0);
    }
    (false, stream_error)
}

/// Process one session-event SSE line. Mirrors client.go:643-694.
async fn process_session_event_line(
    ctx: &Context,
    tx: &mpsc::Sender<Event>,
    id: &mut Option<u64>,
    saw_data: &mut bool,
    since: &mut Option<u64>,
    line: &[u8],
) -> SessionEventLine {
    let line = String::from_utf8_lossy(line); // Go's scanner.Text()
                                              // Go: CutPrefix "id:"
    if let Some(raw) = line.strip_prefix("id:") {
        match raw.trim().parse::<u64>() {
            Ok(seq) => *id = Some(seq),
            Err(_) => {
                let _ = send_event(
                    ctx,
                    tx,
                    error_event("invalid session event cursor; reload the session snapshot"),
                )
                .await;
                return SessionEventLine::Terminal;
            }
        }
        return SessionEventLine::Continue;
    }
    // Go: CutPrefix "data:" (no space)
    let Some(data) = line.strip_prefix("data:") else {
        return SessionEventLine::Continue;
    };
    *saw_data = true;
    // Go: json.Unmarshal(data, &base{Type string}); JSON null is a no-op.
    let payload: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(e) => {
            let _ = send_event(ctx, tx, error_event(format!("decoding session event: {e}"))).await;
            return SessionEventLine::Terminal;
        }
    };
    let kind: String = match &payload {
        Value::Object(obj) => match obj.get("type") {
            None | Some(Value::Null) => String::new(),
            Some(v) => match v.as_str() {
                Some(s) => s.to_string(),
                None => {
                    let _ = send_event(
                        ctx,
                        tx,
                        error_event("decoding session event: invalid type: expected a string"),
                    )
                    .await;
                    return SessionEventLine::Terminal;
                }
            },
        },
        Value::Null => String::new(),
        _ => {
            let _ = send_event(
                ctx,
                tx,
                error_event("decoding session event: invalid type: expected an object"),
            )
            .await;
            return SessionEventLine::Terminal;
        }
    };
    if kind == "gap" {
        let _ = send_event(ctx, tx, error_event(SESSION_EVENT_GAP_ERROR)).await;
        return SessionEventLine::Terminal;
    }
    if kind == "session_exited" {
        return SessionEventLine::Terminal;
    }
    if id.is_none() && since.is_some() {
        let _ = send_event(
            ctx,
            tx,
            error_event("session event stream has no cursor; cannot safely resume"),
        )
        .await;
        return SessionEventLine::Terminal;
    }
    if let (Some(id_val), Some(since_val)) = (*id, *since) {
        if id_val <= since_val {
            *id = None;
            return SessionEventLine::Continue;
        }
    }
    // Go: NewEvent lookup; an unknown type skips the send but advances the
    // cursor too.
    match decode_sse_event(&payload) {
        Ok(Some(event)) => {
            if !send_event(ctx, tx, event).await {
                return SessionEventLine::Terminal;
            }
        }
        Ok(None) => {}
        Err(e) => {
            let _ = send_event(ctx, tx, error_event(format!("decoding session event: {e}"))).await;
            return SessionEventLine::Terminal;
        }
    }
    if let Some(id_val) = *id {
        *since = Some(id_val);
        *id = None;
    }
    SessionEventLine::Continue
}

/// Go's `var _ Backend = (*Client)(nil)`: the HTTP client implements the
/// [`Backend`] surface. Each method delegates to the identically named
/// inherent method — inherent methods shadow trait methods in method
/// resolution, so there is no recursion.
#[async_trait]
impl Backend for Client {
    fn elicitation_meta(&self, elicitation_id: &str) -> Option<ElicitationMeta> {
        take_elicitation_meta(elicitation_id)
    }

    async fn get_agent(&self, ctx: &Context, id: &str) -> anyhow::Result<Config> {
        self.get_agent(ctx, id).await
    }

    async fn create_session(&self, ctx: &Context, sess: &Session) -> anyhow::Result<Session> {
        self.create_session(ctx, sess).await
    }

    async fn resume_session(
        &self,
        ctx: &Context,
        id: &str,
        confirmation: &str,
        reason: &str,
        tool_name: &str,
    ) -> anyhow::Result<()> {
        self.resume_session(ctx, id, confirmation, reason, tool_name)
            .await
    }

    async fn resume_elicitation(
        &self,
        ctx: &Context,
        session_id: &str,
        action: ElicitationAction,
        content: Map<String, Value>,
        elicitation_id: Option<&str>,
    ) -> anyhow::Result<()> {
        self.resume_elicitation(ctx, session_id, action, content, elicitation_id)
            .await
    }

    async fn run_agent(
        &self,
        ctx: &Context,
        session_id: &str,
        agent: &str,
        messages: &[Message],
        model: &str,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        self.run_agent(ctx, session_id, agent, messages, model)
            .await
    }

    async fn run_agent_with_agent_name(
        &self,
        ctx: &Context,
        session_id: &str,
        agent: &str,
        agent_name: &str,
        messages: &[Message],
        model: &str,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        self.run_agent_with_agent_name(ctx, session_id, agent, agent_name, messages, model)
            .await
    }

    async fn steer_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[Message],
    ) -> anyhow::Result<()> {
        self.steer_session(ctx, session_id, messages).await
    }

    async fn follow_up_session(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[Message],
    ) -> anyhow::Result<()> {
        self.follow_up_session(ctx, session_id, messages).await
    }

    async fn update_session_title(
        &self,
        ctx: &Context,
        session_id: &str,
        title: &str,
    ) -> anyhow::Result<()> {
        self.update_session_title(ctx, session_id, title).await
    }

    async fn get_agent_tool_count(
        &self,
        ctx: &Context,
        agent_filename: &str,
        agent_name: &str,
    ) -> anyhow::Result<usize> {
        self.get_agent_tool_count(ctx, agent_filename, agent_name)
            .await
    }

    async fn stream_session_events(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        self.stream_session_events(ctx, session_id).await
    }

    async fn get_all_sessions(&self, ctx: &Context) -> anyhow::Result<Vec<Session>> {
        self.get_all_sessions(ctx).await
    }

    async fn delete_remote_session(&self, ctx: &Context, session_id: &str) -> anyhow::Result<()> {
        self.delete_remote_session(ctx, session_id).await
    }

    async fn get_session_tools(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Vec<Tool>> {
        self.get_session_tools(ctx, session_id).await
    }

    async fn get_available_models(&self, ctx: &Context) -> anyhow::Result<Vec<String>> {
        self.get_available_models(ctx).await
    }

    async fn get_session_mcp_prompts(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Map<String, Value>> {
        self.get_session_mcp_prompts(ctx, session_id).await
    }

    async fn execute_session_mcp_prompt(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt_name: &str,
        args: std::collections::HashMap<String, String>,
    ) -> anyhow::Result<String> {
        self.execute_session_mcp_prompt(ctx, session_id, prompt_name, args)
            .await
    }

    async fn get_session_skills(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Map<String, Value>> {
        self.get_session_skills(ctx, session_id).await
    }

    async fn compact_session(&self, ctx: &Context, session_id: &str) -> anyhow::Result<()> {
        self.compact_session(ctx, session_id).await
    }

    async fn get_session_toolsets(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Vec<Map<String, Value>>> {
        self.get_session_toolsets(ctx, session_id).await
    }

    async fn restart_session_toolset(
        &self,
        ctx: &Context,
        session_id: &str,
        toolset_name: &str,
    ) -> anyhow::Result<()> {
        self.restart_session_toolset(ctx, session_id, toolset_name)
            .await
    }

    async fn pause_session(&self, ctx: &Context, session_id: &str) -> anyhow::Result<()> {
        self.pause_session(ctx, session_id).await
    }

    async fn get_session_snapshots(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<Vec<Map<String, Value>>> {
        self.get_session_snapshots(ctx, session_id).await
    }

    async fn undo_session(&self, ctx: &Context, session_id: &str) -> anyhow::Result<()> {
        self.undo_session(ctx, session_id).await
    }

    async fn reset_session(&self, ctx: &Context, session_id: &str) -> anyhow::Result<()> {
        self.reset_session(ctx, session_id).await
    }

    async fn add_message(
        &self,
        ctx: &Context,
        session_id: &str,
        msg: &SessionMessage,
    ) -> anyhow::Result<()> {
        self.add_message(ctx, session_id, msg).await
    }

    async fn update_message(
        &self,
        ctx: &Context,
        session_id: &str,
        msg_id: &str,
        msg: &SessionMessage,
    ) -> anyhow::Result<()> {
        self.update_message(ctx, session_id, msg_id, msg).await
    }

    async fn add_summary(&self, ctx: &Context, session_id: &str, item: Item) -> anyhow::Result<()> {
        self.add_summary(ctx, session_id, item).await
    }

    async fn update_session_tokens(
        &self,
        ctx: &Context,
        session_id: &str,
        input_tokens: i64,
        output_tokens: i64,
        cost: f64,
    ) -> anyhow::Result<()> {
        self.update_session_tokens(ctx, session_id, input_tokens, output_tokens, cost)
            .await
    }

    async fn set_session_starred(
        &self,
        ctx: &Context,
        session_id: &str,
        starred: bool,
    ) -> anyhow::Result<()> {
        self.set_session_starred(ctx, session_id, starred).await
    }

    // Inherent methods shadow trait methods on the concrete type, so these
    // delegate to the `pub(crate)` inherent implementations without
    // recursing (same pattern as every method above).
    async fn get_session_snapshot(
        &self,
        ctx: &Context,
        session_id: &str,
    ) -> anyhow::Result<SessionSnapshotResponse> {
        self.get_session_snapshot(ctx, session_id).await
    }

    async fn stream_session_events_since(
        &self,
        ctx: &Context,
        session_id: &str,
        since: u64,
    ) -> anyhow::Result<mpsc::Receiver<Event>> {
        self.stream_session_events_since(ctx, session_id, since)
            .await
    }

    async fn update_session_title_with_state(
        &self,
        ctx: &Context,
        session_id: &str,
        title: &str,
    ) -> anyhow::Result<UpdateSessionTitleResponse> {
        self.update_session_title_with_state(ctx, session_id, title)
            .await
    }
}

#[cfg(test)]
mod tests;
