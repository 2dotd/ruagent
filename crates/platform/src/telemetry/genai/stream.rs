//! Port of `pkg/telemetry/genai/stream.go`: a completion stream that feeds
//! its chat span (chunks, response model and ID, finish reasons, usage,
//! optional output content) and ends it.
//!
//! Deviation: Rust streams have no `Close`; the span ends when the stream is
//! exhausted, fails, or is dropped. `MessageStream` is type-erased, so Go's
//! `inner.(StreamAttributer)` assertion becomes an explicit attributer passed
//! to [`wrap_stream_with_attributer`].

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};

use futures::Stream;
use ruagent_core::chat::MessageStreamResponse;
use ruagent_core::provider::MessageStream;
use ruagent_core::tools::ToolCall;
use ruagent_core::Result;

use super::content::set_output_messages;
use super::errors::{apply_extra_attribute, StreamKeyValue};
use super::span::ChatSpan;

/// Go `StreamAttributer`: provider-specific span attributes read once the
/// stream completes. Must be safe to call after the stream ended.
pub trait StreamAttributer: Send + Sync {
    fn gen_ai_stream_attributes(&self) -> Vec<StreamKeyValue>;
}

/// Go `WrapStream`.
pub fn wrap_stream(span: Arc<ChatSpan>, inner: MessageStream) -> MessageStream {
    wrap(span, inner, None)
}

/// Go `WrapStream` for an inner stream that implements `StreamAttributer`.
pub fn wrap_stream_with_attributer(
    span: Arc<ChatSpan>,
    inner: MessageStream,
    attributer: Arc<dyn StreamAttributer>,
) -> MessageStream {
    wrap(span, inner, Some(attributer))
}

fn wrap(
    span: Arc<ChatSpan>,
    inner: MessageStream,
    attributer: Option<Arc<dyn StreamAttributer>>,
) -> MessageStream {
    let capture = span.captures_content();
    Box::pin(InstrumentedStream {
        span,
        inner,
        attributer,
        capture,
        ended: false,
        finish_seen: false,
        content: String::new(),
        reasoning: String::new(),
        tools: HashMap::new(),
        order: Vec::new(),
    })
}

struct InstrumentedStream {
    span: Arc<ChatSpan>,
    inner: MessageStream,
    attributer: Option<Arc<dyn StreamAttributer>>,
    capture: bool,
    ended: bool,
    finish_seen: bool,
    content: String,
    reasoning: String,
    tools: HashMap<String, ToolCall>,
    order: Vec<String>,
}

/// Go `hasChunkPayload`.
fn has_chunk_payload(resp: &MessageStreamResponse) -> bool {
    resp.choices.iter().any(|c| {
        let d = &c.delta;
        !d.content.is_empty()
            || !d.reasoning_content.is_empty()
            || !d.thinking_signature.is_empty()
            || !d.tool_calls.is_empty()
            || d.function_call.is_some()
    })
}

impl InstrumentedStream {
    fn observe(&mut self, resp: &MessageStreamResponse) {
        if has_chunk_payload(resp) {
            self.span.mark_chunk();
        }
        self.span.set_response_id(&resp.id);
        self.span.set_response_model(&resp.model);
        for c in &resp.choices {
            if let Some(reason) = &c.finish_reason {
                self.span.add_finish_reason(reason.as_str());
                self.finish_seen = true;
            }
        }
        if let Some(u) = &resp.usage {
            self.span.record_usage(
                u.input_tokens,
                u.output_tokens,
                u.cached_input_tokens,
                u.cache_write_tokens,
                u.reasoning_tokens,
            );
        }
        if self.capture {
            self.buffer(resp);
        }
    }

    /// Go `bufferDeltas`: tool-call deltas without an ID continue the last call.
    fn buffer(&mut self, resp: &MessageStreamResponse) {
        for c in &resp.choices {
            let d = &c.delta;
            self.content.push_str(&d.content);
            self.reasoning.push_str(&d.reasoning_content);
            for tc in &d.tool_calls {
                let id = if tc.id.is_empty() {
                    match self.order.last() {
                        Some(last) => last.clone(),
                        None => continue,
                    }
                } else {
                    tc.id.clone()
                };
                if !self.tools.contains_key(&id) {
                    self.order.push(id.clone());
                }
                let entry = self.tools.entry(id.clone()).or_insert_with(|| ToolCall {
                    id: id.clone(),
                    kind: tc.kind.clone(),
                    ..Default::default()
                });
                if !tc.function.name.is_empty() {
                    entry.function.name = tc.function.name.clone();
                }
                entry.function.arguments.push_str(&tc.function.arguments);
            }
        }
    }

    /// Go `endOnce`.
    fn end_once(&mut self) {
        if self.ended {
            return;
        }
        self.ended = true;
        if let Some(attributer) = &self.attributer {
            for kv in attributer.gen_ai_stream_attributes() {
                apply_extra_attribute(&self.span, kv);
            }
        }
        if self.capture {
            let calls: Vec<ToolCall> = self
                .order
                .iter()
                .filter_map(|id| self.tools.get(id).cloned())
                .collect();
            set_output_messages(&self.span, &self.content, &self.reasoning, &calls);
        }
        self.span.end();
    }
}

impl Stream for InstrumentedStream {
    type Item = Result<MessageStreamResponse>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        let item = match self.inner.as_mut().poll_next(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(item) => item,
        };
        match &item {
            Some(Ok(resp)) => self.observe(resp),
            Some(Err(err)) => {
                // A stream that already finished cleanly is not a failed call.
                if !self.finish_seen {
                    self.span.record_error(err, "");
                }
                self.end_once();
            }
            None => self.end_once(),
        }
        Poll::Ready(item)
    }
}

impl Drop for InstrumentedStream {
    fn drop(&mut self) {
        self.end_once();
    }
}
