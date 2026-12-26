//! Port of the `sseStream` type from `pkg/chatserver/server.go`
//! (docker-agent, read-only).
//!
//! [`SseStream`] writes OpenAI-style `chat.completion.chunk` events to a
//! response. It centralises SSE bookkeeping (headers, JSON encoding,
//! flushing, terminator) so the handler can focus on what to emit.
//!
//! Deviations from Go (see `docs/port/serve-chatserver.md`):
//! - Go writes straight to an `http.ResponseWriter`; a slow client blocks
//!   the handler goroutine (natural backpressure). Axum bodies are streams
//!   of byte chunks over an unbounded `mpsc` channel, so frames never
//!   block the handler. The terminal-write gate hook ([`TerminalGate`])
//!   reproduces Go's test-observable blocking for the lifecycle tests.
//! - The gate runs on frames whose serialized bytes contain
//!   `"finish_reason":` or `"error":` — the same content check Go's
//!   `terminalWriter` test double uses. Content deltas emitted from the
//!   run loop's (synchronous) emit callbacks take an ungated fast path;
//!   a content delta that happens to contain those markers is the only
//!   case where Go would gate and this port would not.

use std::sync::Arc;

use tokio::sync::mpsc;

use crate::chatserver::server::TerminalGate;
use crate::chatserver::types::{
    ChatCompletionStreamChoice, ChatCompletionStreamDelta, ChatCompletionStreamResponse,
    ChatCompletionUsage, ErrorResponse, ToolCallReference,
};

/// Go `sseStream`. Cheap to clone (the inner state is shared); the run
/// loop's emit callbacks clone it so they can push frames synchronously.
#[derive(Clone)]
pub struct SseStream {
    inner: Arc<Inner>,
}

struct Inner {
    id: String,
    model: String,
    created: i64,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    gate: Option<Arc<dyn TerminalGate>>,
}

impl SseStream {
    /// Go `newSSEStream`: stamps the stream with a fresh chat id and sets
    /// up the SSE response. The returned receiver is what the handler turns
    /// into the response body. `gate` is the test-only terminal-write hook
    /// (None in production).
    pub fn new(
        id: impl Into<String>,
        model: impl Into<String>,
        gate: Option<Arc<dyn TerminalGate>>,
    ) -> (Self, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Self {
                inner: Arc::new(Inner {
                    id: id.into(),
                    model: model.into(),
                    created: chrono::Utc::now().timestamp(),
                    tx,
                    gate,
                }),
            },
            rx,
        )
    }

    /// Go `send`: one delta chunk with the given finish reason. Gated when
    /// the serialized frame carries a terminal marker.
    pub async fn send(&self, delta: ChatCompletionStreamDelta, finish_reason: &str) {
        self.write_json(&ChatCompletionStreamResponse {
            id: self.inner.id.clone(),
            object: "chat.completion.chunk",
            created: self.inner.created,
            model: self.inner.model.clone(),
            choices: vec![ChatCompletionStreamChoice {
                index: 0,
                delta,
                finish_reason: finish_reason.to_string(),
            }],
            usage: None,
        })
        .await;
    }

    /// Go `sendUsage`: the trailing usage-only chunk (empty choices).
    pub async fn send_usage(&self, usage: Option<&ChatCompletionUsage>) {
        let Some(usage) = usage else { return };
        self.write_json(&ChatCompletionStreamResponse {
            id: self.inner.id.clone(),
            object: "chat.completion.chunk",
            created: self.inner.created,
            model: self.inner.model.clone(),
            choices: vec![],
            usage: Some(usage.clone()),
        })
        .await;
    }

    /// Go `sendError`: emits an OpenAI-style error envelope as a separate
    /// SSE event alongside the chunked deltas. Real OpenAI streams use this
    /// shape when a run fails mid-flight.
    pub async fn send_error(&self, err: &str) {
        self.write_json(&ErrorResponse::new(err.to_string(), "internal_error"))
            .await;
    }

    /// Go `done`: writes the OpenAI sentinel terminator that ends the
    /// stream.
    pub async fn done(&self) {
        let frame = b"data: [DONE]\n\n".to_vec();
        // [DONE] carries no terminal marker, so it is never gated — but a
        // failed gate on earlier frames must not strand the terminator.
        let _ = self.inner.tx.send(frame);
    }

    /// Synchronous ungated path for content deltas fired from the run
    /// loop's emit callbacks (Go: `stream.send(delta, "")` inside the
    /// onContent closure). A dropped receiver means the client went away;
    /// Go's Fprint error is dropped in the same situation.
    pub fn send_content(&self, content: String) {
        if content.is_empty() {
            return;
        }
        self.send_delta_sync(ChatCompletionStreamDelta {
            content,
            ..Default::default()
        });
    }

    /// Synchronous ungated path for tool-call deltas (Go: the onToolCall
    /// closure sends one chunk carrying the full tool_call entry).
    pub fn send_tool_call(&self, tc: ToolCallReference) {
        self.send_delta_sync(ChatCompletionStreamDelta {
            tool_calls: vec![tc],
            ..Default::default()
        });
    }

    fn send_delta_sync(&self, delta: ChatCompletionStreamDelta) {
        let frame = serde_json::to_vec(&ChatCompletionStreamResponse {
            id: self.inner.id.clone(),
            object: "chat.completion.chunk",
            created: self.inner.created,
            model: self.inner.model.clone(),
            choices: vec![ChatCompletionStreamChoice {
                index: 0,
                delta,
                finish_reason: String::new(),
            }],
            usage: None,
        });
        if let Ok(frame) = frame {
            let _ = self.inner.tx.send(frame);
        }
    }

    async fn write_json(&self, event: &impl serde::Serialize) {
        // Go swallows marshal errors; our event types are infallible.
        let Ok(data) = serde_json::to_vec(event) else {
            return;
        };
        let mut frame = Vec::with_capacity(data.len() + 9);
        frame.extend_from_slice(b"data: ");
        frame.extend_from_slice(&data);
        frame.extend_from_slice(b"\n\n");

        // Go's terminalWriter test double gates any write whose bytes carry
        // a terminal marker; mirror that content check here.
        if let Some(gate) = &self.inner.gate {
            if is_terminal_frame(&frame) && !gate.before_terminal(&frame).await {
                // Go: the Write returned an error and the frame never
                // reached the recorder; later terminal writes fail the
                // same way in error mode.
                return;
            }
        }
        let _ = self.inner.tx.send(frame);
    }
}

/// Go `terminalWriter`'s content check: a write is "terminal" when its
/// bytes contain `"finish_reason":` or `"error":`.
fn is_terminal_frame(frame: &[u8]) -> bool {
    let s = String::from_utf8_lossy(frame);
    s.contains("\"finish_reason\":") || s.contains("\"error\":")
}
