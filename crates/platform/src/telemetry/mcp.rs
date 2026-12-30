//! Port of `pkg/telemetry/mcp`: MCP semantic-convention spans
//! (`StartClient`/`StartServer`), the `mcp.{client,server}.operation.duration`
//! histograms, `_meta` trace-context propagation and the conversation ID.
//!
//! Like `genai`, the active OTel context rides the Rust `Context` as
//! [`OtelParent`], and the conversation ID is the typed `genai` value with
//! W3C baggage as a fallback.

use std::error::Error as StdError;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use opentelemetry::baggage::BaggageExt;
use opentelemetry::global;
use opentelemetry::metrics::Histogram;
use opentelemetry::propagation::{Extractor, Injector};
use opentelemetry::trace::SpanKind;
use opentelemetry::KeyValue;
use ruagent_core::Context;
use serde_json::{Map, Value};

use super::genai::context::{conversation_id_from_context, parent, OtelParent};
use super::genai::span_util::{start_with_tracer, Handle};

pub const ATTR_METHOD_NAME: &str = "mcp.method.name";
pub const ATTR_PROTOCOL_VERSION: &str = "mcp.protocol.version";
pub const ATTR_RESOURCE_URI: &str = "mcp.resource.uri";
pub const ATTR_SESSION_ID: &str = "mcp.session.id";
pub const ATTR_JSONRPC_REQUEST_ID: &str = "jsonrpc.request.id";
pub const ATTR_JSONRPC_PROTOCOL_VERSION: &str = "jsonrpc.protocol.version";
pub const ATTR_RPC_RESPONSE_STATUS_CODE: &str = "rpc.response.status_code";
pub const ATTR_GENAI_OPERATION_NAME: &str = "gen_ai.operation.name";
pub const ATTR_GENAI_TOOL_NAME: &str = "gen_ai.tool.name";
pub const ATTR_GENAI_PROMPT_NAME: &str = "gen_ai.prompt.name";

pub const METHOD_INITIALIZE: &str = "initialize";
pub const METHOD_PING: &str = "ping";
pub const METHOD_COMPLETION_COMPLETE: &str = "completion/complete";
pub const METHOD_PROMPTS_LIST: &str = "prompts/list";
pub const METHOD_PROMPTS_GET: &str = "prompts/get";
pub const METHOD_RESOURCES_LIST: &str = "resources/list";
pub const METHOD_RESOURCES_READ: &str = "resources/read";
pub const METHOD_RESOURCES_SUBSCRIBE: &str = "resources/subscribe";
pub const METHOD_RESOURCES_UNSUB: &str = "resources/unsubscribe";
pub const METHOD_RESOURCES_TEMPLATES: &str = "resources/templates/list";
pub const METHOD_TOOLS_LIST: &str = "tools/list";
pub const METHOD_TOOLS_CALL: &str = "tools/call";
pub const METHOD_ELICITATION_CREATE: &str = "elicitation/create";

pub const OPERATION_EXECUTE_TOOL: &str = "execute_tool";

const INSTRUMENTATION_NAME: &str = "github.com/docker/docker-agent/pkg/telemetry/mcp";

const METRIC_BUCKETS: [f64; 14] = [
    0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0,
];

struct Instruments {
    client_operation_duration: Histogram<f64>,
    server_operation_duration: Histogram<f64>,
}

/// Go `getInstruments`.
fn instruments() -> &'static Instruments {
    static INST: OnceLock<Instruments> = OnceLock::new();
    INST.get_or_init(|| {
        let meter = global::meter(INSTRUMENTATION_NAME);
        let histogram = |name: &'static str, description: &'static str| {
            meter
                .f64_histogram(name)
                .with_unit("s")
                .with_description(description)
                .with_boundaries(METRIC_BUCKETS.to_vec())
                .build()
        };
        Instruments {
            client_operation_duration: histogram(
                "mcp.client.operation.duration",
                "Time taken by an MCP client to send a request and receive its response.",
            ),
            server_operation_duration: histogram(
                "mcp.server.operation.duration",
                "Time taken by an MCP server to handle a request and send its response.",
            ),
        }
    })
}

/// Go `ConversationIDFromBaggage`.
pub fn conversation_id_from_baggage(ctx: &Context) -> String {
    let id = conversation_id_from_context(ctx);
    if !id.is_empty() {
        return id;
    }
    parent(ctx)
        .baggage()
        .get("gen_ai.conversation.id")
        .map(|v| v.to_string())
        .unwrap_or_default()
}

/// Go `metaCarrier`: string-valued `params._meta` entries.
struct MetaCarrier<'a>(&'a mut Map<String, Value>);

impl Injector for MetaCarrier<'_> {
    fn set(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), Value::String(value));
    }
}

struct MetaReader<'a>(&'a Map<String, Value>);

impl Extractor for MetaReader<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }

    fn keys(&self) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(_, v)| v.is_string())
            .map(|(k, _)| k.as_str())
            .collect()
    }
}

/// Go `InjectMeta`: writes `traceparent`/`tracestate`/`baggage` through the
/// global propagator. `None` is a no-op, as Go's nil map.
pub fn inject_meta(ctx: &Context, meta: Option<&mut Map<String, Value>>) {
    let Some(meta) = meta else {
        return;
    };
    let cx = parent(ctx);
    global::get_text_map_propagator(|p| p.inject_context(&cx, &mut MetaCarrier(meta)));
}

/// Go `ExtractMeta`: a context whose parent span comes from `meta`.
pub fn extract_meta(ctx: &Context, meta: Option<&Map<String, Value>>) -> Context {
    let Some(meta) = meta else {
        return ctx.clone();
    };
    let cx = global::get_text_map_propagator(|p| {
        p.extract_with_context(&parent(ctx), &MetaReader(meta))
    });
    ctx.with_value(OtelParent(cx))
}

/// Go `EnsureMeta`: a shallow copy (or a fresh map) safe to inject into.
pub fn ensure_meta(meta: Option<&Map<String, Value>>) -> Map<String, Value> {
    meta.cloned().unwrap_or_default()
}

/// Go `CallOptions`.
#[derive(Debug, Clone, Default)]
pub struct CallOptions {
    pub method: String,
    pub target: String,
    pub tool_name: String,
    pub prompt_name: String,
    pub resource_uri: String,
    pub session_id: String,
    pub protocol_version: String,
    pub jsonrpc_request_id: String,
    pub server_address: String,
    pub server_port: u16,
}

#[derive(Default)]
struct SpanState {
    err_type: String,
    ended: bool,
}

/// Go `Span`: ends once, recording the operation duration.
pub struct Span {
    handle: Handle,
    started_at: Instant,
    method: String,
    kind: SpanKind,
    state: Mutex<SpanState>,
}

/// Go `StartClient`.
pub fn start_client(ctx: &Context, opts: &CallOptions) -> (Context, Span) {
    start_span(ctx, opts, SpanKind::Client)
}

/// Go `StartServer`: call after [`extract_meta`].
pub fn start_server(ctx: &Context, opts: &CallOptions) -> (Context, Span) {
    start_span(ctx, opts, SpanKind::Server)
}

/// Go `startSpan`.
fn start_span(ctx: &Context, opts: &CallOptions, kind: SpanKind) -> (Context, Span) {
    let target = [
        &opts.target,
        &opts.tool_name,
        &opts.prompt_name,
        &opts.resource_uri,
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .cloned()
    .unwrap_or_default();
    let mut name = if opts.method.is_empty() {
        "mcp".to_owned()
    } else {
        opts.method.clone()
    };
    if !target.is_empty() {
        name = format!("{name} {target}");
    }

    let mut attrs = vec![KeyValue::new(ATTR_METHOD_NAME, opts.method.clone())];
    if !opts.tool_name.is_empty() {
        attrs.push(KeyValue::new(ATTR_GENAI_TOOL_NAME, opts.tool_name.clone()));
        if opts.method.starts_with("tools/") {
            attrs.push(KeyValue::new(
                ATTR_GENAI_OPERATION_NAME,
                OPERATION_EXECUTE_TOOL,
            ));
        }
    }
    let optional = [
        (ATTR_GENAI_PROMPT_NAME, &opts.prompt_name),
        (ATTR_RESOURCE_URI, &opts.resource_uri),
        (ATTR_SESSION_ID, &opts.session_id),
        (ATTR_PROTOCOL_VERSION, &opts.protocol_version),
        (ATTR_JSONRPC_REQUEST_ID, &opts.jsonrpc_request_id),
    ];
    for (key, value) in optional {
        if !value.is_empty() {
            attrs.push(KeyValue::new(key, value.clone()));
        }
    }
    if !opts.server_address.is_empty() {
        attrs.push(KeyValue::new("server.address", opts.server_address.clone()));
        if opts.server_port > 0 {
            attrs.push(KeyValue::new("server.port", i64::from(opts.server_port)));
        }
    }
    let conv = conversation_id_from_baggage(ctx);
    if !conv.is_empty() {
        attrs.push(KeyValue::new("gen_ai.conversation.id", conv));
    }

    let (ctx, handle) = start_with_tracer(ctx, INSTRUMENTATION_NAME, name, kind.clone(), attrs);
    (
        ctx,
        Span {
            handle,
            started_at: Instant::now(),
            method: opts.method.clone(),
            kind,
            state: Mutex::new(SpanState::default()),
        },
    )
}

impl Span {
    /// Go `SetAttributes`.
    pub fn set_attributes(&self, attrs: Vec<KeyValue>) {
        self.handle.set(attrs);
    }

    /// Go `RecordError`: an empty `err_type` uses [`classify_error`].
    pub fn record_error(&self, err: &(dyn StdError + 'static), err_type: &str) {
        let err_type = if err_type.is_empty() {
            classify_error(err)
        } else {
            err_type.to_owned()
        };
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .err_type = err_type.clone();
        self.handle.record_error(err, &err_type, false);
    }

    /// Go `End`: idempotent.
    pub fn end(&self) {
        let err_type = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.ended {
                return;
            }
            state.ended = true;
            std::mem::take(&mut state.err_type)
        };
        self.handle.end();
        let mut attrs = vec![KeyValue::new(ATTR_METHOD_NAME, self.method.clone())];
        if !err_type.is_empty() {
            attrs.push(KeyValue::new("error.type", err_type));
        }
        let inst = instruments();
        let histogram = if self.kind == SpanKind::Server {
            &inst.server_operation_duration
        } else {
            &inst.client_operation_duration
        };
        histogram.record(self.started_at.elapsed().as_secs_f64(), &attrs);
    }
}

/// Go `ClassifyError`: cancellation classes, else `rpc_error`.
pub fn classify_error(err: &(dyn StdError + 'static)) -> String {
    let mut cur = Some(err);
    while let Some(e) = cur {
        match e.downcast_ref::<ruagent_core::Error>() {
            Some(ruagent_core::Error::Cancelled) => return "context_canceled".into(),
            Some(ruagent_core::Error::CallTimeout(_)) => return "deadline_exceeded".into(),
            _ => {}
        }
        cur = e.source();
    }
    "rpc_error".into()
}
