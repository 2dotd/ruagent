//! Port of `pkg/telemetry/genai/embedding.go`: the `embeddings {model}`
//! CLIENT span and its metrics.

use std::error::Error as StdError;
use std::sync::Mutex;
use std::time::Instant;

use opentelemetry::trace::SpanKind;
use opentelemetry::KeyValue;
use ruagent_core::Context;

use super::attrs::*;
use super::context::conversation_attribute;
use super::metrics::instruments;
use super::span_util::{start, string_slice, Handle};

/// Go `EmbeddingRequest`.
#[derive(Debug, Clone, Default)]
pub struct EmbeddingRequest {
    pub provider: String,
    pub model: String,
    pub batch_size: usize,
    pub encoding_formats: Vec<String>,
}

#[derive(Debug, Default)]
struct State {
    ended: bool,
    input_tokens: i64,
    dimensions: usize,
    err_type: String,
}

/// Go `EmbeddingSpan`.
#[derive(Debug)]
pub struct EmbeddingSpan {
    span: Handle,
    provider: String,
    model: String,
    started_at: Instant,
    state: Mutex<State>,
}

/// Go `StartEmbedding`.
pub fn start_embedding(ctx: &Context, req: &EmbeddingRequest) -> (Context, EmbeddingSpan) {
    let name = if req.model.is_empty() {
        OPERATION_EMBEDDINGS.to_owned()
    } else {
        format!("{OPERATION_EMBEDDINGS} {}", req.model)
    };
    let mut attrs = vec![
        KeyValue::new(ATTR_OPERATION_NAME, OPERATION_EMBEDDINGS),
        KeyValue::new(ATTR_PROVIDER_NAME, req.provider.clone()),
    ];
    if !req.model.is_empty() {
        attrs.push(KeyValue::new(ATTR_REQUEST_MODEL, req.model.clone()));
    }
    if req.batch_size > 1 {
        attrs.push(KeyValue::new(
            "cagent.embeddings.batch_size",
            req.batch_size as i64,
        ));
    }
    if !req.encoding_formats.is_empty() {
        attrs.push(string_slice(
            ATTR_REQUEST_ENCODING_FORMATS,
            &req.encoding_formats,
        ));
    }
    attrs.extend(conversation_attribute(ctx));
    let (ctx, span) = start(ctx, name, SpanKind::Client, attrs);
    (
        ctx,
        EmbeddingSpan {
            span,
            provider: req.provider.clone(),
            model: req.model.clone(),
            started_at: Instant::now(),
            state: Mutex::default(),
        },
    )
}

impl EmbeddingSpan {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_input_tokens(&self, n: i64) {
        self.state().input_tokens = n;
    }

    pub fn set_dimensions(&self, d: usize) {
        self.state().dimensions = d;
    }

    /// Go `RecordError` (always records the error text, like Go).
    pub fn record_error(&self, err: &(dyn StdError + 'static), err_type: &str) {
        let err_type = self.span.record_error(err, err_type, false);
        self.state().err_type = err_type;
    }

    /// Go `End`. Idempotent.
    pub fn end(&self) {
        let (input_tokens, dimensions, err_type) = {
            let mut st = self.state();
            if st.ended {
                return;
            }
            st.ended = true;
            (st.input_tokens, st.dimensions, st.err_type.clone())
        };
        let mut attrs = Vec::new();
        if input_tokens > 0 {
            attrs.push(KeyValue::new(ATTR_USAGE_INPUT_TOKENS, input_tokens));
        }
        if dimensions > 0 {
            attrs.push(KeyValue::new(
                ATTR_EMBEDDINGS_DIMENSION_COUNT,
                dimensions as i64,
            ));
        }
        self.span.set(attrs);
        self.span.end();

        let inst = instruments();
        let mut common = vec![
            KeyValue::new(ATTR_OPERATION_NAME, OPERATION_EMBEDDINGS),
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
        if input_tokens > 0 {
            common.push(KeyValue::new(ATTR_TOKEN_TYPE, TOKEN_TYPE_INPUT));
            inst.token_usage.record(input_tokens as u64, &common);
        }
    }
}
