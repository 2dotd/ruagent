//! Port of `anthropic/adapter.go` and `beta_adapter.go`: Messages API SSE
//! events → `MessageStreamResponse`s. Both APIs share the event wire format,
//! so one adapter serves both; the Beta-only parts (cache diagnosis, fast
//! tier) are read when present.
//!
//! The SDK's `Message.Accumulate` is mirrored on raw JSON so `message_stop`
//! can hand the runtime the exact content blocks for replay.

use std::collections::HashMap;
use std::sync::Arc;

use futures::StreamExt;
use ruagent_core::chat::{
    CacheDiagnostics, FinishReason, MessageDelta, MessageStreamChoice, MessageStreamResponse,
    ProviderState, ServerFallback, Usage, PROVIDER_STATE_VERSION,
};
use ruagent_core::provider::MessageStream;
use ruagent_core::tools::{FunctionCall, ToolCall};
use ruagent_core::{Error, Result};
use serde_json::{Map, Value};

use super::attribution::{refusal_category, server_fallback_attempts, Refusal, ServedSlot};
use super::conversation_updates::with_request_context;
use super::thinking::thinking_transformations;
use super::wrap::{wrap_anthropic_error, ApiError};
use super::PROVIDER_STATE_NAME;
use crate::provider::oaistream::EventStream;

/// Go `stopReasonSchemaEnforcementFailed` (not in the SDK yet).
pub const STOP_REASON_SCHEMA_ENFORCEMENT_FAILED: &str = "schema_enforcement_failed";

/// Go `modelerrors.ErrSchemaEnforcementFailed` text.
pub const SCHEMA_ENFORCEMENT_FAILED: &str = "model output did not match the required schema; if this persists, check that the prompt and the schema ask for the same keys and values";

/// Go `finishReason`: `model_context_window_exceeded` is truncation like
/// `max_tokens`; unknown or empty reasons fall back to the tool-use flag.
pub fn finish_reason(stop_reason: &str, saw_tool_use: bool) -> FinishReason {
    match stop_reason {
        "tool_use" => FinishReason::ToolCalls,
        "max_tokens" | "model_context_window_exceeded" => FinishReason::Length,
        "refusal" => FinishReason::Refusal,
        _ if saw_tool_use => FinishReason::ToolCalls,
        _ => FinishReason::Stop,
    }
}

/// Go `stopReasonError`: a stop reason that voids the whole response.
pub fn stop_reason_error(stop_reason: &str) -> Option<Error> {
    (stop_reason == STOP_REASON_SCHEMA_ENFORCEMENT_FAILED)
        .then(|| Error::Other(anyhow::anyhow!("anthropic: {SCHEMA_ENFORCEMENT_FAILED}")))
}

/// Accumulated SDK usage (`anthropic.Usage` / `BetaUsage`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WireUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_creation_input_tokens: i64,
    pub cache_read_input_tokens: i64,
    pub thinking_tokens: i64,
    pub speed: String,
}

impl WireUsage {
    fn int(v: &Value, key: &str) -> Option<i64> {
        v.get(key).and_then(Value::as_i64)
    }

    fn from_value(v: &Value) -> Self {
        let mut u = Self::default();
        u.merge(v, true);
        u
    }

    /// `message_delta` counts are cumulative totals: output always overwrites,
    /// the others only when present and non-null.
    fn merge(&mut self, v: &Value, overwrite_output: bool) {
        if overwrite_output {
            self.output_tokens = Self::int(v, "output_tokens").unwrap_or(0);
        }
        if let Some(n) = Self::int(v, "input_tokens") {
            self.input_tokens = n;
        }
        if let Some(n) = Self::int(v, "cache_creation_input_tokens") {
            self.cache_creation_input_tokens = n;
        }
        if let Some(n) = Self::int(v, "cache_read_input_tokens") {
            self.cache_read_input_tokens = n;
        }
        if let Some(n) = v
            .pointer("/output_tokens_details/thinking_tokens")
            .and_then(Value::as_i64)
        {
            self.thinking_tokens = n;
        }
        if let Some(s) = v.get("speed").and_then(Value::as_str) {
            self.speed = s.to_owned();
        }
    }

    /// Go `usageFromMessage`/`betaUsageFromMessage`: reasoning is already in output.
    pub fn to_usage(&self) -> Usage {
        Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cached_input_tokens: self.cache_read_input_tokens,
            cache_write_tokens: self.cache_creation_input_tokens,
            reasoning_tokens: self.thinking_tokens,
            // Go `servedTier`: only fast is reported.
            service_tier: if self.speed == "fast" {
                "fast".into()
            } else {
                String::new()
            },
            ..Default::default()
        }
    }
}

fn transformations(v: &Value) -> Option<Vec<Value>> {
    v.get("input_transformations")
        .and_then(Value::as_array)
        .cloned()
}

/// SDK `Message` accumulation over raw JSON.
#[derive(Debug, Default)]
pub(crate) struct Accumulator {
    pub(crate) id: String,
    /// Relabelled by each fallback marker: the last hop's target served.
    pub(crate) model: String,
    pub(crate) content: Vec<Value>,
    /// Streamed tool input per block; `None` until the first delta.
    inputs: Vec<Option<String>>,
    pub(crate) usage: WireUsage,
    /// `usage.iterations`: per-model server-tool iterations.
    pub(crate) iterations: Vec<Value>,
    pub(crate) stop_reason: String,
    /// `delta.stop_details` (`null` when the turn carries none).
    pub(crate) stop_details: Value,
    diagnostics: Option<Value>,
    /// `input_transformations`: final in `message_start` unless a
    /// mid-stream fallback's `message_delta` replaces it.
    pub(crate) input_transformations: Vec<Value>,
}

impl Accumulator {
    pub(crate) fn accumulate(&mut self, kind: &str, ev: &Value) -> std::result::Result<(), String> {
        match kind {
            "message_start" => {
                let msg = ev.get("message").cloned().unwrap_or(Value::Null);
                *self = Accumulator {
                    id: str_of(&msg, "id"),
                    model: str_of(&msg, "model"),
                    usage: msg
                        .get("usage")
                        .map(WireUsage::from_value)
                        .unwrap_or_default(),
                    diagnostics: msg.get("diagnostics").filter(|d| !d.is_null()).cloned(),
                    input_transformations: transformations(&msg).unwrap_or_default(),
                    ..Default::default()
                };
                if let Some(Value::Array(blocks)) = msg.get("content") {
                    self.inputs = vec![None; blocks.len()];
                    self.content = blocks.clone();
                }
            }
            "message_delta" => {
                // stop_reason and stop_details are always sent; null is their
                // final value when the turn carries none.
                self.stop_reason = ev
                    .pointer("/delta/stop_reason")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                self.stop_details = ev
                    .pointer("/delta/stop_details")
                    .cloned()
                    .unwrap_or(Value::Null);
                if let Some(u) = ev.get("usage") {
                    self.usage.merge(u, true);
                    if let Some(Value::Array(iterations)) = u.get("iterations") {
                        self.iterations = iterations.clone();
                    }
                }
                if let Some(d) = ev.pointer("/delta/diagnostics").filter(|d| !d.is_null()) {
                    self.diagnostics = Some(d.clone());
                }
                // A null list keeps message_start's; an empty one replaces it.
                if let Some(t) = transformations(ev) {
                    self.input_transformations = t;
                }
            }
            "content_block_start" => {
                let index = ev.get("index").and_then(Value::as_i64).unwrap_or(-1);
                if index != self.content.len() as i64 {
                    return Err(format!(
                        "received event of type {kind} for content block at index {index}, expected index {}",
                        self.content.len()
                    ));
                }
                let block = ev.get("content_block").cloned().unwrap_or(Value::Null);
                // The final hop's fallback marker names the serving model;
                // the SDK relabels the snapshot to match (last marker wins).
                if str_of(&block, "type") == "fallback" {
                    if let Some(to) = block.pointer("/to/model").and_then(Value::as_str) {
                        self.model = to.to_owned();
                    }
                }
                self.content.push(block);
                self.inputs.push(None);
            }
            "content_block_delta" => {
                let i = self.index(kind, ev)?;
                let delta = ev.get("delta").cloned().unwrap_or(Value::Null);
                let block = self.content[i].as_object_mut();
                match (str_of(&delta, "type").as_str(), block) {
                    ("text_delta", Some(b)) => append_str(b, "text", &str_of(&delta, "text")),
                    ("thinking_delta", Some(b)) => {
                        append_str(b, "thinking", &str_of(&delta, "thinking"))
                    }
                    ("signature_delta", Some(b)) => {
                        append_str(b, "signature", &str_of(&delta, "signature"))
                    }
                    ("input_json_delta", _) => {
                        let partial = str_of(&delta, "partial_json");
                        if !partial.is_empty() {
                            self.inputs[i]
                                .get_or_insert_with(String::new)
                                .push_str(&partial);
                        }
                    }
                    ("citations_delta", Some(b)) => {
                        let citation = delta.get("citation").cloned().unwrap_or(Value::Null);
                        match b.entry("citations").or_insert_with(|| Value::Array(vec![])) {
                            Value::Array(a) => a.push(citation),
                            other => *other = Value::Array(vec![citation]),
                        }
                    }
                    ("compaction_delta", Some(b)) => {
                        // The SDK only overlays non-empty values on the block.
                        for key in ["content", "encrypted_content"] {
                            let s = str_of(&delta, key);
                            if !s.is_empty() {
                                b.insert(key.into(), Value::String(s));
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let i = self.index(kind, ev)?;
                self.refresh(i);
            }
            "message_stop" => {
                for i in 0..self.content.len() {
                    self.refresh(i);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn index(&self, kind: &str, ev: &Value) -> std::result::Result<usize, String> {
        let index = ev.get("index").and_then(Value::as_i64).unwrap_or(-1);
        if index < 0 || index >= self.content.len() as i64 {
            return Err(format!(
                "received event of type {kind} for content block at index {index} but there are only {} content blocks",
                self.content.len()
            ));
        }
        Ok(index as usize)
    }

    /// A cut-off tool call leaves non-JSON input; it is sent back as `{}`.
    fn refresh(&mut self, i: usize) {
        let Some(raw) = self.inputs[i].take() else {
            return;
        };
        let input =
            serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| Value::Object(Map::new()));
        if let Some(b) = self.content[i].as_object_mut() {
            b.insert("input".into(), input);
        }
    }
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn append_str(b: &mut Map<String, Value>, key: &str, s: &str) {
    let cur = b.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    b.insert(key.into(), Value::String(cur + s));
}

/// Go `newProviderState`: the content blocks in wire order, or `None`.
pub fn new_provider_state(
    message_id: &str,
    model: &str,
    blocks: &[Value],
) -> Option<ProviderState> {
    let blocks: Vec<Value> = blocks.iter().filter(|b| !b.is_null()).cloned().collect();
    if blocks.is_empty() {
        return None;
    }
    Some(ProviderState {
        provider: PROVIDER_STATE_NAME.into(),
        version: PROVIDER_STATE_VERSION,
        model: model.into(),
        message_id: message_id.into(),
        content: Value::Array(blocks),
        ..Default::default()
    })
}

/// Go `cacheDiagnostics`.
fn cache_diagnostics(diagnostics: Option<&Value>) -> Option<CacheDiagnostics> {
    let reason = diagnostics?.get("cache_miss_reason")?;
    let kind = str_of(reason, "type");
    if kind.is_empty() {
        return None;
    }
    let missed = reason
        .get("cache_missed_input_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    tracing::debug!(reason = %kind, missed_input_tokens = missed, "Anthropic prompt cache diagnosis");
    Some(CacheDiagnostics {
        reason: kind,
        missed_input_tokens: missed,
    })
}

/// Go `streamAdapter` / `betaStreamAdapter`.
pub struct StreamAdapter {
    events: EventStream,
    track_usage: bool,
    tool_call: bool,
    stop_reason: String,
    tool_id_by_block: HashMap<i64, String>,
    message: Accumulator,
    raw_lost: bool,
    /// Set on a voiding stop reason; ends the stream after the current chunk.
    failure: Option<Error>,
    done: bool,
    method_url: (String, String),
    attribution: Option<Attribution>,
    request_context: Option<Value>,
}

/// Beta-only server fallback tracking (Go `betaStreamAdapter` fields).
struct Attribution {
    slot: Arc<ServedSlot>,
    dispatched_model: String,
    fallback_models: Vec<String>,
    marker_seen: bool,
    refusals: Vec<Refusal>,
}

impl StreamAdapter {
    pub fn new(events: EventStream, track_usage: bool, method: &str, url: &str) -> Self {
        Self {
            events,
            track_usage,
            tool_call: false,
            stop_reason: String::new(),
            tool_id_by_block: HashMap::new(),
            message: Accumulator::default(),
            raw_lost: false,
            failure: None,
            done: false,
            method_url: (method.to_owned(), url.to_owned()),
            attribution: None,
            request_context: None,
        }
    }

    /// Go `ad.requestContext`: sealed onto the reply's provider state.
    pub(crate) fn with_request_context(mut self, request_context: Option<Value>) -> Self {
        self.request_context = request_context;
        self
    }

    /// Go `newBetaStreamAdapter` + `fallbackModels`: report the serving
    /// model into `slot`. `fallback_models` are the targets a sticky route
    /// may name in `message_start` (configured and replayed ones).
    pub(crate) fn with_attribution(
        mut self,
        slot: Arc<ServedSlot>,
        dispatched_model: &str,
        fallback_models: Vec<String>,
    ) -> Self {
        self.attribution = Some(Attribution {
            slot,
            dispatched_model: dispatched_model.to_owned(),
            fallback_models,
            marker_seen: false,
            refusals: Vec::new(),
        });
        self
    }

    pub fn into_stream(self) -> MessageStream {
        Box::pin(futures::stream::unfold(self, |mut a| async move {
            a.recv().await.map(|r| (r, a))
        }))
    }

    fn accumulate(&mut self, kind: &str, ev: &Value) {
        // Usage keeps accumulating even after raw capture failed.
        if self.raw_lost && kind != "message_start" && kind != "message_delta" {
            return;
        }
        if let Err(err) = self.message.accumulate(kind, ev) {
            self.raw_lost = true;
            tracing::debug!(error = %err, "Anthropic: raw response capture disabled");
        }
    }

    /// Go `Recv`; `None` is `io.EOF`.
    pub async fn recv(&mut self) -> Option<Result<MessageStreamResponse>> {
        if self.done {
            return None;
        }
        if let Some(err) = self.failure.take() {
            self.done = true;
            return Some(Err(err));
        }
        let (kind, ev) = loop {
            match self.events.next().await {
                None => {
                    self.done = true;
                    return None;
                }
                Some(Err(e)) => {
                    self.done = true;
                    return Some(Err(e));
                }
                Some(Ok(event)) => {
                    let value: Value = match serde_json::from_str(&event.data) {
                        Ok(v) => v,
                        Err(e) if event.event == "ping" || event.data.is_empty() => {
                            let _ = e;
                            continue;
                        }
                        Err(e) => {
                            self.done = true;
                            return Some(Err(Error::Json(e)));
                        }
                    };
                    let kind = if event.event.is_empty() {
                        str_of(&value, "type")
                    } else {
                        event.event.clone()
                    };
                    match kind.as_str() {
                        "error" => {
                            self.done = true;
                            let (m, u) = &self.method_url;
                            let err = ApiError::new(
                                m,
                                u,
                                200,
                                &str_of(&value, "request_id"),
                                &event.data,
                            );
                            return Some(Err(wrap_anthropic_error(err, None)));
                        }
                        "message_start"
                        | "message_delta"
                        | "message_stop"
                        | "content_block_start"
                        | "content_block_delta"
                        | "content_block_stop" => break (kind, value),
                        _ => continue,
                    }
                }
            }
        };
        self.accumulate(&kind, &ev);
        Some(self.handle(&kind, &ev))
    }

    fn handle(&mut self, kind: &str, ev: &Value) -> Result<MessageStreamResponse> {
        let msg = ev.get("message").cloned().unwrap_or(Value::Null);
        let mut response = MessageStreamResponse {
            id: str_of(&msg, "id"),
            object: "chat.completion.chunk".into(),
            model: str_of(&msg, "model"),
            choices: vec![MessageStreamChoice {
                index: 0,
                delta: MessageDelta {
                    role: "assistant".into(),
                    ..Default::default()
                },
                finish_reason: None,
            }],
            ..Default::default()
        };
        let index = ev.get("index").and_then(Value::as_i64).unwrap_or(0);
        let delta = &mut response.choices[0].delta;
        match kind {
            "message_start" => {
                // Sticky routing has no marker; retain an early candidate if
                // usage never arrives.
                let model = str_of(&msg, "model");
                if let Some(a) = &self.attribution {
                    if !model.is_empty()
                        && model != a.dispatched_model
                        && a.fallback_models.contains(&model)
                    {
                        a.slot.set_provisional(&model);
                    }
                }
            }
            "content_block_start" => {
                let block = ev.get("content_block").cloned().unwrap_or(Value::Null);
                match str_of(&block, "type").as_str() {
                    "tool_use" => {
                        let id = str_of(&block, "id");
                        self.tool_id_by_block.insert(index, id.clone());
                        self.tool_call = true;
                        delta.tool_calls = vec![ToolCall {
                            id,
                            kind: "function".into(),
                            function: FunctionCall {
                                name: str_of(&block, "name"),
                                arguments: String::new(),
                            },
                            ..Default::default()
                        }];
                    }
                    "fallback" => {
                        // The declined model's tool calls are superseded.
                        self.tool_call = false;
                        let from = block.pointer("/from/model").and_then(Value::as_str);
                        let to = block.pointer("/to/model").and_then(Value::as_str);
                        let (from, to) = (from.unwrap_or(""), to.unwrap_or(""));
                        if let Some(a) = self.attribution.as_mut() {
                            a.marker_seen = true;
                            a.slot.set_served(to);
                            a.refusals.push(Refusal {
                                from: from.to_owned(),
                                to: to.to_owned(),
                                category: block.get("trigger").and_then(refusal_category),
                            });
                            delta.server_fallback = Some(ServerFallback {
                                from: from.to_owned(),
                                to: to.to_owned(),
                            });
                        }
                    }
                    "thinking" => {
                        delta.reasoning_content = str_of(&block, "thinking");
                        delta.thinking_signature = str_of(&block, "signature");
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let d = ev.get("delta").cloned().unwrap_or(Value::Null);
                match str_of(&d, "type").as_str() {
                    "text_delta" => delta.content = str_of(&d, "text"),
                    "thinking_delta" => delta.reasoning_content = str_of(&d, "thinking"),
                    "signature_delta" => delta.thinking_signature = str_of(&d, "signature"),
                    "input_json_delta" => {
                        delta.tool_calls = vec![ToolCall {
                            id: self
                                .tool_id_by_block
                                .get(&index)
                                .cloned()
                                .unwrap_or_default(),
                            kind: "function".into(),
                            function: FunctionCall {
                                name: String::new(),
                                arguments: str_of(&d, "partial_json"),
                            },
                            ..Default::default()
                        }];
                    }
                    other => {
                        return Err(Error::Provider(format!("unknown delta type: {other}")));
                    }
                }
            }
            "message_delta" => {
                self.stop_reason = ev
                    .pointer("/delta/stop_reason")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                // The failed response is billed: report its usage first.
                self.failure = stop_reason_error(&self.stop_reason);
                if let Some(a) = &self.attribution {
                    // Confirmed usage supersedes the candidate, but never an
                    // explicit marker.
                    if !a.marker_seen {
                        if let Some(it) = self.message.iterations.iter().rev().find(|it| {
                            it.get("type").and_then(Value::as_str) == Some("fallback_message")
                        }) {
                            a.slot.set_served(&str_of(it, "model"));
                        }
                    }
                    a.slot.settle();
                }
                if self.track_usage {
                    response.usage = Some(self.message.usage.to_usage());
                    if let Some(a) = &self.attribution {
                        response.usage_attempts = server_fallback_attempts(
                            &self.message.iterations,
                            &a.refusals,
                            &a.dispatched_model,
                            &self.stop_reason,
                            refusal_category(&self.message.stop_details),
                        );
                    }
                }
            }
            "message_stop" => {
                for dropped in thinking_transformations(&self.message.input_transformations) {
                    tracing::warn!(block = %dropped, "Anthropic dropped invalidated thinking");
                }
                response.choices[0].finish_reason =
                    Some(finish_reason(&self.stop_reason, self.tool_call));
                let state = if self.raw_lost {
                    None
                } else {
                    new_provider_state(&self.message.id, &self.message.model, &self.message.content)
                };
                let mut state = with_request_context(state, self.request_context.as_ref());
                let diagnosis = cache_diagnostics(self.message.diagnostics.as_ref());
                if state.is_none() && diagnosis.is_some() {
                    state = Some(ProviderState {
                        provider: PROVIDER_STATE_NAME.into(),
                        message_id: self.message.id.clone(),
                        content: Value::Array(vec![]),
                        ..Default::default()
                    });
                }
                if let Some(s) = state.as_mut() {
                    s.cache_diagnostics = diagnosis;
                }
                response.choices[0].delta.provider_state = state;
            }
            _ => {}
        }
        Ok(response)
    }
}

#[cfg(test)]
pub(crate) mod tests;
