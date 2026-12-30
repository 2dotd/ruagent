//! Port of docker-agent `pkg/ahphost/telemetry`: relays the host's logs,
//! traces and metrics to the clients that subscribe to its telemetry
//! channels, as `otlp/export*` notifications carrying OTLP/JSON payloads.
//!
//! Deviations (no OpenTelemetry SDK in the workspace):
//! - Go installs OTLP exporters whose transport (`relay.RoundTrip`) turns
//!   each protobuf export into a notification, re-encoded by `otlpJSON` +
//!   `hexIDs`. Here a `tracing` layer builds the OTLP/JSON log export, and
//!   API-level tracer/meter providers ([`otel`]) build the trace and metric
//!   exports directly, so there is no protobuf to re-encode.
//! - Go keeps an existing SDK tracer provider (`--otel`) and only adds a
//!   span processor; the Rust process never installs an SDK provider, so
//!   the relay always swaps in its own providers and restores the previous
//!   ones on stop (Go's other branch).
//! - Go swaps `slog.Default` for a tee of the previous handler and the OTel
//!   handler and restores it on stop. `tracing`'s global dispatcher is set
//!   once per process, so the relay installs [`log_layer`] as the global
//!   subscriber only when none is set yet, and the layer forwards to whichever
//!   relay is active. An embedder with its own subscriber composes
//!   [`log_layer`] into it.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opentelemetry::global::{self, GlobalTracerProvider};
use opentelemetry::metrics::MeterProvider;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context as LayerContext, Layer};

mod otel;

use super::protocol::hub::{Channel, Hub, HubError, ReduceOutcome};
use super::protocol::server::Server;
use super::types::common::URI;
use super::types::gen_state::{EmptyState, SnapshotState, TelemetryCapabilities};
use super::types::StateAction;

pub const LOGS_CHANNEL: &str = "ahp-otlp://logs";
pub const TRACES_CHANNEL: &str = "ahp-otlp://traces";
pub const METRICS_CHANNEL: &str = "ahp-otlp://metrics";

const APP_NAME: &str = "docker-agent";

/// Go `flushTimeout` has no counterpart: the last export is synchronous.
/// Records past this many per interval are dropped, so a log storm cannot
/// grow the buffer without bound.
const MAX_BUFFERED_RECORDS: usize = 4096;

/// The relay the global layer currently feeds.
fn active() -> &'static Mutex<Option<Arc<Buffer>>> {
    static ACTIVE: OnceLock<Mutex<Option<Arc<Buffer>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

#[derive(Default)]
struct Buffer {
    records: Mutex<Vec<Value>>,
}

/// Go `Relay`.
pub struct Relay {
    capabilities: TelemetryCapabilities,
    hub: Arc<Hub>,
    buffer: Arc<Buffer>,
    /// Spans and metrics of the relay's OTel providers.
    signals: Arc<otel::Signals>,
    /// Go `restore`: the providers to put back on stop; taken once.
    restore: Mutex<Option<(GlobalTracerProvider, Arc<dyn MeterProvider + Send + Sync>)>>,
    stop: CancellationToken,
}

/// Go `signalChannel`: its signals are notifications, so it has no state.
struct SignalChannel;

impl Channel for SignalChannel {
    fn snapshot(&self) -> SnapshotState {
        SnapshotState::EmptyState(EmptyState {})
    }

    fn reduce(&self, _action: &StateAction) -> ReduceOutcome {
        ReduceOutcome::OutOfScope
    }
}

/// Go `Start`: registers the telemetry channels and exports the logs, every
/// `interval`, to the logs channel's subscribers.
pub fn start(hub: Arc<Hub>, interval: Duration) -> Result<Arc<Relay>, HubError> {
    hub.r#do(|tx| {
        for uri in [LOGS_CHANNEL, TRACES_CHANNEL, METRICS_CHANNEL] {
            tx.add(URI::from(uri), Arc::new(SignalChannel))?;
        }
        Ok::<(), HubError>(())
    })?;
    let buffer = Arc::new(Buffer::default());
    let mut capabilities = TelemetryCapabilities::default();
    if install_global_layer() {
        capabilities.logs = Some(LOGS_CHANNEL.into());
    }
    *active().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&buffer));
    let signals = Arc::new(otel::Signals::default());
    let previous_meter = global::meter_provider();
    let previous_tracer =
        global::set_tracer_provider(otel::RelayTracerProvider(Arc::clone(&signals)));
    global::set_meter_provider(otel::RelayMeterProvider(Arc::clone(&signals)));
    capabilities.traces = Some(TRACES_CHANNEL.into());
    capabilities.metrics = Some(METRICS_CHANNEL.into());
    let relay = Arc::new(Relay {
        capabilities,
        hub,
        buffer,
        signals,
        restore: Mutex::new(Some((previous_tracer, previous_meter))),
        stop: CancellationToken::new(),
    });
    if tokio::runtime::Handle::try_current().is_ok() {
        let worker = Arc::clone(&relay);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = worker.stop.cancelled() => return,
                    _ = ticker.tick() => worker.flush(),
                }
            }
        });
    }
    Ok(relay)
}

impl Relay {
    /// Go `Register`: lists the channels in every initialize result, and
    /// flushes the relay at shutdown.
    pub fn register(self: &Arc<Self>, server: &Server) {
        let capabilities = self.capabilities.clone();
        server.on_initialize(move |r| r.telemetry = Some(capabilities.clone()));
        let relay = Arc::clone(self);
        server.on_close(move || relay.stop());
    }

    /// The channels `initialize` advertises.
    pub fn capabilities(&self) -> &TelemetryCapabilities {
        &self.capabilities
    }

    /// Go `Stop`: detaches the relay and flushes what is left.
    pub fn stop(&self) {
        self.stop.cancel();
        {
            let mut current = active().lock().unwrap_or_else(|e| e.into_inner());
            if current
                .as_ref()
                .is_some_and(|b| Arc::ptr_eq(b, &self.buffer))
            {
                *current = None;
            }
        }
        if let Some((tracer, meter)) = self
            .restore
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            global::set_meter_provider(otel::PreviousMeterProvider(meter));
            global::set_tracer_provider(tracer);
        }
        self.flush();
    }

    /// Go `relay.RoundTrip` per signal: an export without subscribers is
    /// dropped.
    fn flush(&self) {
        self.flush_logs();
        if let Some(scope_spans) = self.signals.take_scope_spans() {
            let channel = URI::from(TRACES_CHANNEL);
            if self.hub.subscribed(&channel) {
                let payload = json!({"resourceSpans": [{
                    "resource": resource(),
                    "scopeSpans": scope_spans,
                }]});
                self.hub.notify(
                    channel.clone(),
                    "otlp/exportTraces",
                    json!({"channel": channel, "payload": payload}),
                );
            }
        }
        let channel = URI::from(METRICS_CHANNEL);
        if self.hub.subscribed(&channel) {
            if let Some(scope_metrics) = self.signals.collect_scope_metrics() {
                let payload = json!({"resourceMetrics": [{
                    "resource": resource(),
                    "scopeMetrics": scope_metrics,
                }]});
                self.hub.notify(
                    channel.clone(),
                    "otlp/exportMetrics",
                    json!({"channel": channel, "payload": payload}),
                );
            }
        }
    }

    fn flush_logs(&self) {
        let records = std::mem::take(
            &mut *self
                .buffer
                .records
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        if records.is_empty() {
            return;
        }
        let channel = URI::from(LOGS_CHANNEL);
        if !self.hub.subscribed(&channel) {
            return;
        }
        let payload = export_logs_request(records);
        self.hub.notify(
            channel.clone(),
            "otlp/exportLogs",
            json!({"channel": channel, "payload": payload}),
        );
    }
}

/// An OTLP/JSON `ExportLogsServiceRequest` (enums as numbers, as Go's
/// `protojson.MarshalOptions{UseEnumNumbers: true}`).
fn export_logs_request(records: Vec<Value>) -> Value {
    json!({
        "resourceLogs": [{
            "resource": resource(),
            "scopeLogs": [{
                "scope": {"name": APP_NAME},
                "logRecords": records,
            }],
        }],
    })
}

/// Go's `resource.NewSchemaless(service.name, service.version)`.
fn resource() -> Value {
    json!({"attributes": [
        string_attribute("service.name", APP_NAME),
        string_attribute("service.version", env!("CARGO_PKG_VERSION")),
    ]})
}

fn string_attribute(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

/// Go `severity`: OTel severity numbers (Debug 5, Info 9, Warn 13, Error 17).
fn severity(level: &Level) -> (u8, &'static str) {
    match *level {
        Level::ERROR => (17, "ERROR"),
        Level::WARN => (13, "WARN"),
        Level::INFO => (9, "INFO"),
        _ => (5, "DEBUG"),
    }
}

/// Installs [`log_layer`] as the process subscriber unless one is set.
fn install_global_layer() -> bool {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    *INSTALLED.get_or_init(|| {
        use tracing_subscriber::layer::SubscriberExt;
        let subscriber = tracing_subscriber::registry().with(log_layer());
        tracing::subscriber::set_global_default(subscriber).is_ok()
    })
}

/// Go `otelHandler`: emits `tracing` events (info and above) as OTLP log
/// records to the active relay.
pub fn log_layer() -> RelayLayer {
    RelayLayer
}

pub struct RelayLayer;

impl<S: Subscriber> Layer<S> for RelayLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: LayerContext<'_, S>) {
        let level = event.metadata().level();
        // Go `otelHandler.Enabled`: level >= Info.
        if *level > Level::INFO {
            return;
        }
        let Some(buffer) = active().lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return;
        };
        let mut visitor = Fields::default();
        event.record(&mut visitor);
        let (number, text) = severity(level);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
            .to_string();
        let record = json!({
            "timeUnixNano": now,
            "observedTimeUnixNano": now,
            "severityNumber": number,
            "severityText": text,
            "body": {"stringValue": visitor.message},
            "attributes": visitor.attributes,
        });
        let mut records = buffer.records.lock().unwrap_or_else(|e| e.into_inner());
        if records.len() < MAX_BUFFERED_RECORDS {
            records.push(record);
        }
    }
}

/// Go `otelHandler.Handle`'s attribute loop: every value as a string.
#[derive(Default)]
struct Fields {
    message: String,
    attributes: Vec<Value>,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.attributes.push(string_attribute(field.name(), value));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let text = format!("{value:?}");
        if field.name() == "message" {
            self.message = text;
        } else {
            self.attributes.push(string_attribute(field.name(), &text));
        }
    }
}
