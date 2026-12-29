//! Port of `pkg/telemetry/genai/span.go`: the `chat {model}` CLIENT span and
//! its `gen_ai.client.*` metrics.

use std::error::Error as StdError;
use std::sync::Mutex;
use std::time::Instant;

use opentelemetry::trace::SpanKind;
use opentelemetry::KeyValue;
use ruagent_core::Context;

use super::attrs::*;
use super::context::{content_capture_off, conversation_attribute, is_content_capture_enabled};
use super::metrics::instruments;
use super::span_util::{start, string_slice, Handle};

/// Go `ChatRequest`: request attributes known before the call. `None`
/// sampling fields are omitted (Go's `Has*` flags).
#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub provider: String,
    pub model: String,
    pub stream: bool,
    pub server_address: String,
    pub server_port: u16,
    pub max_tokens: i64,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<f64>,
    pub frequency_penalty: Option<f64>,
    pub presence_penalty: Option<f64>,
    pub seed: i64,
    pub stop_sequences: Vec<String>,
    pub choice_count: i64,
}

/// Go `ServerAddressFromURL`: host and port (0 when absent) of a base URL.
pub fn server_address_from_url(raw: &str) -> (String, u16) {
    let Ok(url) = reqwest::Url::parse(raw) else {
        return (String::new(), 0);
    };
    match url.host_str() {
        Some(h) if !h.is_empty() => (
            h.trim_start_matches('[').trim_end_matches(']').to_owned(),
            url.port().unwrap_or(0),
        ),
        _ => (String::new(), 0),
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct ChatUsage {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_creation: i64,
    reasoning: i64,
}

#[derive(Debug, Default)]
struct ChatState {
    ended: bool,
    finish_reasons: Vec<String>,
    usage: Option<ChatUsage>,
    err_type: String,
    first_chunk_at: Option<Instant>,
    prev_chunk_at: Option<Instant>,
    chunk_durations: Vec<f64>,
}

/// Go `ChatSpan`. Safe to share across tasks.
#[derive(Debug)]
pub struct ChatSpan {
    span: Handle,
    provider: String,
    model: String,
    started_at: Instant,
    capture_off: bool,
    state: Mutex<ChatState>,
}

/// Go `StartChat`.
pub fn start_chat(ctx: &Context, req: &ChatRequest) -> (Context, ChatSpan) {
    let name = if req.model.is_empty() {
        OPERATION_CHAT.to_owned()
    } else {
        format!("{OPERATION_CHAT} {}", req.model)
    };
    let mut attrs = vec![
        KeyValue::new(ATTR_OPERATION_NAME, OPERATION_CHAT),
        KeyValue::new(ATTR_PROVIDER_NAME, req.provider.clone()),
        KeyValue::new(ATTR_REQUEST_STREAM, req.stream),
    ];
    if !req.model.is_empty() {
        attrs.push(KeyValue::new(ATTR_REQUEST_MODEL, req.model.clone()));
    }
    if !req.server_address.is_empty() {
        attrs.push(KeyValue::new("server.address", req.server_address.clone()));
        if req.server_port > 0 {
            attrs.push(KeyValue::new("server.port", i64::from(req.server_port)));
        }
    }
    if req.max_tokens > 0 {
        attrs.push(KeyValue::new(ATTR_REQUEST_MAX_TOKENS, req.max_tokens));
    }
    for (key, value) in [
        (ATTR_REQUEST_TEMPERATURE, req.temperature),
        (ATTR_REQUEST_TOP_P, req.top_p),
        (ATTR_REQUEST_TOP_K, req.top_k),
        (ATTR_REQUEST_FREQUENCY_PENALTY, req.frequency_penalty),
        (ATTR_REQUEST_PRESENCE_PENALTY, req.presence_penalty),
    ] {
        if let Some(v) = value {
            attrs.push(KeyValue::new(key, v));
        }
    }
    if req.seed != 0 {
        attrs.push(KeyValue::new(ATTR_REQUEST_SEED, req.seed));
    }
    if !req.stop_sequences.is_empty() {
        attrs.push(string_slice(
            ATTR_REQUEST_STOP_SEQUENCES,
            &req.stop_sequences,
        ));
    }
    if req.choice_count > 0 && req.choice_count != 1 {
        attrs.push(KeyValue::new(ATTR_REQUEST_CHOICE_COUNT, req.choice_count));
    }
    attrs.extend(conversation_attribute(ctx));
    let (ctx, span) = start(ctx, name, SpanKind::Client, attrs);
    let capture_off = content_capture_off(&ctx);
    (
        ctx,
        ChatSpan {
            span,
            provider: req.provider.clone(),
            model: req.model.clone(),
            started_at: Instant::now(),
            capture_off,
            state: Mutex::default(),
        },
    )
}

impl ChatSpan {
    fn state(&self) -> std::sync::MutexGuard<'_, ChatState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn captures_content(&self) -> bool {
        !self.capture_off && is_content_capture_enabled()
    }

    /// Go `SetAttributes`.
    pub fn set_attributes(&self, attrs: Vec<KeyValue>) {
        self.span.set(attrs);
    }

    /// Go `SetResponseModel`.
    pub fn set_response_model(&self, model: &str) {
        if !model.is_empty() {
            self.span
                .set(vec![KeyValue::new(ATTR_RESPONSE_MODEL, model.to_owned())]);
        }
    }

    /// Go `SetResponseID`.
    pub fn set_response_id(&self, id: &str) {
        if !id.is_empty() {
            self.span
                .set(vec![KeyValue::new(ATTR_RESPONSE_ID, id.to_owned())]);
        }
    }

    /// Go `AddFinishReason`: deduplicated, in arrival order.
    pub fn add_finish_reason(&self, reason: &str) {
        if reason.is_empty() {
            return;
        }
        let mut st = self.state();
        if !st.finish_reasons.iter().any(|r| r == reason) {
            st.finish_reasons.push(reason.to_owned());
        }
    }

    /// Go `RecordUsage`: the last report wins.
    pub fn record_usage(
        &self,
        input: i64,
        output: i64,
        cache_read: i64,
        cache_creation: i64,
        reasoning: i64,
    ) {
        self.state().usage = Some(ChatUsage {
            input,
            output,
            cache_read,
            cache_creation,
            reasoning,
        });
    }

    /// Go `MarkChunk`: time to first chunk, then inter-chunk gaps.
    pub fn mark_chunk(&self) {
        let now = Instant::now();
        let mut st = self.state();
        match st.prev_chunk_at {
            None => st.first_chunk_at = Some(now),
            Some(prev) => {
                let gap = now.duration_since(prev).as_secs_f64();
                st.chunk_durations.push(gap);
            }
        }
        st.prev_chunk_at = Some(now);
    }

    /// Go `RecordError`.
    pub fn record_error(&self, err: &(dyn StdError + 'static), err_type: &str) {
        let err_type = self.span.record_error(err, err_type, self.capture_off);
        self.state().err_type = err_type;
    }

    /// Go `End`: span attributes, then the client metrics. Idempotent.
    pub fn end(&self) {
        let (finish_reasons, usage, err_type, first_chunk_at, chunk_durations) = {
            let mut st = self.state();
            if st.ended {
                return;
            }
            st.ended = true;
            (
                st.finish_reasons.clone(),
                st.usage,
                st.err_type.clone(),
                st.first_chunk_at,
                std::mem::take(&mut st.chunk_durations),
            )
        };
        let mut attrs = Vec::new();
        if !finish_reasons.is_empty() {
            attrs.push(string_slice(ATTR_RESPONSE_FINISH_REASONS, &finish_reasons));
        }
        let ttfc = first_chunk_at.map(|t| t.duration_since(self.started_at).as_secs_f64());
        if let Some(t) = ttfc {
            attrs.push(KeyValue::new(ATTR_RESPONSE_TIME_TO_FIRST_CHUNK, t));
        }
        if let Some(u) = usage {
            // Anthropic reports cached input separately; the semconv total
            // includes it.
            let mut input = u.input;
            if self.provider == PROVIDER_ANTHROPIC {
                input += u.cache_read + u.cache_creation;
            }
            attrs.push(KeyValue::new(ATTR_USAGE_INPUT_TOKENS, input));
            attrs.push(KeyValue::new(ATTR_USAGE_OUTPUT_TOKENS, u.output));
            for (key, v) in [
                (ATTR_USAGE_CACHE_READ_INPUT_TOKENS, u.cache_read),
                (ATTR_USAGE_CACHE_CREATION_INPUT_TOKENS, u.cache_creation),
                (ATTR_USAGE_REASONING_OUTPUT_TOKENS, u.reasoning),
            ] {
                if v > 0 {
                    attrs.push(KeyValue::new(key, v));
                }
            }
        }
        self.span.set(attrs);
        self.span.end();

        let inst = instruments();
        let mut common = vec![
            KeyValue::new(ATTR_OPERATION_NAME, OPERATION_CHAT),
            KeyValue::new(ATTR_PROVIDER_NAME, self.provider.clone()),
        ];
        if !self.model.is_empty() {
            common.push(KeyValue::new(ATTR_REQUEST_MODEL, self.model.clone()));
        }
        let mut duration_attrs = common.clone();
        if !err_type.is_empty() {
            duration_attrs.push(KeyValue::new("error.type", err_type));
        }
        inst.operation_duration
            .record(self.started_at.elapsed().as_secs_f64(), &duration_attrs);
        if let Some(t) = ttfc {
            inst.time_to_first_chunk.record(t, &common);
        }
        for d in chunk_durations {
            inst.time_per_chunk.record(d, &common);
        }
        if let Some(u) = usage {
            for (token_type, v) in [
                (TOKEN_TYPE_INPUT, u.input),
                (TOKEN_TYPE_OUTPUT, u.output),
                (TOKEN_TYPE_CACHE_READ, u.cache_read),
                (TOKEN_TYPE_CACHE_CREATION, u.cache_creation),
                (TOKEN_TYPE_REASONING, u.reasoning),
            ] {
                if v > 0 {
                    let mut a = common.clone();
                    a.push(KeyValue::new(ATTR_TOKEN_TYPE, token_type));
                    inst.token_usage.record(v as u64, &a);
                }
            }
        }
    }
}
