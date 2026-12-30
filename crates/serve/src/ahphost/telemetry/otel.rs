//! The traces and metrics half of Go `telemetry.Start`: OpenTelemetry API
//! providers that buffer finished spans and aggregate measurements, which the
//! relay exports as OTLP/JSON `otlp/exportTraces` / `otlp/exportMetrics`
//! payloads.
//!
//! Go installs SDK tracer/meter providers whose OTLP exporters post protobuf
//! to the relay transport (`relay.RoundTrip`), which re-encodes it as
//! OTLP/JSON (`otlpJSON`, `hexIDs`). The workspace has the OTel API but no
//! SDK, so these providers build the same OTLP/JSON directly: enums as
//! numbers, IDs in hex, 64-bit integers as strings (protojson's mapping).
//! Metrics use the Go SDK defaults: cumulative temporality and the default
//! explicit histogram bounds. Observable (callback) instruments stay no-ops:
//! nothing in the workspace registers one.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use opentelemetry::metrics::{
    Counter, Gauge, Histogram, HistogramBuilder, InstrumentBuilder, InstrumentProvider, Meter,
    MeterProvider, SyncInstrument, UpDownCounter,
};
use opentelemetry::trace::{
    Link, SpanContext, SpanId, SpanKind, Status, TraceContextExt, TraceFlags, TraceId, TraceState,
};
use opentelemetry::{Array, InstrumentationScope, KeyValue, Value as OtelValue};
use serde_json::{json, Value};

/// Finished spans kept between exports; later ones are dropped, so a span
/// storm cannot grow the buffer without bound.
const MAX_BUFFERED_SPANS: usize = 4096;

/// Go SDK `DefaultAggregationSelector`'s explicit bucket boundaries.
const DEFAULT_HISTOGRAM_BOUNDS: [f64; 15] = [
    0.0, 5.0, 10.0, 25.0, 50.0, 75.0, 100.0, 250.0, 500.0, 750.0, 1000.0, 2500.0, 5000.0, 7500.0,
    10000.0,
];

fn unix_nanos(t: SystemTime) -> String {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default()
        .to_string()
}

/// OTLP/JSON `AnyValue`.
fn any_value(v: &OtelValue) -> Value {
    match v {
        OtelValue::Bool(b) => json!({"boolValue": b}),
        OtelValue::I64(i) => json!({"intValue": i.to_string()}),
        OtelValue::F64(f) => json!({"doubleValue": f}),
        OtelValue::String(s) => json!({"stringValue": s.as_str()}),
        OtelValue::Array(a) => {
            let values: Vec<Value> = match a {
                Array::Bool(v) => v.iter().map(|b| json!({"boolValue": b})).collect(),
                Array::I64(v) => v
                    .iter()
                    .map(|i| json!({"intValue": i.to_string()}))
                    .collect(),
                Array::F64(v) => v.iter().map(|f| json!({"doubleValue": f})).collect(),
                Array::String(v) => v
                    .iter()
                    .map(|s| json!({"stringValue": s.as_str()}))
                    .collect(),
                _ => Vec::new(),
            };
            json!({"arrayValue": {"values": values}})
        }
        _ => json!({"stringValue": v.to_string()}),
    }
}

fn attributes(kvs: &[KeyValue]) -> Vec<Value> {
    kvs.iter()
        .map(|kv| json!({"key": kv.key.as_str(), "value": any_value(&kv.value)}))
        .collect()
}

/// An instrumentation scope as OTLP groups by it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Scope {
    name: String,
    version: String,
}

impl Scope {
    fn of(scope: &InstrumentationScope) -> Arc<Self> {
        Arc::new(Self {
            name: scope.name().to_string(),
            version: scope.version().unwrap_or_default().to_string(),
        })
    }

    fn json(&self) -> Value {
        let mut scope = json!({"name": self.name});
        if !self.version.is_empty() {
            scope["version"] = json!(self.version);
        }
        scope
    }
}

/// What the relay's providers collect for one export interval.
#[derive(Default)]
pub(super) struct Signals {
    spans: Mutex<Vec<(Arc<Scope>, Value)>>,
    instruments: Mutex<Vec<Arc<Instrument>>>,
}

impl Signals {
    /// The finished spans since the last call, as an
    /// `ExportTraceServiceRequest`'s `scopeSpans`; `None` when there are none.
    pub(super) fn take_scope_spans(&self) -> Option<Vec<Value>> {
        let spans = std::mem::take(&mut *self.spans.lock().unwrap_or_else(|e| e.into_inner()));
        if spans.is_empty() {
            return None;
        }
        let mut grouped: Vec<(Arc<Scope>, Vec<Value>)> = Vec::new();
        for (scope, span) in spans {
            match grouped.iter_mut().find(|(s, _)| *s == scope) {
                Some((_, list)) => list.push(span),
                None => grouped.push((scope, vec![span])),
            }
        }
        Some(
            grouped
                .into_iter()
                .map(|(scope, spans)| json!({"scope": scope.json(), "spans": spans}))
                .collect(),
        )
    }

    /// Every instrument with data points, cumulative, as an
    /// `ExportMetricsServiceRequest`'s `scopeMetrics`; `None` when nothing
    /// was recorded yet.
    pub(super) fn collect_scope_metrics(&self) -> Option<Vec<Value>> {
        let now = unix_nanos(SystemTime::now());
        let instruments = self
            .instruments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut grouped: Vec<(Arc<Scope>, Vec<Value>)> = Vec::new();
        for instrument in instruments {
            let Some(metric) = instrument.collect(&now) else {
                continue;
            };
            match grouped.iter_mut().find(|(s, _)| *s == instrument.scope) {
                Some((_, list)) => list.push(metric),
                None => grouped.push((Arc::clone(&instrument.scope), vec![metric])),
            }
        }
        if grouped.is_empty() {
            return None;
        }
        Some(
            grouped
                .into_iter()
                .map(|(scope, metrics)| json!({"scope": scope.json(), "metrics": metrics}))
                .collect(),
        )
    }
}

// ---- traces ---------------------------------------------------------------

/// Go `sdktrace.NewTracerProvider(… WithSpanProcessor(batch))` feeding the
/// relay.
#[derive(Clone)]
pub(super) struct RelayTracerProvider(pub(super) Arc<Signals>);

impl opentelemetry::trace::TracerProvider for RelayTracerProvider {
    type Tracer = RelayTracer;

    fn tracer_with_scope(&self, scope: InstrumentationScope) -> RelayTracer {
        RelayTracer {
            signals: Arc::clone(&self.0),
            scope: Scope::of(&scope),
        }
    }
}

pub(super) struct RelayTracer {
    signals: Arc<Signals>,
    scope: Arc<Scope>,
}

fn random_trace_id() -> TraceId {
    TraceId::from(uuid::Uuid::new_v4().as_u128())
}

fn random_span_id() -> SpanId {
    loop {
        let id = uuid::Uuid::new_v4().as_u64_pair().0;
        if id != 0 {
            return SpanId::from(id);
        }
    }
}

impl opentelemetry::trace::Tracer for RelayTracer {
    type Span = RelaySpan;

    fn build_with_context(
        &self,
        builder: opentelemetry::trace::SpanBuilder,
        parent_cx: &opentelemetry::Context,
    ) -> RelaySpan {
        let parent = parent_cx.span().span_context().clone();
        let (trace_id, parent_span_id) = if parent.is_valid() {
            (parent.trace_id(), parent.span_id())
        } else {
            (
                builder.trace_id.unwrap_or_else(random_trace_id),
                SpanId::INVALID,
            )
        };
        let span_id = builder.span_id.unwrap_or_else(random_span_id);
        RelaySpan {
            signals: Arc::clone(&self.signals),
            scope: Arc::clone(&self.scope),
            context: SpanContext::new(
                trace_id,
                span_id,
                TraceFlags::SAMPLED,
                false,
                TraceState::default(),
            ),
            data: Some(SpanData {
                name: builder.name,
                kind: builder.span_kind.unwrap_or(SpanKind::Internal),
                parent_span_id,
                start: builder.start_time.unwrap_or_else(SystemTime::now),
                attributes: builder.attributes.unwrap_or_default(),
                events: builder
                    .events
                    .unwrap_or_default()
                    .into_iter()
                    .map(|e| (e.name, e.timestamp, e.attributes))
                    .collect(),
                links: builder.links.unwrap_or_default(),
                status: builder.status,
            }),
        }
    }
}

struct SpanData {
    name: Cow<'static, str>,
    kind: SpanKind,
    parent_span_id: SpanId,
    start: SystemTime,
    attributes: Vec<KeyValue>,
    events: Vec<(Cow<'static, str>, SystemTime, Vec<KeyValue>)>,
    links: Vec<Link>,
    status: Status,
}

pub(super) struct RelaySpan {
    signals: Arc<Signals>,
    scope: Arc<Scope>,
    context: SpanContext,
    /// `None` once ended.
    data: Option<SpanData>,
}

/// OTLP `Span.SpanKind` numbers.
fn kind_number(kind: &SpanKind) -> u8 {
    match kind {
        SpanKind::Internal => 1,
        SpanKind::Server => 2,
        SpanKind::Client => 3,
        SpanKind::Producer => 4,
        SpanKind::Consumer => 5,
    }
}

impl RelaySpan {
    fn finish(&mut self, end: SystemTime) {
        let Some(data) = self.data.take() else {
            return;
        };
        let mut span = json!({
            "traceId": format!("{:032x}", self.context.trace_id()),
            "spanId": format!("{:016x}", self.context.span_id()),
            "name": data.name,
            "kind": kind_number(&data.kind),
            "startTimeUnixNano": unix_nanos(data.start),
            "endTimeUnixNano": unix_nanos(end),
        });
        if data.parent_span_id != SpanId::INVALID {
            span["parentSpanId"] = json!(format!("{:016x}", data.parent_span_id));
        }
        if !data.attributes.is_empty() {
            span["attributes"] = json!(attributes(&data.attributes));
        }
        if !data.events.is_empty() {
            span["events"] = json!(data
                .events
                .iter()
                .map(|(name, at, attrs)| json!({
                    "timeUnixNano": unix_nanos(*at),
                    "name": name,
                    "attributes": attributes(attrs),
                }))
                .collect::<Vec<_>>());
        }
        if !data.links.is_empty() {
            span["links"] = json!(data
                .links
                .iter()
                .map(|l| json!({
                    "traceId": format!("{:032x}", l.span_context.trace_id()),
                    "spanId": format!("{:016x}", l.span_context.span_id()),
                    "attributes": attributes(&l.attributes),
                }))
                .collect::<Vec<_>>());
        }
        span["status"] = match &data.status {
            Status::Unset => json!({}),
            Status::Ok => json!({"code": 1}),
            Status::Error { description } => json!({"code": 2, "message": description}),
        };
        let mut spans = self.signals.spans.lock().unwrap_or_else(|e| e.into_inner());
        if spans.len() < MAX_BUFFERED_SPANS {
            spans.push((Arc::clone(&self.scope), span));
        }
    }
}

impl opentelemetry::trace::Span for RelaySpan {
    fn add_event_with_timestamp<T>(&mut self, name: T, timestamp: SystemTime, attrs: Vec<KeyValue>)
    where
        T: Into<Cow<'static, str>>,
    {
        if let Some(data) = &mut self.data {
            data.events.push((name.into(), timestamp, attrs));
        }
    }

    fn span_context(&self) -> &SpanContext {
        &self.context
    }

    fn is_recording(&self) -> bool {
        self.data.is_some()
    }

    fn set_attribute(&mut self, attribute: KeyValue) {
        if let Some(data) = &mut self.data {
            data.attributes.push(attribute);
        }
    }

    fn set_status(&mut self, status: Status) {
        if let Some(data) = &mut self.data {
            // Ok is final; Unset never overrides (OTel spec, as the SDK does).
            match (&data.status, &status) {
                (Status::Ok, _) | (_, Status::Unset) => {}
                _ => data.status = status,
            }
        }
    }

    fn update_name<T>(&mut self, new_name: T)
    where
        T: Into<Cow<'static, str>>,
    {
        if let Some(data) = &mut self.data {
            data.name = new_name.into();
        }
    }

    fn add_link(&mut self, span_context: SpanContext, attributes: Vec<KeyValue>) {
        if let Some(data) = &mut self.data {
            data.links.push(Link::new(span_context, attributes, 0));
        }
    }

    fn end_with_timestamp(&mut self, timestamp: SystemTime) {
        self.finish(timestamp);
    }
}

impl Drop for RelaySpan {
    /// The Rust SDK ends a span on drop; so does the relay.
    fn drop(&mut self) {
        self.finish(SystemTime::now());
    }
}

// ---- metrics --------------------------------------------------------------

/// Go `sdkmetric.NewMeterProvider(… WithReader(periodic))` feeding the relay.
#[derive(Clone)]
pub(super) struct RelayMeterProvider(pub(super) Arc<Signals>);

impl MeterProvider for RelayMeterProvider {
    fn meter_with_scope(&self, scope: InstrumentationScope) -> Meter {
        Meter::new(Arc::new(RelayInstruments {
            signals: Arc::clone(&self.0),
            scope: Scope::of(&scope),
        }))
    }
}

/// The process's previous meter provider, restored when the relay stops.
pub(super) struct PreviousMeterProvider(pub(super) Arc<dyn MeterProvider + Send + Sync>);

impl MeterProvider for PreviousMeterProvider {
    fn meter_with_scope(&self, scope: InstrumentationScope) -> Meter {
        self.0.meter_with_scope(scope)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Sum { monotonic: bool },
    Gauge,
    Histogram,
}

/// One aggregated attribute set.
struct Point {
    attributes: Vec<Value>,
    start: String,
    /// Sum or last gauge value; histogram sum.
    value: f64,
    count: u64,
    min: f64,
    max: f64,
    buckets: Vec<u64>,
}

struct Instrument {
    scope: Arc<Scope>,
    name: String,
    description: String,
    unit: String,
    kind: Kind,
    integer: bool,
    bounds: Vec<f64>,
    points: Mutex<HashMap<String, Point>>,
}

impl Instrument {
    fn record(&self, value: f64, attrs: &[KeyValue]) {
        if self.kind == (Kind::Sum { monotonic: true }) && value < 0.0 {
            return;
        }
        let mut sorted: Vec<&KeyValue> = attrs.iter().collect();
        sorted.sort_by(|a, b| a.key.as_str().cmp(b.key.as_str()));
        let key = sorted
            .iter()
            .map(|kv| format!("{}={}", kv.key.as_str(), kv.value))
            .collect::<Vec<_>>()
            .join("\u{1f}");
        let mut points = self.points.lock().unwrap_or_else(|e| e.into_inner());
        let point = points.entry(key).or_insert_with(|| Point {
            attributes: sorted
                .iter()
                .map(|kv| json!({"key": kv.key.as_str(), "value": any_value(&kv.value)}))
                .collect(),
            start: unix_nanos(SystemTime::now()),
            value: 0.0,
            count: 0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            buckets: vec![0; self.bounds.len() + 1],
        });
        match self.kind {
            Kind::Sum { .. } => point.value += value,
            Kind::Gauge => point.value = value,
            Kind::Histogram => {
                point.value += value;
                point.min = point.min.min(value);
                point.max = point.max.max(value);
                let bucket = self
                    .bounds
                    .iter()
                    .position(|b| value <= *b)
                    .unwrap_or(self.bounds.len());
                point.buckets[bucket] += 1;
            }
        }
        point.count += 1;
    }

    fn number(&self, v: f64) -> (&'static str, Value) {
        if self.integer {
            ("asInt", json!((v as i64).to_string()))
        } else {
            ("asDouble", json!(v))
        }
    }

    fn collect(&self, now: &str) -> Option<Value> {
        let points = self.points.lock().unwrap_or_else(|e| e.into_inner());
        if points.is_empty() {
            return None;
        }
        let data_points: Vec<Value> = points
            .values()
            .map(|p| {
                let mut dp = json!({
                    "attributes": p.attributes,
                    "startTimeUnixNano": p.start,
                    "timeUnixNano": now,
                });
                match self.kind {
                    Kind::Sum { .. } | Kind::Gauge => {
                        let (field, value) = self.number(p.value);
                        dp[field] = value;
                    }
                    Kind::Histogram => {
                        dp["count"] = json!(p.count.to_string());
                        dp["sum"] = json!(p.value);
                        dp["bucketCounts"] =
                            json!(p.buckets.iter().map(u64::to_string).collect::<Vec<_>>());
                        dp["explicitBounds"] = json!(self.bounds);
                        dp["min"] = json!(p.min);
                        dp["max"] = json!(p.max);
                    }
                }
                dp
            })
            .collect();
        let mut metric = json!({"name": self.name});
        if !self.description.is_empty() {
            metric["description"] = json!(self.description);
        }
        if !self.unit.is_empty() {
            metric["unit"] = json!(self.unit);
        }
        // AGGREGATION_TEMPORALITY_CUMULATIVE.
        match self.kind {
            Kind::Sum { monotonic } => {
                metric["sum"] = json!({
                    "dataPoints": data_points,
                    "aggregationTemporality": 2,
                    "isMonotonic": monotonic,
                });
            }
            Kind::Gauge => metric["gauge"] = json!({"dataPoints": data_points}),
            Kind::Histogram => {
                metric["histogram"] = json!({
                    "dataPoints": data_points,
                    "aggregationTemporality": 2,
                });
            }
        }
        Some(metric)
    }
}

/// A recording handle over one [`Instrument`].
struct Handle(Arc<Instrument>);

macro_rules! sync_instrument {
    ($($t:ty),*) => {$(
        impl SyncInstrument<$t> for Handle {
            fn measure(&self, measurement: $t, attributes: &[KeyValue]) {
                self.0.record(measurement as f64, attributes);
            }
        }
    )*};
}
sync_instrument!(u64, i64, f64);

struct RelayInstruments {
    signals: Arc<Signals>,
    scope: Arc<Scope>,
}

impl RelayInstruments {
    fn register(
        &self,
        name: &str,
        description: Option<&Cow<'static, str>>,
        unit: Option<&Cow<'static, str>>,
        kind: Kind,
        integer: bool,
        bounds: Option<&Vec<f64>>,
    ) -> Arc<Handle> {
        let mut instruments = self
            .signals
            .instruments
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The SDK hands out the same stream for a repeated identity.
        if let Some(existing) = instruments
            .iter()
            .find(|i| i.scope == self.scope && i.name == name && i.kind == kind)
        {
            return Arc::new(Handle(Arc::clone(existing)));
        }
        let instrument = Arc::new(Instrument {
            scope: Arc::clone(&self.scope),
            name: name.to_string(),
            description: description.map(|d| d.to_string()).unwrap_or_default(),
            unit: unit.map(|u| u.to_string()).unwrap_or_default(),
            kind,
            integer,
            bounds: if kind == Kind::Histogram {
                bounds
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_HISTOGRAM_BOUNDS.to_vec())
            } else {
                Vec::new()
            },
            points: Mutex::new(HashMap::new()),
        });
        instruments.push(Arc::clone(&instrument));
        Arc::new(Handle(instrument))
    }

    fn sync<T>(&self, b: &InstrumentBuilder<'_, T>, kind: Kind, integer: bool) -> Arc<Handle> {
        self.register(
            &b.name,
            b.description.as_ref(),
            b.unit.as_ref(),
            kind,
            integer,
            None,
        )
    }

    fn histogram<T>(&self, b: &HistogramBuilder<'_, T>, integer: bool) -> Arc<Handle> {
        self.register(
            &b.name,
            b.description.as_ref(),
            b.unit.as_ref(),
            Kind::Histogram,
            integer,
            b.boundaries.as_ref(),
        )
    }
}

const MONOTONIC: Kind = Kind::Sum { monotonic: true };
const NON_MONOTONIC: Kind = Kind::Sum { monotonic: false };

impl InstrumentProvider for RelayInstruments {
    fn u64_counter(&self, b: InstrumentBuilder<'_, Counter<u64>>) -> Counter<u64> {
        Counter::new(self.sync(&b, MONOTONIC, true))
    }
    fn f64_counter(&self, b: InstrumentBuilder<'_, Counter<f64>>) -> Counter<f64> {
        Counter::new(self.sync(&b, MONOTONIC, false))
    }
    fn i64_up_down_counter(
        &self,
        b: InstrumentBuilder<'_, UpDownCounter<i64>>,
    ) -> UpDownCounter<i64> {
        UpDownCounter::new(self.sync(&b, NON_MONOTONIC, true))
    }
    fn f64_up_down_counter(
        &self,
        b: InstrumentBuilder<'_, UpDownCounter<f64>>,
    ) -> UpDownCounter<f64> {
        UpDownCounter::new(self.sync(&b, NON_MONOTONIC, false))
    }
    fn u64_gauge(&self, b: InstrumentBuilder<'_, Gauge<u64>>) -> Gauge<u64> {
        Gauge::new(self.sync(&b, Kind::Gauge, true))
    }
    fn f64_gauge(&self, b: InstrumentBuilder<'_, Gauge<f64>>) -> Gauge<f64> {
        Gauge::new(self.sync(&b, Kind::Gauge, false))
    }
    fn i64_gauge(&self, b: InstrumentBuilder<'_, Gauge<i64>>) -> Gauge<i64> {
        Gauge::new(self.sync(&b, Kind::Gauge, true))
    }
    fn f64_histogram(&self, b: HistogramBuilder<'_, Histogram<f64>>) -> Histogram<f64> {
        Histogram::new(self.histogram(&b, false))
    }
    fn u64_histogram(&self, b: HistogramBuilder<'_, Histogram<u64>>) -> Histogram<u64> {
        Histogram::new(self.histogram(&b, true))
    }
}
