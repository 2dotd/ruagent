//! Port of `pkg/model/provider/gemini/stream.go`: adapts an Interactions
//! SSE event stream to `chat.MessageStreamResponse`s.
//!
//! Deviations from Go:
//! - The request is sent eagerly by the client and the response body is
//!   wrapped here (same as the anthropic port), so Go's lazy-open/Close race
//!   (`TestStreamAdapter_CloseBeforeRecvNeverSends`) has no Rust counterpart.
//! - [`MessageDelta::thinking_signature`] keeps the raw base64 wire value
//!   instead of Go's decoded `[]byte` (the `input.rs` convention: the default
//!   sentinel is the base64 of "skip_thought_signature_validator").
//! - Function-call arguments from `step.start` are re-serialized with
//!   `serde_json` (insertion order under `preserve_order`); Go's
//!   `json.Marshal(map[string]any)` sorts keys alphabetically. The wire
//!   shapes are identical.

use std::collections::HashMap;

use base64::Engine as _;
use futures::StreamExt;
use ruagent_core::chat::{
    FinishReason, MediaDelta, MessageDelta, MessageStreamChoice, MessageStreamResponse, Usage,
};
use ruagent_core::provider::MessageStream;
use ruagent_core::tools::{FunctionCall, ToolCall};
use ruagent_core::{Error, Result};
use ruagent_support::modelerrors::BoxError;
use serde_json::Value;
use uuid::Uuid;

use crate::provider::oaistream::EventStream;

use super::wrap::{interaction_error, stream_event_error, InteractionError};

/// Go `streamAdapter`: adapts an Interactions event stream to
/// `chat.MessageStream`.
pub struct StreamAdapter {
    events: EventStream,
    model: String,
    track_usage: bool,
    finished: bool,
    turn: Turn,
}

impl StreamAdapter {
    pub fn new(events: EventStream, model: impl Into<String>, track_usage: bool) -> Self {
        Self {
            events,
            model: model.into(),
            track_usage,
            finished: false,
            turn: Turn::new(),
        }
    }

    /// The adapter as a `futures::Stream` of responses (`None` ends it).
    pub fn into_stream(self) -> MessageStream {
        Box::pin(futures::stream::unfold(self, |mut a| async move {
            a.recv().await.map(|r| (r, a))
        }))
    }

    /// Go `Recv`; `None` is `io.EOF`.
    pub async fn recv(&mut self) -> Option<Result<MessageStreamResponse>> {
        if self.finished {
            return None;
        }
        loop {
            let ev = match self.events.next().await {
                None => break,
                Some(Err(e)) => {
                    // Transport errors carry no GeminiApiError; Go's
                    // wrapGeminiError would pass them through unchanged.
                    self.finished = true;
                    return Some(Err(e));
                }
                Some(Ok(ev)) => ev,
            };
            // The SDK's EventStream stops at the `[DONE]` marker.
            if ev.data.starts_with("[DONE]") {
                break;
            }
            let event: Value = match serde_json::from_str(&ev.data) {
                Ok(v) => v,
                Err(e) => {
                    self.finished = true;
                    return Some(Err(Error::Json(e)));
                }
            };
            match self.turn.handle(&event) {
                Err(e) => {
                    self.finished = true;
                    return Some(Err(core_error(e)));
                }
                Ok((_, true)) => return self.finish(),
                Ok((Some(delta), false)) => return Some(Ok(self.response(delta))),
                Ok((None, false)) => {}
            }
        }
        self.finished = true;
        if !self.turn.ended() {
            // Finishing here would run tool calls whose arguments never arrived.
            return Some(Err(stream_unfinished()));
        }
        self.finish()
    }

    /// Go `streamAdapter.finish`.
    fn finish(&mut self) -> Option<Result<MessageStreamResponse>> {
        self.finished = true;
        let (mut delta, reason) = match self.turn.finish() {
            Ok(v) => v,
            Err(e) => return Some(Err(core_error(e))),
        };
        delta.role = "assistant".to_string();
        let mut resp = self.response(delta);
        resp.choices[0].finish_reason = Some(reason);
        if self.track_usage {
            resp.usage = self.turn.final_usage();
        }
        Some(Ok(resp))
    }

    /// Go `streamAdapter.response`.
    fn response(&self, delta: MessageDelta) -> MessageStreamResponse {
        MessageStreamResponse {
            id: self.turn.interaction_id.clone(),
            model: self.model.clone(),
            choices: vec![MessageStreamChoice {
                delta,
                ..Default::default()
            }],
            ..Default::default()
        }
    }
}

/// Go `turn`: accumulates the state of one model turn across stream events
/// and the SDK's automatic continuation hops.
struct Turn {
    interaction_id: String,
    status: String,
    tool_calls: bool,
    /// The error a model output step reported, if any.
    step_error: String,

    /// This hop's function call steps, by step index, into `calls_all`.
    calls_by_index: HashMap<i64, usize>,
    /// Every call ever started (Go's pointer-sharing between `calls` and
    /// `pending` survives `startHop`'s map clear through stable slots).
    calls_all: Vec<FunctionCallState>,
    /// Calls whose arguments were not streamed yet.
    pending: Vec<usize>,

    usage: UsageTracker,
    service_tier: String,
}

/// Go `functionCall`.
struct FunctionCallState {
    id: String,
    /// The provider's own call id from `step.start` (Go `functionCall`
    /// state); the emitted ToolCall carries a clone, and the tests assert
    /// the retained state mirrors the wire value.
    #[allow(dead_code)]
    provider_id: String,
    /// The full argument object from `step.start`, used when the arguments
    /// are not streamed.
    arguments: String,
    streamed: bool,
}

impl Turn {
    /// Go `newTurn`.
    fn new() -> Self {
        Self {
            interaction_id: String::new(),
            status: String::new(),
            tool_calls: false,
            step_error: String::new(),
            calls_by_index: HashMap::new(),
            calls_all: Vec::new(),
            pending: Vec::new(),
            usage: UsageTracker::default(),
            service_tier: String::new(),
        }
    }

    /// Go `turn.handle`: applies one event and returns the delta to forward,
    /// if any, and whether the turn is over.
    fn handle(&mut self, event: &Value) -> std::result::Result<(Option<MessageDelta>, bool), BoxError> {
        let event_type = event
            .get("event_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        match event_type {
            "interaction.created" => {
                let id = event
                    .pointer("/interaction/id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.start_hop(id);
            }
            "interaction.status_update" => {
                self.status = event
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.usage.set(parse_usage(event.get("usage")));
            }
            "step.start" => {
                let index = event.get("index").and_then(Value::as_i64).unwrap_or_default();
                let step = event.get("step").cloned().unwrap_or(Value::Null);
                return Ok((self.start_step(index, &step), false));
            }
            "step.delta" => {
                if let Some(total) = event.pointer("/metadata/total_usage") {
                    self.usage.set(parse_usage(Some(total)));
                }
                let index = event.get("index").and_then(Value::as_i64).unwrap_or_default();
                let delta = event.get("delta").cloned().unwrap_or(Value::Null);
                return Ok((self.apply_delta(index, &delta), false));
            }
            "step.stop" => {
                self.usage.set(parse_usage(event.get("usage")));
                let index = event.get("index").and_then(Value::as_i64).unwrap_or_default();
                return Ok((self.stop_step(index), false));
            }
            "interaction.completed" => {
                let interaction = event.get("interaction").cloned().unwrap_or(Value::Null);
                self.interaction_id = interaction
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.status = interaction
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.usage.set(parse_usage(interaction.get("usage")));
                if let Some(tier) = interaction.get("service_tier").and_then(Value::as_str) {
                    self.service_tier = tier.to_string();
                }
                // The SDK resumes a hop that stopped at the per-request
                // decode limit.
                return Ok((None, self.status != "requires_continuation"));
            }
            "error" => {
                let err = event.get("error").map(|e| InteractionError {
                    code: e.get("code").and_then(Value::as_str).map(str::to_string),
                    message: e.get("message").and_then(Value::as_str).map(str::to_string),
                });
                return Err(stream_event_error(err.as_ref()));
            }
            _ => tracing::debug!("Gemini: ignoring unknown interaction event"),
        }
        Ok((None, false))
    }

    /// Go `turn.startHop`: resets per-hop state — status, step indexes and
    /// usage restart with every continuation hop.
    fn start_hop(&mut self, id: String) {
        self.interaction_id = id;
        self.status = "in_progress".to_string();
        self.usage.next_hop();
        self.calls_by_index.clear();
    }

    /// Go `turn.startStep`.
    fn start_step(&mut self, index: i64, step: &Value) -> Option<MessageDelta> {
        match step.get("type").and_then(Value::as_str).unwrap_or("") {
            "function_call" => Some(self.start_function_call(index, step)),
            "thought" => {
                let mut delta = MessageDelta {
                    thinking_signature: decode_thought_signature(step.get("signature")),
                    ..Default::default()
                };
                if let Some(summary) = step.get("summary").and_then(Value::as_array) {
                    for item in summary {
                        // ThoughtSummaryContent unions inline; only the text
                        // member carries reasoning.
                        if item.get("type").and_then(Value::as_str) == Some("text") {
                            if let Some(text) = item.get("text").and_then(Value::as_str) {
                                delta.reasoning_content.push_str(text);
                            }
                        }
                    }
                }
                non_empty(delta)
            }
            "model_output" => {
                if let Some(message) = step.pointer("/error/message").and_then(Value::as_str) {
                    self.step_error = message.to_string();
                }
                let mut delta = MessageDelta::default();
                if let Some(contents) = step.get("content").and_then(Value::as_array) {
                    for content in contents {
                        match content.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(text) = content.get("text").and_then(Value::as_str) {
                                    delta.content.push_str(text);
                                }
                            }
                            Some("image") => {
                                if let Some(media) =
                                    decode_media(content.get("data"), content.get("mime_type"))
                                {
                                    delta.media.push(media);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                non_empty(delta)
            }
            other => {
                tracing::debug!(step_type = other, "Gemini: ignoring server-side step");
                None
            }
        }
    }

    /// Go `turn.startFunctionCall`.
    fn start_function_call(&mut self, index: i64, step: &Value) -> MessageDelta {
        // The full argument object from step.start, used when the arguments
        // are not streamed.
        let arguments = match step.get("arguments") {
            Some(Value::Object(obj)) if !obj.is_empty() => {
                serde_json::to_string(obj).unwrap_or_else(|_| "{}".to_string())
            }
            _ => "{}".to_string(),
        };
        let provider_id = step
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let name = step
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let slot = self.calls_all.len();
        self.calls_all.push(FunctionCallState {
            id: format!("call_{}", Uuid::new_v4()),
            provider_id: provider_id.clone(),
            arguments,
            streamed: false,
        });
        self.calls_by_index.insert(index, slot);
        self.pending.push(slot);
        self.tool_calls = true;
        tracing::debug!(
            name = %name,
            id = %self.calls_all[slot].id,
            provider_id = %provider_id,
            "Gemini: function call"
        );
        MessageDelta {
            tool_calls: vec![ToolCall {
                id: self.calls_all[slot].id.clone(),
                kind: "function".to_string(),
                function: FunctionCall {
                    name,
                    arguments: String::new(),
                },
                provider_id,
            }],
            ..Default::default()
        }
    }

    /// Go `turn.applyDelta`.
    fn apply_delta(&mut self, index: i64, data: &Value) -> Option<MessageDelta> {
        match data.get("type").and_then(Value::as_str).unwrap_or("") {
            "arguments_delta" => {
                let Some(&slot) = self.calls_by_index.get(&index) else {
                    tracing::debug!(index, "Gemini: ignoring arguments delta without a function call step");
                    return None;
                };
                let Some(arguments) = data.get("arguments").and_then(Value::as_str) else {
                    tracing::debug!(index, "Gemini: ignoring arguments delta without a function call step");
                    return None;
                };
                self.calls_all[slot].streamed = true;
                let id = self.calls_all[slot].id.clone();
                Some(arguments_delta(&id, arguments.to_string()))
            }
            "text" => non_empty(MessageDelta {
                content: data
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                ..Default::default()
            }),
            "thought_summary" => {
                // Content is a Content union; only the text member carries
                // reasoning.
                match data.pointer("/content") {
                    Some(content)
                        if content.get("type").and_then(Value::as_str) == Some("text") =>
                    {
                        non_empty(MessageDelta {
                            reasoning_content: content
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            ..Default::default()
                        })
                    }
                    _ => None,
                }
            }
            "thought_signature" => non_empty(MessageDelta {
                thinking_signature: decode_thought_signature(data.get("signature")),
                ..Default::default()
            }),
            "image" => decode_media(data.get("data"), data.get("mime_type")).map(|media| {
                MessageDelta {
                    media: vec![media],
                    ..Default::default()
                }
            }),
            other => {
                tracing::debug!(delta_type = other, "Gemini: ignoring step delta");
                None
            }
        }
    }

    /// Go `turn.stopStep`: flushes the full arguments of a call whose
    /// arguments were never streamed.
    fn stop_step(&mut self, index: i64) -> Option<MessageDelta> {
        let slot = *self.calls_by_index.get(&index)?;
        if self.calls_all[slot].streamed {
            return None;
        }
        self.calls_all[slot].streamed = true;
        let (id, arguments) = {
            let call = &self.calls_all[slot];
            (call.id.clone(), call.arguments.clone())
        };
        Some(arguments_delta(&id, arguments))
    }

    /// Go `turn.ended`: whether the interaction reported a final status.
    fn ended(&self) -> bool {
        !matches!(self.status.as_str(), "" | "in_progress" | "queued")
    }

    /// Go `turn.finish`: the closing delta and finish reason, or the error
    /// the interaction ended with.
    fn finish(&mut self) -> std::result::Result<(MessageDelta, FinishReason), BoxError> {
        let mut delta = MessageDelta::default();
        for slot in std::mem::take(&mut self.pending) {
            if !self.calls_all[slot].streamed {
                self.calls_all[slot].streamed = true;
                let (id, arguments) = {
                    let call = &self.calls_all[slot];
                    (call.id.clone(), call.arguments.clone())
                };
                delta.tool_calls.extend(arguments_delta(&id, arguments).tool_calls);
            }
        }
        match self.status.as_str() {
            "failed" | "cancelled" => Err(interaction_error(&self.status, &self.step_error)),
            "incomplete" | "budget_exceeded" | "requires_continuation" => {
                Ok((delta, FinishReason::Length))
            }
            _ => {
                if self.tool_calls {
                    Ok((delta, FinishReason::ToolCalls))
                } else {
                    Ok((delta, FinishReason::Stop))
                }
            }
        }
    }

    /// Go `turn.finalUsage`: the usage of all hops, or None when none was
    /// reported.
    fn final_usage(&self) -> Option<Usage> {
        let mut usage = self.usage.total()?;
        usage.service_tier = self.service_tier.clone();
        Some(usage)
    }
}

/// Go `usageTracker`: sums usage across continuation hops; within a hop,
/// every report is cumulative.
#[derive(Default)]
struct UsageTracker {
    prior: Usage,
    hop: Option<UsageReport>,
    seen: bool,
}

impl UsageTracker {
    /// Go `usageTracker.set`.
    fn set(&mut self, usage: Option<UsageReport>) {
        if let Some(usage) = usage {
            self.hop = Some(usage);
            self.seen = true;
        }
    }

    /// Go `usageTracker.nextHop`.
    fn next_hop(&mut self) {
        if let Some(hop) = self.hop.take() {
            self.prior.add(Some(&convert_usage(&hop)));
        }
    }

    /// Go `usageTracker.total`.
    fn total(&self) -> Option<Usage> {
        if !self.seen {
            return None;
        }
        let mut total = self.prior.clone();
        if let Some(hop) = &self.hop {
            total.add(Some(&convert_usage(hop)));
        }
        Some(total)
    }
}

/// The five usage counts [`convert_usage`] reads; every count is optional on
/// the wire, and an omission means "unreported", not zero.
struct UsageReport {
    total_input_tokens: Option<i64>,
    total_cached_tokens: Option<i64>,
    total_tool_use_tokens: Option<i64>,
    total_output_tokens: Option<i64>,
    total_thought_tokens: Option<i64>,
}

fn parse_usage(v: Option<&Value>) -> Option<UsageReport> {
    let v = v.filter(|v| v.is_object())?;
    let field = |name: &str| v.get(name).and_then(Value::as_i64);
    Some(UsageReport {
        total_input_tokens: field("total_input_tokens"),
        total_cached_tokens: field("total_cached_tokens"),
        total_tool_use_tokens: field("total_tool_use_tokens"),
        total_output_tokens: field("total_output_tokens"),
        total_thought_tokens: field("total_thought_tokens"),
    })
}

/// Go `convertUsage`: maps Interactions usage. Server-side tool results are
/// additional, uncached input tokens.
fn convert_usage(u: &UsageReport) -> Usage {
    let value = |n: Option<i64>| n.unwrap_or(0);
    Usage {
        input_tokens: value(u.total_input_tokens)
            - value(u.total_cached_tokens)
            + value(u.total_tool_use_tokens),
        output_tokens: value(u.total_output_tokens) + value(u.total_thought_tokens),
        cached_input_tokens: value(u.total_cached_tokens),
        reasoning_tokens: value(u.total_thought_tokens),
        input_unreported: u.total_input_tokens.is_none(),
        output_unreported: u.total_output_tokens.is_none(),
        ..Default::default()
    }
}

/// Go `argumentsDelta`.
fn arguments_delta(id: &str, arguments: String) -> MessageDelta {
    MessageDelta {
        tool_calls: vec![ToolCall {
            id: id.to_string(),
            kind: "function".to_string(),
            function: FunctionCall {
                name: String::new(),
                arguments,
            },
            provider_id: String::new(),
        }],
        ..Default::default()
    }
}

/// Go `nonEmpty`.
fn non_empty(delta: MessageDelta) -> Option<MessageDelta> {
    if delta.content.is_empty()
        && delta.reasoning_content.is_empty()
        && delta.thinking_signature.is_empty()
        && delta.media.is_empty()
    {
        return None;
    }
    Some(delta)
}

/// Go `decodeThoughtSignature`: validates the base64 and returns the raw wire
/// value (see the module doc for the `[]byte` deviation). Replay falls back
/// to the skip-validation sentinel when this returns empty.
fn decode_thought_signature(signature: Option<&Value>) -> String {
    let signature = signature.and_then(Value::as_str).unwrap_or("");
    if signature.is_empty() {
        return String::new();
    }
    match base64::engine::general_purpose::STANDARD.decode(signature) {
        Ok(_) => signature.to_string(),
        Err(e) => {
            tracing::warn!(error = %e, "Gemini: dropping thought signature that is not valid base64");
            String::new()
        }
    }
}

/// Go `decodeMedia`: the data member is required; URI-only images are not
/// downloaded and are dropped.
fn decode_media(data: Option<&Value>, mime_type: Option<&Value>) -> Option<MediaDelta> {
    let data = data.and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let decoded = match base64::engine::general_purpose::STANDARD.decode(data) {
        Ok(decoded) => decoded,
        Err(e) => {
            tracing::warn!(error = %e, "Gemini: dropping generated media that is not valid base64");
            return None;
        }
    };
    Some(MediaDelta {
        mime_type: mime_type.and_then(Value::as_str).unwrap_or("").to_string(),
        size: decoded.len() as i64,
        data: decoded,
        ..Default::default()
    })
}

/// The `wrap.rs` errors cross into the crate-wide error type here.
fn core_error(err: BoxError) -> Error {
    Error::Other(anyhow::Error::from_boxed(err))
}

/// Go: `fmt.Errorf("gemini: stream ended before the interaction finished: %w", io.ErrUnexpectedEOF)`.
fn stream_unfinished() -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "gemini: stream ended before the interaction finished",
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::error::Error as StdError;

    use base64::Engine as _;
    use bytes::Bytes;
    use pretty_assertions::assert_eq;
    use ruagent_support::modelerrors;
    use serde_json::json;

    use super::*;

    // --- testserver_test.go helpers -------------------------------------

    /// One Interactions server-sent event; its `event_type` doubles as the
    /// SSE event name.
    pub(crate) type SseEvent = Value;

    pub(crate) fn interaction_created() -> SseEvent {
        json!({"event_type": "interaction.created", "interaction": {"id": "interaction-1", "status": "in_progress"}})
    }

    pub(crate) fn interaction_completed(status: &str, usage: Option<Value>) -> SseEvent {
        let mut interaction = json!({"id": "interaction-1", "status": status});
        if let Some(usage) = usage {
            interaction["usage"] = usage;
        }
        json!({"event_type": "interaction.completed", "interaction": interaction})
    }

    pub(crate) fn step_start(index: i64, step: Value) -> SseEvent {
        json!({"event_type": "step.start", "index": index, "step": step})
    }

    pub(crate) fn step_delta(index: i64, delta: Value) -> SseEvent {
        json!({"event_type": "step.delta", "index": index, "delta": delta})
    }

    pub(crate) fn step_stop(index: i64) -> SseEvent {
        json!({"event_type": "step.stop", "index": index})
    }

    /// A complete streamed text answer.
    pub(crate) fn text_response_events(text: &str) -> Vec<SseEvent> {
        vec![
            interaction_created(),
            step_start(0, json!({"type": "model_output"})),
            step_delta(0, json!({"type": "text", "text": text})),
            step_stop(0),
            interaction_completed(
                "completed",
                Some(json!({"total_input_tokens": 1, "total_output_tokens": 1})),
            ),
        ]
    }

    pub(crate) fn function_call_start(index: i64, id: &str, name: &str, arguments: Option<Value>) -> SseEvent {
        step_start(
            index,
            json!({"type": "function_call", "id": id, "name": name, "arguments": arguments.unwrap_or(Value::Null)}),
        )
    }

    pub(crate) fn arguments_delta_event(index: i64, fragment: &str) -> SseEvent {
        step_delta(index, json!({"type": "arguments_delta", "arguments": fragment}))
    }

    /// Go `formatSSE`: one `event:`/`data:` pair per event plus the terminal
    /// `[DONE]` marker.
    pub(crate) fn format_sse(events: &[SseEvent]) -> String {
        let mut out = String::new();
        for event in events {
            let data = serde_json::to_string(event).expect("event marshals");
            out.push_str(&format!(
                "event: {}\ndata: {}\n\n",
                event["event_type"].as_str().expect("event_type"),
                data
            ));
        }
        out.push_str("data: [DONE]\n\n");
        out
    }

    /// SSE text → event stream (same construction as the oaistream adapter tests).
    pub(crate) fn events_stream(sse: &str) -> EventStream {
        let items: Vec<std::result::Result<Bytes, String>> =
            vec![Ok(Bytes::from(sse.to_owned()))];
        let bytes = futures::stream::iter(items);
        Box::pin(
            crate::httpclient::EventStream::new(Box::pin(bytes))
                .map(|r| r.map_err(Error::Provider)),
        )
    }

    /// Go `newTestAdapter`. Deviation: no `opened` flag — the Rust model
    /// sends the request eagerly, so there is nothing to observe here.
    fn new_test_adapter(track_usage: bool, events: &[SseEvent]) -> StreamAdapter {
        StreamAdapter::new(
            events_stream(&format_sse(events)),
            "gemini-test".to_string(),
            track_usage,
        )
    }

    /// Go `collect`: reads to the end and returns the responses seen before
    /// an error.
    async fn collect(a: &mut StreamAdapter) -> (Vec<MessageStreamResponse>, Option<Error>) {
        let mut responses = Vec::new();
        while let Some(r) = a.recv().await {
            match r {
                Ok(resp) => responses.push(resp),
                Err(e) => return (responses, Some(e)),
            }
        }
        (responses, None)
    }

    pub(crate) fn last_finish(responses: &[MessageStreamResponse]) -> Option<&FinishReason> {
        responses
            .last()
            .and_then(|r| r.choices.first())
            .and_then(|c| c.finish_reason.as_ref())
    }

    /// Go `mergeToolCalls`: accumulates tool call deltas by ID, like the
    /// runtime does.
    pub(crate) fn merge_tool_calls(responses: &[MessageStreamResponse]) -> Vec<BTreeMap<String, String>> {
        let mut order: Vec<String> = Vec::new();
        let mut merged: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for resp in responses {
            for call in &resp.choices[0].delta.tool_calls {
                let entry = merged.entry(call.id.clone()).or_insert_with(|| {
                    order.push(call.id.clone());
                    BTreeMap::from([("id".to_string(), call.id.clone())])
                });
                if !call.provider_id.is_empty() {
                    entry.insert("provider_id".to_string(), call.provider_id.clone());
                }
                if !call.function.name.is_empty() {
                    entry.insert("name".to_string(), call.function.name.clone());
                }
                entry
                    .entry("arguments".to_string())
                    .or_default()
                    .push_str(&call.function.arguments);
            }
        }
        order.iter().map(|id| merged[id].clone()).collect()
    }

    /// Go `assert.JSONEq` parses the string side before comparing.
    pub(crate) fn parse_json(s: &str) -> Value {
        serde_json::from_str(s).expect("valid JSON")
    }

    pub(crate) fn b64(data: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(data)
    }

    /// Go `assert.JSONEq` under `preserve_order`: order-insensitive equality.
    pub(crate) fn json_eq(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len()
                    && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
            }
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q))
            }
            _ => a == b,
        }
    }

    /// Go `require.ErrorIs(err, modelerrors.ErrInvalidFunctionCall)`, walked
    /// through the `Error::Other(anyhow)` seam like the runtime's `dyn_err`.
    fn is_invalid_function_call(err: &Error) -> bool {
        let e: &(dyn StdError + Send + Sync + 'static) = match err {
            Error::Other(a) => a.as_ref(),
            other => other,
        };
        modelerrors::find_in_chain::<modelerrors::InvalidFunctionCall>(e).is_some()
    }

    // --- stream_test.go --------------------------------------------------

    #[tokio::test]
    async fn streams_function_call_arguments() {
        let mut a = new_test_adapter(
            false,
            &[
                interaction_created(),
                function_call_start(0, "native-1", "lookup", Some(json!({}))),
                arguments_delta_event(0, r#"{"city":"#),
                arguments_delta_event(0, r#""Paris"}"#),
                step_stop(0),
                interaction_completed("requires_action", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(responses.len(), 4, "call start, two argument fragments, final");

        let start = &responses[0].choices[0].delta.tool_calls;
        assert_eq!(start.len(), 1);
        assert!(start[0].id.starts_with("call_"));
        assert_eq!(start[0].provider_id, "native-1");
        assert_eq!(start[0].function.name, "lookup");
        assert_eq!(start[0].function.arguments, "");

        for (i, fragment) in [r#"{"city":"#, r#""Paris"}"#].iter().enumerate() {
            let calls = &responses[i + 1].choices[0].delta.tool_calls;
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].id, start[0].id);
            assert_eq!(calls[0].function.arguments, *fragment);
        }

        assert_eq!(last_finish(&responses), Some(&FinishReason::ToolCalls));
        assert_eq!(responses[3].choices[0].delta.role, "assistant");
        assert!(
            responses[3].choices[0].delta.tool_calls.is_empty(),
            "streamed arguments must not be sent twice"
        );
    }

    #[tokio::test]
    async fn unstreamed_arguments_sent_on_stop() {
        let mut a = new_test_adapter(
            false,
            &[
                function_call_start(0, "native-1", "lookup", Some(json!({"city": "Paris"}))),
                function_call_start(1, "native-2", "list", None),
                step_stop(0),
                step_stop(1),
                interaction_completed("requires_action", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        let id = |i: usize| responses[i].choices[0].delta.tool_calls[0].id.clone();
        let mut want0: BTreeMap<String, String> = BTreeMap::new();
        want0.insert("id".to_string(), id(0));
        want0.insert("provider_id".to_string(), "native-1".to_string());
        want0.insert("name".to_string(), "lookup".to_string());
        want0.insert("arguments".to_string(), r#"{"city":"Paris"}"#.to_string());
        let mut want1: BTreeMap<String, String> = BTreeMap::new();
        want1.insert("id".to_string(), id(1));
        want1.insert("provider_id".to_string(), "native-2".to_string());
        want1.insert("name".to_string(), "list".to_string());
        want1.insert("arguments".to_string(), "{}".to_string());
        assert_eq!(
            merge_tool_calls(&responses),
            vec![want0, want1],
            "stop flushes the full arguments exactly once"
        );
        assert_eq!(last_finish(&responses), Some(&FinishReason::ToolCalls));
    }

    #[tokio::test]
    async fn arguments_of_unstopped_calls_sent_with_final() {
        let mut a = new_test_adapter(
            false,
            &[
                function_call_start(0, "native-1", "lookup", Some(json!({"city": "Paris"}))),
                interaction_completed("requires_action", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(responses.len(), 2);
        let calls = merge_tool_calls(&responses);
        assert!(json_eq(
            &parse_json(&calls[0]["arguments"]),
            &json!({"city":"Paris"})
        ));
        assert_eq!(last_finish(&responses), Some(&FinishReason::ToolCalls));
    }

    #[tokio::test]
    async fn parallel_calls_keep_their_arguments() {
        let mut a = new_test_adapter(
            false,
            &[
                function_call_start(1, "native-1", "lookup", Some(json!({}))),
                function_call_start(2, "native-2", "lookup", Some(json!({}))),
                arguments_delta_event(2, r#"{"city":"London"}"#),
                arguments_delta_event(1, r#"{"city":"Paris"}"#),
                interaction_completed("requires_action", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        let calls = merge_tool_calls(&responses);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["provider_id"], "native-1");
        assert!(json_eq(
            &parse_json(&calls[0]["arguments"]),
            &json!({"city":"Paris"})
        ));
        assert_eq!(calls[1]["provider_id"], "native-2");
        assert!(json_eq(
            &parse_json(&calls[1]["arguments"]),
            &json!({"city":"London"})
        ));
    }

    #[tokio::test]
    async fn text_reasoning_and_signature() {
        let signature = b64(b"opaque-signature");
        let mut a = new_test_adapter(
            false,
            &[
                interaction_created(),
                step_start(0, json!({"type": "thought"})),
                step_delta(
                    0,
                    json!({"type": "thought_summary", "content": {"type": "text", "text": "thinking"}}),
                ),
                step_delta(0, json!({"type": "thought_signature", "signature": signature})),
                step_stop(0),
                step_start(1, json!({"type": "model_output"})),
                step_delta(1, json!({"type": "text", "text": "Hello"})),
                step_delta(1, json!({"type": "text", "text": " world"})),
                interaction_completed("completed", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(responses.len(), 5);
        assert_eq!(responses[0].choices[0].delta.reasoning_content, "thinking");
        // Deviation: the raw base64 wire value, not Go's decoded bytes.
        assert_eq!(responses[1].choices[0].delta.thinking_signature, signature);
        assert_eq!(responses[2].choices[0].delta.content, "Hello");
        assert_eq!(responses[3].choices[0].delta.content, " world");
        assert_eq!(last_finish(&responses), Some(&FinishReason::Stop));
        for resp in &responses {
            assert_eq!(resp.id, "interaction-1");
            assert_eq!(resp.model, "gemini-test");
        }
    }

    #[tokio::test]
    async fn invalid_signature_is_dropped() {
        let mut a = new_test_adapter(
            false,
            &[
                step_start(0, json!({"type": "thought", "signature": "not base64!"})),
                step_start(
                    1,
                    json!({"type": "model_output", "content": [{"type": "text", "text": "ok"}]}),
                ),
                interaction_completed("completed", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0].choices[0].delta.content, "ok");
        assert_eq!(responses[0].choices[0].delta.thinking_signature, "");
    }

    #[tokio::test]
    async fn generated_image() {
        let png: Vec<u8> = vec![0x89, b'P', b'N', b'G'];
        let mut a = new_test_adapter(
            false,
            &[
                step_start(0, json!({"type": "model_output"})),
                step_delta(0, json!({"type": "text", "text": "[media-file: cat.png]"})),
                step_delta(
                    0,
                    json!({"type": "image", "mime_type": "image/png", "data": b64(&png)}),
                ),
                step_delta(
                    0,
                    json!({"type": "image", "mime_type": "image/png", "data": b64(&png[..2])}),
                ),
                step_delta(0, json!({"type": "image", "uri": "https://example.com/cat.png"})),
                interaction_completed("completed", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(responses.len(), 4, "URI-only images are not downloaded");
        assert_eq!(
            responses[1].choices[0].delta.media,
            vec![MediaDelta {
                data: png.clone(),
                mime_type: "image/png".to_string(),
                size: 4,
                ..Default::default()
            }]
        );
        assert_eq!(
            responses[2].choices[0].delta.media,
            vec![MediaDelta {
                data: png[..2].to_vec(),
                mime_type: "image/png".to_string(),
                size: 2,
                ..Default::default()
            }]
        );
        assert_eq!(last_finish(&responses), Some(&FinishReason::Stop));
    }

    #[tokio::test]
    async fn usage() {
        let usage = json!({
            "total_input_tokens": 100,
            "total_cached_tokens": 40,
            "total_tool_use_tokens": 7,
            "total_output_tokens": 20,
            "total_thought_tokens": 5,
        });
        let mut completed = interaction_completed("completed", Some(usage));
        completed["interaction"]["service_tier"] = json!("flex");

        for track_usage in [true, false] {
            let mut events = text_response_events("hi");
            events.truncate(4);
            events.push(completed.clone());
            let mut a = new_test_adapter(track_usage, &events);
            let (responses, err) = collect(&mut a).await;
            assert!(err.is_none(), "{err:?}");
            let final_resp = responses.last().expect("final response");
            if !track_usage {
                assert_eq!(final_resp.usage, None);
                continue;
            }
            assert_eq!(
                final_resp.usage,
                Some(Usage {
                    input_tokens: 67,
                    output_tokens: 25,
                    cached_input_tokens: 40,
                    reasoning_tokens: 5,
                    service_tier: "flex".to_string(),
                    ..Default::default()
                })
            );
            for resp in &responses[..responses.len() - 1] {
                assert_eq!(resp.usage, None, "usage is reported once, on the final chunk");
            }
        }
    }

    /// A count the API leaves out of its report is marked unreported: its
    /// zero is not a reported zero. One hop without it makes the sum
    /// unreported.
    #[tokio::test]
    async fn partial_usage() {
        for (name, hops, want) in [
            (
                "output left out",
                vec![json!({"total_input_tokens": 12})],
                Usage {
                    input_tokens: 12,
                    output_unreported: true,
                    ..Default::default()
                },
            ),
            (
                "output reported zero",
                vec![json!({"total_input_tokens": 12, "total_output_tokens": 0})],
                Usage {
                    input_tokens: 12,
                    ..Default::default()
                },
            ),
            (
                "input left out",
                vec![json!({"total_output_tokens": 3})],
                Usage {
                    output_tokens: 3,
                    input_unreported: true,
                    ..Default::default()
                },
            ),
            (
                "left out of one hop",
                vec![
                    json!({"total_input_tokens": 10, "total_output_tokens": 4}),
                    json!({"total_input_tokens": 14}),
                ],
                Usage {
                    input_tokens: 24,
                    output_tokens: 4,
                    output_unreported: true,
                    ..Default::default()
                },
            ),
        ] {
            let mut events = Vec::new();
            for (i, usage) in hops.iter().enumerate() {
                let status = if i == hops.len() - 1 {
                    "completed"
                } else {
                    "requires_continuation"
                };
                events.push(interaction_created());
                events.push(step_start(0, json!({"type": "model_output"})));
                events.push(step_delta(0, json!({"type": "text", "text": "hi"})));
                events.push(interaction_completed(status, Some(usage.clone())));
            }
            let mut a = new_test_adapter(true, &events);
            let (responses, err) = collect(&mut a).await;
            assert!(err.is_none(), "{name}: {err:?}");
            assert_eq!(responses.last().expect("final response").usage, Some(want), "{name}");
        }
    }

    #[tokio::test]
    async fn continuation_hops() {
        let mut a = new_test_adapter(
            true,
            &[
                interaction_created(),
                step_start(0, json!({"type": "model_output"})),
                step_delta(0, json!({"type": "text", "text": "first"})),
                interaction_completed(
                    "requires_continuation",
                    Some(json!({"total_input_tokens": 10, "total_output_tokens": 4})),
                ),
                interaction_created(),
                step_start(0, json!({"type": "model_output"})),
                step_delta(0, json!({"type": "text", "text": " second"})),
                interaction_completed(
                    "completed",
                    Some(json!({"total_input_tokens": 14, "total_output_tokens": 3})),
                ),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(
            responses.len(),
            3,
            "an intermediate requires_continuation completion is not terminal"
        );
        assert_eq!(responses[0].choices[0].delta.content, "first");
        assert_eq!(responses[1].choices[0].delta.content, " second");
        assert_eq!(last_finish(&responses), Some(&FinishReason::Stop));
        assert_eq!(
            responses[2].usage,
            Some(Usage {
                input_tokens: 24,
                output_tokens: 7,
                ..Default::default()
            })
        );
    }

    #[tokio::test]
    async fn terminal_statuses() {
        for (status, tool_calls, want, want_err) in [
            ("completed", false, Some(FinishReason::Stop), None),
            ("completed", true, Some(FinishReason::ToolCalls), None),
            ("requires_action", true, Some(FinishReason::ToolCalls), None),
            ("incomplete", false, Some(FinishReason::Length), None),
            ("incomplete", true, Some(FinishReason::Length), None),
            ("budget_exceeded", false, Some(FinishReason::Length), None),
            ("requires_continuation", false, Some(FinishReason::Length), None),
            ("failed", false, None, Some("gemini: interaction failed")),
            ("cancelled", false, None, Some("gemini: interaction cancelled")),
        ] {
            let mut events = vec![step_start(
                0,
                json!({"type": "model_output", "content": [{"type": "text", "text": "partial"}]}),
            )];
            if tool_calls {
                events.push(function_call_start(
                    1,
                    "native-1",
                    "lookup",
                    Some(json!({"q": "x"})),
                ));
            }
            events.push(json!({"event_type": "interaction.status_update", "interaction_id": "interaction-1", "status": status}));
            // A stream ending at requires_continuation means the SDK gave up
            // resuming.
            if status != "requires_continuation" {
                events.push(interaction_completed(status, None));
            }
            let mut a = new_test_adapter(false, &events);

            let (responses, err) = collect(&mut a).await;
            if let Some(want_err) = want_err {
                let err = err.expect("stream error");
                assert!(err.to_string().contains(want_err), "{status}: {err}");
                continue;
            }
            assert!(err.is_none(), "{status}: {err:?}");
            assert_eq!(last_finish(&responses), want.as_ref(), "{status}");
        }
    }

    #[tokio::test]
    async fn invalid_function_call() {
        for (name, events) in [
            (
                "error event",
                vec![json!({"event_type": "error", "error": {"code": "MALFORMED_FUNCTION_CALL", "message": "Malformed function call: lookup(q="}})],
            ),
            (
                "failed step",
                vec![
                    step_start(
                        0,
                        json!({"type": "model_output", "error": {"code": 13, "message": "Unexpected tool call"}}),
                    ),
                    interaction_completed("failed", None),
                ],
            ),
        ] {
            let mut a = new_test_adapter(false, &events);
            let (_, err) = collect(&mut a).await;
            let err = err.expect("stream error");
            assert!(
                is_invalid_function_call(&err),
                "{name}: a malformed function call must classify as InvalidFunctionCall: {err}"
            );
        }
    }

    #[tokio::test]
    async fn error_event() {
        let mut a = new_test_adapter(
            false,
            &[
                step_start(0, json!({"type": "model_output"})),
                step_delta(0, json!({"type": "text", "text": "partial"})),
                json!({"event_type": "error", "error": {"code": "UNAVAILABLE", "message": "backend overloaded"}}),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        let err = err.expect("stream error");
        assert!(err.to_string().contains("gemini: UNAVAILABLE: backend overloaded"), "{err}");
        assert_eq!(responses.len(), 1);
        assert!(!is_invalid_function_call(&err));

        assert!(a.recv().await.is_none(), "the stream ends after an error");
    }

    #[tokio::test]
    async fn ignores_unknown_events_and_server_side_steps() {
        let mut a = new_test_adapter(
            false,
            &[
                json!({"event_type": "keepalive"}),
                step_start(0, json!({"type": "google_search_call", "id": "search-1"})),
                step_start(1, json!({"type": "model_output"})),
                step_delta(1, json!({"type": "text", "text": "found it"})),
                interaction_completed("completed", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0].choices[0].delta.content, "found it");
        assert_eq!(last_finish(&responses), Some(&FinishReason::Stop));
    }

    #[tokio::test]
    async fn server_side_steps_with_full_argument_function_call() {
        let signature = b64(b"grounded-signature");
        let mut a = new_test_adapter(
            false,
            &[
                interaction_created(),
                step_start(0, json!({"type": "thought", "signature": signature})),
                step_stop(0),
                step_start(1, json!({"type": "google_search_call", "id": "search-1"})),
                step_stop(1),
                step_start(2, json!({"type": "google_search_result", "call_id": "search-1"})),
                step_stop(2),
                function_call_start(
                    3,
                    "native-1",
                    "lookup",
                    Some(json!({"city": "Paris", "nested": {"units": "metric"}})),
                ),
                step_stop(3),
                interaction_completed("requires_action", None),
            ],
        );

        let (responses, err) = collect(&mut a).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(responses.len(), 4, "thought, call start, full arguments on stop, final");

        // Deviation: the raw base64 wire value, not Go's decoded bytes.
        assert_eq!(responses[0].choices[0].delta.thinking_signature, signature);
        let start = &responses[1].choices[0].delta.tool_calls;
        assert_eq!(start.len(), 1);
        assert_eq!(start[0].provider_id, "native-1");
        assert_eq!(start[0].function.name, "lookup");
        assert_eq!(start[0].function.arguments, "");

        let args_delta = &responses[2].choices[0].delta.tool_calls;
        assert_eq!(args_delta.len(), 1);
        assert_eq!(args_delta[0].id, start[0].id);
        assert!(json_eq(
            &parse_json(&args_delta[0].function.arguments),
            &json!({"city":"Paris","nested":{"units":"metric"}})
        ));

        assert_eq!(last_finish(&responses), Some(&FinishReason::ToolCalls));
        assert!(
            responses[3].choices[0].delta.tool_calls.is_empty(),
            "full arguments sent on stop must not be sent twice"
        );
    }
}
