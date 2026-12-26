//! Port of `pkg/board/client.go`: the HTTP client that drives one session's
//! control plane over its unix socket.
//!
//! Deviation from Go: the Go original rides `net/http`; this is a
//! hand-rolled minimal HTTP/1.1 client over `tokio::net::UnixStream`
//! (request head + response head + framing: content-length, chunked, or
//! read-until-close). Only the three endpoints the board uses are
//! supported: GET snapshot, POST followup, GET events (SSE).

use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use ruagent_core::Context;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

/// Event types the board reacts to on the session event stream. Every other
/// runtime event is ignored.
pub const EVENT_STREAM_STARTED: &str = "stream_started";
pub const EVENT_STREAM_STOPPED: &str = "stream_stopped";
pub const EVENT_SESSION_TITLE: &str = "session_title";
pub const EVENT_SESSION_EXITED: &str = "session_exited";
/// eventUserMessage marks a real user prompt entering the session. The
/// runtime emits it only for human-authored turns (sub-agent and skill
/// sub-sessions suppress it), right before the turn's outermost
/// stream_started, which makes it a turn-boundary marker.
pub const EVENT_USER_MESSAGE: &str = "user_message";
/// eventError is emitted when a turn fails (model error, tool failure,
/// hook block…). Unlike stream_stopped it is delivered on the blocking
/// sink and buffered for replay, so it is the reliable failure signal.
pub const EVENT_ERROR: &str = "error";
/// eventRuntimePaused is emitted when the run loop blocks at an iteration
/// boundary because /pause was toggled on. There is no matching resume
/// event: the loop simply starts emitting events again once resumed.
pub const EVENT_RUNTIME_PAUSED: &str = "runtime_paused";
pub const EVENT_GAP: &str = "gap";

/// reasonNormal is the stream_stopped reason for a turn that completed
/// cleanly, as opposed to "error", "canceled", "hook_blocked"...
pub const REASON_NORMAL: &str = "normal";

/// How long StreamEvents tolerates a silent connection once the server has
/// proven it sends heartbeats (": ping" SSE comments, emitted every 15s).
/// Three missed heartbeats means the transport is hung — e.g. the agent's
/// VM was paused — not that the session is quiet, so the stream is aborted
/// and the watcher reconnects. Servers that predate heartbeats never arm
/// the watchdog, keeping long-lived idle streams working.
pub const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

/// The largest SSE line accepted (Go's scanner buffer maximum).
const MAX_LINE_LEN: usize = 4 * 1024 * 1024;

/// event is the subset of a runtime event the board cares about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub title: String,
    /// Reason classifies how a stream ended (stream_stopped only). It is
    /// authoritative for the turn's outcome, unlike mid-turn error events
    /// which a parent agent may have recovered from.
    #[serde(default)]
    pub reason: String,
    /// Seq is the event's position in the session's buffer, parsed from the
    /// SSE "id:" line. It is 0 when the server sent no id. Compared with
    /// [Snapshot::last_event_seq] it tells replayed history from live
    /// events. Set by the stream parser, never from JSON.
    #[serde(skip)]
    pub seq: u64,
}

/// snapshot is the part of GET /snapshot the board uses to (re)build a
/// card's state and find the stream position to resume from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "last_event_seq")]
    pub last_event_seq: u64,
}

/// The slice of the control-plane client the controller needs, as a trait
/// so tests can inject a fake without real sockets.
#[async_trait]
pub trait SessionClient: Send + Sync {
    /// Reads the session's state and the stream position it corresponds to.
    async fn snapshot(&self, ctx: &Context) -> Result<Snapshot>;
    /// Enqueues a message to run after the current turn. A non-empty
    /// idempotency_key makes the call safe to retry.
    async fn followup(&self, ctx: &Context, idempotency_key: &str, message: &str) -> Result<()>;
    /// Tails the session event stream starting after `since` (0 from the
    /// beginning of the buffer). on_event is called for every event;
    /// returning false stops the stream cleanly. It returns Ok(()) on a
    /// clean stop and an error when the connection fails.
    async fn stream_events(
        &self,
        ctx: &Context,
        since: u64,
        on_event: &mut (dyn FnMut(Event) -> bool + Send),
    ) -> Result<()>;
}

/// client drives one session's control plane over its unix socket.
pub struct Client {
    socket: std::path::PathBuf,
    session: String,
}

impl Client {
    /// Returns a client that reaches the control plane over the given unix
    /// socket and targets the given session id.
    pub fn new(socket: impl AsRef<Path>, session: impl Into<String>) -> Self {
        Self {
            socket: socket.as_ref().to_path_buf(),
            session: session.into(),
        }
    }

    fn endpoint(&self, name: &str) -> String {
        format!(
            "/api/sessions/{}/{}",
            path_escape(&self.session),
            name
        )
    }
}

/// Percent-escapes everything outside the unreserved and sub-delim sets,
/// like Go's `url.PathEscape` for a single path segment (session ids are
/// hex in practice, so this is belt-and-braces).
fn path_escape(s: &str) -> String {
    const UNRESERVED: &[char] = &[
        '$', '&', '+', ',', ';', '=', ':', '@', '~', '-', '.', '_', '!', '\'', '(', ')', '*',
    ];
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || UNRESERVED.contains(&c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Runs `fut` racing the context's cancellation, so a dropped connection or
/// a board shutdown never hangs an operation.
async fn or_cancel<T>(ctx: &Context, fut: impl std::future::Future<Output = T> + Send) -> Result<T> {
    tokio::select! {
        r = fut => Ok(r),
        _ = ctx.cancelled() => bail!("context cancelled"),
    }
}

#[async_trait]
impl SessionClient for Client {
    async fn snapshot(&self, ctx: &Context) -> Result<Snapshot> {
        let target = self.endpoint("snapshot");
        let (status, reason, body) =
            or_cancel(ctx, self.request(ctx, "GET", &target, &[("Accept", "application/json")], None)).await??;
        if status != 200 {
            bail!("snapshot: {status} {reason}");
        }
        serde_json::from_slice(&body)
            .map_err(|e| anyhow!(e).context("decode snapshot"))
    }

    async fn followup(&self, ctx: &Context, idempotency_key: &str, message: &str) -> Result<()> {
        let payload = serde_json::json!({ "messages": [{ "content": message }] });
        let body = payload.to_string().into_bytes();
        let mut headers = vec![("Content-Type", "application/json")];
        if !idempotency_key.is_empty() {
            headers.push(("Idempotency-Key", idempotency_key));
        }
        let (status, reason, _resp_body) =
            or_cancel(ctx, self.request(ctx, "POST", &self.endpoint("followup"), &headers, Some(&body))).await??;
        if status != 202 {
            bail!("followup: {status} {reason}");
        }
        Ok(())
    }

    async fn stream_events(
        &self,
        ctx: &Context,
        since: u64,
        on_event: &mut (dyn FnMut(Event) -> bool + Send),
    ) -> Result<()> {
        let mut target = self.endpoint("events");
        if since > 0 {
            target += &format!("?since={since}");
        }

        let mut stream = or_cancel(ctx, UnixStream::connect(&self.socket)).await??;
        // The board's servers close after each response (Go's client sets
        // DisableKeepAlives); read-until-close is the fallback framing.
        or_cancel(
            ctx,
            write_request_head(
                &mut stream,
                "GET",
                &target,
                &[("Accept", "text/event-stream"), ("Connection", "close")],
                None,
            ),
        )
        .await??;
        let mut reader = ResponseReader::new(stream);
        let (status, reason) = reader.read_head().await?;
        if status != 200 {
            bail!("events: {status} {reason}");
        }

        // The idle watchdog is armed by the first heartbeat and re-armed by
        // any subsequent line; when it fires the stream is aborted.
        let mut deadline: Option<tokio::time::Instant> = None;
        let mut idle = false;
        let mut seq = 0u64;
        let mut line = Vec::new();

        loop {
            let more = match deadline {
                Some(d) => tokio::select! {
                    r = reader.read_line(&mut line) => r?,
                    _ = tokio::time::sleep_until(d) => { idle = true; break; }
                    _ = ctx.cancelled() => {
                        // Go's http client surfaces the cancelled request as
                        // the read error; the watcher ignores stream errors,
                        // so a distinct cancellation error is unneeded.
                        return Err(anyhow!(crate::BoardError::StreamClosed));
                    }
                },
                None => tokio::select! {
                    r = reader.read_line(&mut line) => r?,
                    _ = ctx.cancelled() => return Err(anyhow!(crate::BoardError::StreamClosed)),
                },
            };
            if !more {
                break; // clean EOF
            }
            let text = String::from_utf8_lossy(&line).into_owned();
            let text = text.trim_end_matches('\n').trim_end_matches('\r');
            // Re-arm the watchdog on any line once it is armed.
            if deadline.is_some() {
                deadline = Some(tokio::time::Instant::now() + STREAM_IDLE_TIMEOUT);
            }
            if text.starts_with(':') {
                // Heartbeat comment: the server sends them, so silence now
                // means a hung transport. Arm the watchdog on the first one.
                if deadline.is_none() {
                    deadline = Some(tokio::time::Instant::now() + STREAM_IDLE_TIMEOUT);
                }
                continue;
            }
            if let Some(id) = text.strip_prefix("id:") {
                seq = id.trim().parse().unwrap_or(0);
                continue;
            }
            let Some(data) = text.strip_prefix("data:") else {
                continue;
            };
            let Ok(mut ev) = serde_json::from_str::<Event>(data.trim()) else {
                continue;
            };
            ev.seq = seq;
            seq = 0;
            if !on_event(ev) {
                return Ok(());
            }
        }
        if idle {
            return Err(anyhow!(crate::BoardError::StreamIdle));
        }
        Err(anyhow!(crate::BoardError::StreamClosed))
    }
}

impl Client {
    /// Performs one request/response exchange and returns the status,
    /// reason phrase, and (fully read) body.
    async fn request(
        &self,
        ctx: &Context,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<(u16, String, Vec<u8>)> {
        let mut stream = or_cancel(ctx, UnixStream::connect(&self.socket)).await??;
        write_request_head(&mut stream, method, target, headers, body).await?;
        let mut reader = ResponseReader::new(stream);
        let (status, reason) = reader.read_head().await?;
        let body = reader.read_framed_body().await?;
        Ok((status, reason, body))
    }
}

/// Writes the request head (and body) for a hand-rolled HTTP/1.1 request.
async fn write_request_head(
    stream: &mut UnixStream,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<()> {
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: agent\r\n");
    for (k, v) in headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    if let Some(b) = body {
        head.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .await
        .context("write request head")?;
    if let Some(b) = body {
        stream.write_all(b).await.context("write request body")?;
    }
    stream.flush().await.context("flush request")?;
    Ok(())
}

/// Response framing after the head.
enum Framing {
    Length(u64),
    Chunked,
    UntilClose,
}

/// Reads one HTTP response: head first, then the framed body.
struct ResponseReader {
    reader: tokio::io::BufReader<UnixStream>,
    framing: Framing,
    /// Bytes of the current chunk not yet consumed (chunked framing).
    chunk_left: u64,
    /// Framed bytes buffered but not yet handed to the line reader.
    pending: Vec<u8>,
    eof: bool,
}

impl ResponseReader {
    fn new(stream: UnixStream) -> Self {
        Self {
            reader: tokio::io::BufReader::new(stream),
            framing: Framing::UntilClose,
            chunk_left: 0,
            pending: Vec::new(),
            eof: false,
        }
    }

    /// Reads the status line and headers; sets the body framing.
    async fn read_head(&mut self) -> Result<(u16, String)> {
        let mut buf = Vec::new();
        self.reader
            .read_until(b'\n', &mut buf)
            .await
            .context("read status line")?;
        let line = String::from_utf8_lossy(&buf).into_owned();
        let line = line.trim_end_matches('\n').trim_end_matches('\r');
        let mut parts = line.splitn(2, ' ');
        let proto = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("");
        if !proto.starts_with("HTTP/") {
            bail!("malformed status line: {line:?}");
        }
        let mut rest = rest.splitn(2, ' ');
        let status: u16 = rest
            .next()
            .unwrap_or("0")
            .parse()
            .map_err(|_| anyhow!("malformed status code in {line:?}"))?;
        let reason = rest.next().unwrap_or("").to_string();

        let mut content_length: Option<u64> = None;
        let mut chunked = false;
        loop {
            buf.clear();
            if self.reader.read_until(b'\n', &mut buf).await.context("read header")? == 0 {
                break; // EOF before the blank line
            }
            let h = String::from_utf8_lossy(&buf).into_owned();
            let h = h.trim_end_matches('\n').trim_end_matches('\r');
            if h.is_empty() {
                break;
            }
            let Some((k, v)) = h.split_once(':') else {
                continue;
            };
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => content_length = v.parse().ok(),
                "transfer-encoding" if v.eq_ignore_ascii_case("chunked") => chunked = true,
                _ => {}
            }
        }
        self.framing = if chunked {
            Framing::Chunked
        } else if let Some(n) = content_length {
            Framing::Length(n)
        } else {
            Framing::UntilClose
        };
        Ok((status, reason))
    }

    /// Reads the whole framed body (non-streaming responses).
    async fn read_framed_body(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let mut scratch = [0u8; 16 * 1024];
            let n = self.fill(&mut scratch).await?;
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&scratch[..n]);
            if out.len() > 64 * 1024 * 1024 {
                bail!("response body exceeds 64 MiB");
            }
        }
    }

    /// Pulls up to `buf.len()` bytes of framed body into `buf`; 0 means EOF.
    async fn fill(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.eof {
            return Ok(0);
        }
        if !self.pending.is_empty() {
            let n = std::cmp::min(self.pending.len(), buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            return Ok(n);
        }
        match &mut self.framing {
            Framing::Length(left) => {
                if *left == 0 {
                    self.eof = true;
                    return Ok(0);
                }
                let n = self
                    .reader
                    .read(buf)
                    .await
                    .context("read response body")?;
                if n == 0 {
                    self.eof = true;
                    return Ok(0);
                }
                *left -= n as u64;
                Ok(n)
            }
            Framing::Chunked => {
                if self.chunk_left == 0 {
                    // Chunk header line.
                    let mut hdr = Vec::new();
                    let n = self
                        .reader
                        .read_until(b'\n', &mut hdr)
                        .await
                        .context("read chunk header")?;
                    if n == 0 {
                        self.eof = true;
                        return Ok(0);
                    }
                    let hdr = String::from_utf8_lossy(&hdr);
                    let hdr = hdr.trim_end_matches('\n').trim_end_matches('\r');
                    let size_hex = hdr.split(';').next().unwrap_or("0").trim();
                    self.chunk_left = u64::from_str_radix(size_hex, 16).with_context(|| {
                        format!("malformed chunk size {size_hex:?}")
                    })?;
                    if self.chunk_left == 0 {
                        // Last chunk: consume the trailing CRLF and stop.
                        self.eof = true;
                        return Ok(0);
                    }
                }
                let n = std::cmp::min(self.chunk_left as usize, buf.len());
                self.reader.read_exact(&mut buf[..n]).await.context("read chunk")?;
                self.chunk_left -= n as u64;
                if self.chunk_left == 0 {
                    // Chunk trailer CRLF.
                    let mut crlf = [0u8; 2];
                    let _ = self.reader.read_exact(&mut crlf).await;
                }
                Ok(n)
            }
            Framing::UntilClose => {
                let n = self.reader.read(buf).await.context("read response body")?;
                if n == 0 {
                    self.eof = true;
                }
                Ok(n)
            }
        }
    }

    /// Reads one SSE line (newline included) into `line`; false at EOF.
    /// Lines longer than [`MAX_LINE_LEN`] are rejected like Go's scanner.
    async fn read_line(&mut self, line: &mut Vec<u8>) -> Result<bool> {
        line.clear();
        loop {
            // Hand out everything buffered up to the next newline.
            if let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
                line.extend_from_slice(&self.pending[..=pos]);
                self.pending.drain(..=pos);
                if line.len() > MAX_LINE_LEN {
                    bail!("SSE line exceeds {MAX_LINE_LEN} bytes");
                }
                return Ok(true);
            }
            if self.eof && self.pending.is_empty() {
                return Ok(false);
            }
            let mut scratch = vec![0u8; 16 * 1024];
            let n = self.fill(&mut scratch).await?;
            if n == 0 {
                if self.pending.is_empty() {
                    return Ok(false);
                }
                continue;
            }
            self.pending.extend_from_slice(&scratch[..n]);
            if self.pending.len() > MAX_LINE_LEN {
                bail!("SSE line exceeds {MAX_LINE_LEN} bytes");
            }
        }
    }
}

/// Serves one request on a unix socket via `handler`, which receives the
/// connected stream and does the whole exchange itself. Test helper.
#[cfg(test)]
type Handler = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

#[cfg(test)]
fn serve_unix(
    handler: impl FnOnce(UnixStream) -> Handler + Send + 'static,
) -> (std::path::PathBuf, tempfile::TempDir) {
    use tokio::net::UnixListener;
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("cp.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            handler(stream).await;
        }
    });
    (socket, dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BoardError;

    fn ev(ty: &str, seq: u64) -> Event {
        Event {
            ty: ty.into(),
            seq,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn client_unix_socket() {
        let (socket, _dir) = serve_unix(|mut s| {
            Box::pin(async move {
                // Read the request head.
                let mut acc = Vec::new();
                let mut tmp = [0u8; 512];
                loop {
                    let n = s.read(&mut tmp).await.unwrap();
                    assert!(n > 0, "connection closed before request head");
                    acc.extend_from_slice(&tmp[..n]);
                    if acc.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&acc).into_owned();
                assert!(
                    head.starts_with("GET /api/sessions/sess-1/events?since=7 HTTP/1.1"),
                    "{head}"
                );
                assert!(head.contains("Accept: text/event-stream"), "{head}");

                let body = "id: 8\ndata: {\"type\":\"stream_stopped\"}\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                s.write_all(resp.as_bytes()).await.unwrap();
                s.flush().await.unwrap();
                // Dropping the stream closes the connection.
            })
        });

        let ctx = Context::background();
        let mut got: Vec<Event> = Vec::new();
        Client::new(&socket, "sess-1")
            .stream_events(&ctx, 7, &mut |e| {
                got.push(e);
                false
            })
            .await
            .unwrap();
        assert_eq!(got, vec![ev(EVENT_STREAM_STOPPED, 8)]);
    }

    // Heartbeats stay invisible to callbacks and arm the idle watchdog.
    #[tokio::test(start_paused = true)]
    async fn stream_events_idle_watchdog_aborts_silent_stream() {
        let (socket, _dir) = serve_unix(|mut s| {
            Box::pin(async move {
                s.write_all(
                    b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n: ping\n\ndata: {\"type\":\"stream_started\"}\n\n",
                )
                .await
                .unwrap();
                s.flush().await.unwrap();
                // Hold the connection open until the client goes away
                // (Go: `<-r.Context().Done()`). Read to EOF: a single
                // read would immediately return the buffered request
                // head, drop the stream, and hand the client a clean
                // EOF instead of the silence the watchdog must see.
                let mut tmp = [0u8; 64];
                loop {
                    match s.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            })
        });

        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let ctx = Context::background();
        tokio::spawn(async move {
            let mut got: Vec<Event> = Vec::new();
            let r = Client::new(&socket, "sess-1")
                .stream_events(&ctx, 0, &mut |e| {
                    got.push(e);
                    true
                })
                .await;
            let _ = tx.send((r, got));
        });

        // The client task and the server task both progress on real I/O
        // before any timer can fire, so the watchdog is armed at fake t=0
        // and the sleeps below are deterministic.
        tokio::time::sleep(STREAM_IDLE_TIMEOUT - Duration::from_nanos(1)).await;
        // Observe readiness WITHOUT a timer: a `timeout(..)` await would
        // itself advance the clock past the watchdog's deadline and hand
        // back a ready channel, defeating the "not yet" assertion.
        assert!(
            rx.try_recv().is_err(),
            "stream ended before the idle timeout"
        );
        // Advance onto the deadline: the watchdog aborts the silent stream.
        tokio::time::sleep(Duration::from_nanos(1)).await;
        let (r, got) = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("stream did not end at the idle timeout")
            .unwrap();
        assert_eq!(got, vec![ev(EVENT_STREAM_STARTED, 0)]);
        let e = r.unwrap_err();
        assert!(
            matches!(e.downcast_ref::<BoardError>(), Some(BoardError::StreamIdle)),
            "{e:#}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn stream_events_heartbeat_lines_reset_watchdog() {
        let (socket, _dir) = serve_unix(|mut s| {
            Box::pin(async move {
                s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                s.flush().await.unwrap();
                for _ in 0..6 {
                    s.write_all(b": ping\n").await.unwrap();
                    s.flush().await.unwrap();
                    // Simulates the production heartbeat cadence in fake time.
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
                s.write_all(b"data: {\"type\":\"stream_stopped\"}\n\n")
                    .await
                    .unwrap();
                s.flush().await.unwrap();
                let mut tmp = [0u8; 64];
                let _ = s.read(&mut tmp).await;
            })
        });

        let start = tokio::time::Instant::now();
        let ctx = Context::background();
        let mut got: Vec<Event> = Vec::new();
        let err = Client::new(&socket, "sess-1")
            .stream_events(&ctx, 0, &mut |e| {
                got.push(e);
                false
            })
            .await;
        err.unwrap();
        assert_eq!(got, vec![ev(EVENT_STREAM_STOPPED, 0)]);
        assert_eq!(
            Duration::from_secs(90),
            start.elapsed(),
            "the six 15s heartbeats must pace the stream"
        );
    }

    // Older servers without heartbeats never arm the watchdog.
    #[tokio::test(start_paused = true)]
    async fn stream_events_no_heartbeat_no_watchdog() {
        let (socket, _dir) = serve_unix(|mut s| {
            Box::pin(async move {
                s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                s.flush().await.unwrap();
                s.write_all(b"data: {\"type\":\"stream_started\"}\n\n")
                    .await
                    .unwrap();
                s.flush().await.unwrap();
                // Quiet far beyond the watchdog's limit, but nothing armed it.
                tokio::time::sleep(2 * STREAM_IDLE_TIMEOUT).await;
                s.write_all(b"data: {\"type\":\"stream_stopped\"}\n\n")
                    .await
                    .unwrap();
                s.flush().await.unwrap();
                let mut tmp = [0u8; 64];
                let _ = s.read(&mut tmp).await;
            })
        });

        let start = tokio::time::Instant::now();
        let ctx = Context::background();
        let mut got: Vec<Event> = Vec::new();
        let err = Client::new(&socket, "sess-1")
            .stream_events(&ctx, 0, &mut |e| {
                got.push(e);
                got.len() < 2
            })
            .await;
        err.unwrap();
        assert_eq!(
            got,
            vec![ev(EVENT_STREAM_STARTED, 0), ev(EVENT_STREAM_STOPPED, 0)]
        );
        assert_eq!(Duration::from_secs(90), start.elapsed());
    }
}