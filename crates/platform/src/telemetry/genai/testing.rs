//! Test support (Go `tracetest.SpanRecorder`): an in-memory tracer provider
//! for asserting GenAI spans without an OTel SDK. Install it with
//! [`install`]; it replaces the process-wide tracer provider, so callers
//! serialize the tests that use it.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use opentelemetry::trace::{
    SpanContext, SpanId, SpanKind, Status, TraceContextExt, TraceFlags, TraceId, TraceState,
};
use opentelemetry::{global, Context, InstrumentationScope, KeyValue, Value};

/// One finished or in-flight span.
#[derive(Debug, Clone)]
pub struct RecordedSpan {
    pub name: String,
    pub kind: SpanKind,
    pub span_id: SpanId,
    pub parent_span_id: SpanId,
    pub attributes: Vec<KeyValue>,
    pub status: Status,
    pub errors: Vec<String>,
    pub ended: usize,
}

impl RecordedSpan {
    /// The last value recorded for `key`.
    pub fn attr(&self, key: &str) -> Option<Value> {
        self.attributes
            .iter()
            .rev()
            .find(|kv| kv.key.as_str() == key)
            .map(|kv| kv.value.clone())
    }
}

/// The spans recorded since [`install`].
#[derive(Debug, Clone, Default)]
pub struct Recorder(Arc<Mutex<Vec<RecordedSpan>>>);

impl Recorder {
    pub fn spans(&self) -> Vec<RecordedSpan> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The single recorded span named `name`.
    pub fn span(&self, name: &str) -> RecordedSpan {
        let spans: Vec<RecordedSpan> = self
            .spans()
            .into_iter()
            .filter(|s| s.name == name)
            .collect();
        assert_eq!(spans.len(), 1, "spans named {name:?}: {spans:?}");
        spans[0].clone()
    }
}

/// Installs a fresh recorder as the global tracer provider.
pub fn install() -> Recorder {
    let recorder = Recorder::default();
    global::set_tracer_provider(Provider(recorder.clone()));
    recorder
}

#[derive(Debug, Clone)]
struct Provider(Recorder);

impl opentelemetry::trace::TracerProvider for Provider {
    type Tracer = RecordingTracer;

    fn tracer_with_scope(&self, _scope: InstrumentationScope) -> Self::Tracer {
        RecordingTracer(self.0.clone())
    }
}

#[derive(Debug, Clone)]
pub struct RecordingTracer(Recorder);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

impl opentelemetry::trace::Tracer for RecordingTracer {
    type Span = RecordingSpan;

    fn build_with_context(
        &self,
        builder: opentelemetry::trace::SpanBuilder,
        parent_cx: &Context,
    ) -> Self::Span {
        let parent = parent_cx.span().span_context().span_id();
        let span_id = SpanId::from(NEXT_ID.fetch_add(1, Ordering::Relaxed));
        let mut spans = (self.0).0.lock().unwrap_or_else(|e| e.into_inner());
        spans.push(RecordedSpan {
            name: builder.name.to_string(),
            kind: builder.span_kind.unwrap_or(SpanKind::Internal),
            span_id,
            parent_span_id: parent,
            attributes: builder.attributes.unwrap_or_default(),
            status: Status::Unset,
            errors: Vec::new(),
            ended: 0,
        });
        RecordingSpan {
            recorder: self.0.clone(),
            index: spans.len() - 1,
            context: SpanContext::new(
                TraceId::from(1u128),
                span_id,
                TraceFlags::SAMPLED,
                false,
                TraceState::default(),
            ),
        }
    }
}

#[derive(Debug)]
pub struct RecordingSpan {
    recorder: Recorder,
    index: usize,
    context: SpanContext,
}

impl RecordingSpan {
    fn with(&self, f: impl FnOnce(&mut RecordedSpan)) {
        let mut spans = self.recorder.0.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut spans[self.index]);
    }
}

impl opentelemetry::trace::Span for RecordingSpan {
    fn add_event_with_timestamp<T>(&mut self, name: T, _ts: SystemTime, attrs: Vec<KeyValue>)
    where
        T: Into<Cow<'static, str>>,
    {
        let name = name.into();
        if name == "exception" {
            let message = attrs
                .iter()
                .find(|kv| kv.key.as_str() == "exception.message")
                .map(|kv| kv.value.to_string())
                .unwrap_or_default();
            self.with(|s| s.errors.push(message));
        }
    }

    fn span_context(&self) -> &SpanContext {
        &self.context
    }

    fn is_recording(&self) -> bool {
        true
    }

    fn set_attribute(&mut self, attribute: KeyValue) {
        self.with(|s| s.attributes.push(attribute));
    }

    fn set_status(&mut self, status: Status) {
        self.with(|s| s.status = status);
    }

    fn update_name<T>(&mut self, new_name: T)
    where
        T: Into<Cow<'static, str>>,
    {
        let name = new_name.into().to_string();
        self.with(|s| s.name = name);
    }

    fn add_link(&mut self, _span_context: SpanContext, _attributes: Vec<KeyValue>) {}

    fn end_with_timestamp(&mut self, _timestamp: SystemTime) {
        self.with(|s| s.ended += 1);
    }
}
