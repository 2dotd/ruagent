//! Port of `pkg/telemetry/genai/{runtime,sandbox,evaluation,stability}.go`:
//! runtime-side spans (model fallback, retrieval, response cache, sandbox
//! exec), the evaluation-result log event, trace-context injection for
//! sandboxed processes, and the semconv stability switch.

use std::collections::HashMap;
use std::error::Error as StdError;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use opentelemetry::propagation::Injector;
use opentelemetry::trace::SpanKind;
use opentelemetry::{global, KeyValue};
use ruagent_core::Context;

use super::attrs::*;
use super::context::{conversation_attribute, conversation_id_from_context, parent};
use super::metrics::instruments;
use super::span_util::{start, Handle};

/// Go `FallbackSpan`: one `runtime.fallback` span across a model chain.
#[derive(Debug)]
pub struct FallbackSpan {
    span: Handle,
    state: Mutex<FallbackState>,
}

#[derive(Debug, Default)]
struct FallbackState {
    attempts: i64,
    final_model: String,
    outcome: String,
    ended: bool,
}

/// Go `StartFallback`.
pub fn start_fallback(
    ctx: &Context,
    agent_name: &str,
    primary_model: &str,
    in_cooldown: bool,
) -> (Context, FallbackSpan) {
    let mut attrs = vec![
        KeyValue::new(ATTR_AGENT_NAME_RUNTIME, agent_name.to_owned()),
        KeyValue::new(ATTR_FALLBACK_IN_COOLDOWN, in_cooldown),
    ];
    if !primary_model.is_empty() {
        attrs.push(KeyValue::new(
            ATTR_FALLBACK_PRIMARY_MODEL,
            primary_model.to_owned(),
        ));
    }
    attrs.extend(conversation_attribute(ctx));
    let (ctx, span) = start(ctx, "runtime.fallback", SpanKind::Internal, attrs);
    (
        ctx,
        FallbackSpan {
            span,
            state: Mutex::default(),
        },
    )
}

impl FallbackSpan {
    fn state(&self) -> std::sync::MutexGuard<'_, FallbackState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn increment_attempt(&self) {
        self.state().attempts += 1;
    }

    pub fn set_final_model(&self, model: &str) {
        if !model.is_empty() {
            self.state().final_model = model.to_owned();
        }
    }

    pub fn set_outcome(&self, outcome: &str) {
        if !outcome.is_empty() {
            self.state().outcome = outcome.to_owned();
        }
    }

    pub fn record_error(&self, err: &(dyn StdError + 'static), err_type: &str) {
        self.span.record_error(err, err_type, false);
    }

    pub fn end(&self) {
        let (final_model, outcome, attempts) = {
            let mut st = self.state();
            if st.ended {
                return;
            }
            st.ended = true;
            (st.final_model.clone(), st.outcome.clone(), st.attempts)
        };
        let mut attrs = Vec::new();
        if !final_model.is_empty() {
            attrs.push(KeyValue::new(ATTR_FALLBACK_FINAL_MODEL, final_model));
        }
        if !outcome.is_empty() {
            attrs.push(KeyValue::new(ATTR_FALLBACK_OUTCOME, outcome));
        }
        attrs.push(KeyValue::new(ATTR_FALLBACK_ATTEMPTS, attempts));
        self.span.set(attrs);
        self.span.end();
    }
}

/// Go `RetrievalSpan`.
#[derive(Debug)]
pub struct RetrievalSpan {
    span: Handle,
    state: Mutex<(usize, bool)>,
}

/// Go `StartRetrieval`: the query text is recorded only when `capture_query`.
pub fn start_retrieval(
    ctx: &Context,
    provider: &str,
    data_source_id: &str,
    capture_query: bool,
    query: &str,
) -> (Context, RetrievalSpan) {
    let name = if data_source_id.is_empty() {
        OPERATION_RETRIEVAL.to_owned()
    } else {
        format!("{OPERATION_RETRIEVAL} {data_source_id}")
    };
    let mut attrs = vec![KeyValue::new(ATTR_OPERATION_NAME, OPERATION_RETRIEVAL)];
    if !provider.is_empty() {
        attrs.push(KeyValue::new(ATTR_PROVIDER_NAME, provider.to_owned()));
    }
    if !data_source_id.is_empty() {
        attrs.push(KeyValue::new(
            ATTR_DATA_SOURCE_ID,
            data_source_id.to_owned(),
        ));
    }
    if capture_query && !query.is_empty() {
        attrs.push(KeyValue::new(ATTR_RETRIEVAL_QUERY_TEXT, query.to_owned()));
    }
    attrs.extend(conversation_attribute(ctx));
    let (ctx, span) = start(ctx, name, SpanKind::Internal, attrs);
    (
        ctx,
        RetrievalSpan {
            span,
            state: Mutex::default(),
        },
    )
}

impl RetrievalSpan {
    pub fn set_attributes(&self, attrs: Vec<KeyValue>) {
        self.span.set(attrs);
    }

    pub fn set_result_count(&self, n: usize) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).0 = n;
    }

    pub fn record_error(&self, err: &(dyn StdError + 'static), err_type: &str) {
        self.span.record_error(err, err_type, false);
    }

    pub fn end(&self) {
        let count = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.1 {
                return;
            }
            st.1 = true;
            st.0
        };
        self.span.set(vec![KeyValue::new(
            ATTR_RETRIEVAL_RESULT_COUNT,
            count as i64,
        )]);
        self.span.end();
    }
}

/// Go `CacheSpan`: a response-cache lookup or store.
#[derive(Debug)]
pub struct CacheSpan {
    span: Handle,
    backing: String,
    op: &'static str,
}

fn start_cache_span(
    ctx: &Context,
    name: &'static str,
    op: &'static str,
    backing: &str,
) -> (Context, CacheSpan) {
    let mut attrs = Vec::new();
    if !backing.is_empty() {
        attrs.push(KeyValue::new(ATTR_CACHE_BACKING, backing.to_owned()));
    }
    attrs.extend(conversation_attribute(ctx));
    let (ctx, span) = start(ctx, name, SpanKind::Internal, attrs);
    (
        ctx,
        CacheSpan {
            span,
            backing: backing.to_owned(),
            op,
        },
    )
}

/// Go `RecordCacheLookup`.
pub fn record_cache_lookup(ctx: &Context, backing: &str) -> (Context, CacheSpan) {
    start_cache_span(ctx, "cache.lookup", "lookup", backing)
}

/// Go `RecordCacheStore`.
pub fn record_cache_store(ctx: &Context, backing: &str) -> (Context, CacheSpan) {
    start_cache_span(ctx, "cache.store", "store", backing)
}

impl CacheSpan {
    /// Go `SetHit`: the span attribute plus the `cagent.cache.requests` count.
    pub fn set_hit(&self, hit: bool) {
        self.span.set(vec![KeyValue::new(ATTR_CACHE_HIT, hit)]);
        let mut attrs = vec![
            KeyValue::new("result", if hit { "hit" } else { "miss" }),
            KeyValue::new("operation", self.op),
        ];
        if !self.backing.is_empty() {
            attrs.push(KeyValue::new(ATTR_CACHE_BACKING, self.backing.clone()));
        }
        instruments().cache_requests.add(1, &attrs);
    }

    pub fn end(&self) {
        self.span.end();
    }
}

/// Go `SandboxOptions`.
#[derive(Debug, Clone, Default)]
pub struct SandboxOptions {
    pub runtime: String,
    pub image: String,
    pub container: String,
    pub agent_name: String,
}

/// Go `SandboxSpan`.
#[derive(Debug)]
pub struct SandboxSpan {
    span: Handle,
    started_at: Instant,
    runtime: String,
    state: Mutex<(String, bool)>,
}

/// Go `StartSandboxExec`.
pub fn start_sandbox_exec(ctx: &Context, opts: &SandboxOptions) -> (Context, SandboxSpan) {
    let mut attrs = Vec::new();
    for (key, v) in [
        (ATTR_SANDBOX_RUNTIME, &opts.runtime),
        (ATTR_SANDBOX_IMAGE, &opts.image),
        (ATTR_SANDBOX_CONTAINER, &opts.container),
        (ATTR_AGENT_NAME_RUNTIME, &opts.agent_name),
    ] {
        if !v.is_empty() {
            attrs.push(KeyValue::new(key, v.clone()));
        }
    }
    attrs.extend(conversation_attribute(ctx));
    let (ctx, span) = start(ctx, "sandbox.exec", SpanKind::Internal, attrs);
    (
        ctx,
        SandboxSpan {
            span,
            started_at: Instant::now(),
            runtime: opts.runtime.clone(),
            state: Mutex::default(),
        },
    )
}

impl SandboxSpan {
    pub fn set_exit_code(&self, code: i64) {
        self.span
            .set(vec![KeyValue::new(ATTR_SANDBOX_EXIT_CODE, code)]);
    }

    pub fn record_error(&self, err: &(dyn StdError + 'static), err_type: &str) {
        let t = self.span.record_error(err, err_type, false);
        self.state.lock().unwrap_or_else(|e| e.into_inner()).0 = t;
    }

    pub fn end(&self) {
        let err_type = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.1 {
                return;
            }
            st.1 = true;
            st.0.clone()
        };
        self.span.end();
        let mut attrs = Vec::new();
        if !self.runtime.is_empty() {
            attrs.push(KeyValue::new(ATTR_SANDBOX_RUNTIME, self.runtime.clone()));
        }
        if !err_type.is_empty() {
            attrs.push(KeyValue::new("error.type", err_type));
        }
        instruments()
            .sandbox_duration
            .record(self.started_at.elapsed().as_secs_f64(), &attrs);
    }
}

/// Go `envCarrier`: propagation keys as upper-case environment names.
struct EnvCarrier(HashMap<String, String>);

impl Injector for EnvCarrier {
    fn set(&mut self, key: &str, value: String) {
        self.0.insert(key.to_uppercase(), value);
    }
}

fn inject(ctx: &Context) -> HashMap<String, String> {
    let mut carrier = EnvCarrier(HashMap::new());
    let cx = parent(ctx);
    global::get_text_map_propagator(|p| p.inject_context(&cx, &mut carrier));
    carrier.0
}

/// Go `InjectSandboxEnv`: `-e KEY=VALUE` flags carrying the trace context
/// into a sandbox container; empty without an active propagator.
pub fn inject_sandbox_env(ctx: &Context) -> Vec<String> {
    inject(ctx)
        .into_iter()
        .flat_map(|(k, v)| ["-e".to_owned(), format!("{k}={v}")])
        .collect()
}

/// Go `InjectTraceContextEnv`: `KEY=VALUE` entries for a child process.
pub fn inject_trace_context_env(ctx: &Context) -> Vec<String> {
    inject(ctx)
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect()
}

/// Go `EvaluationResult`.
#[derive(Debug, Clone, Default)]
pub struct EvaluationResult {
    pub name: String,
    pub score_label: String,
    pub score_value: Option<f64>,
    pub explanation: String,
    pub error_type: String,
}

/// Go `EmitEvaluationResult`: a `gen_ai.evaluation.result` log event.
///
/// Deviation: opentelemetry 0.27 has no global logger provider; Rust bridges
/// logs from `tracing` (opentelemetry-appender-tracing), so the event is a
/// `tracing` INFO event on that target with the semconv attributes as
/// fields (empty ones as empty strings).
pub fn emit_evaluation_result(ctx: &Context, result: &EvaluationResult) {
    let score_value = result
        .score_value
        .map(|v| v.to_string())
        .unwrap_or_default();
    tracing::event!(
        target: "gen_ai.evaluation.result",
        tracing::Level::INFO,
        gen_ai.evaluation.name = %result.name,
        gen_ai.evaluation.score.label = %result.score_label,
        gen_ai.evaluation.score.value = %score_value,
        gen_ai.evaluation.explanation = %result.explanation,
        error.r#type = %result.error_type,
        gen_ai.conversation.id = %conversation_id_from_context(ctx),
        "gen_ai.evaluation.result"
    );
}

/// Go `EnvSemconvStability`.
pub const ENV_SEMCONV_STABILITY: &str = "OTEL_SEMCONV_STABILITY_OPT_IN";

/// Go `Stability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stability {
    /// Both the legacy and the GenAI attributes (the default).
    DualEmit,
    /// `gen_ai_latest_experimental` opted in: GenAI attributes only.
    GenAiLatest,
}

/// Go `CurrentStability`: read once per process.
pub fn current_stability() -> Stability {
    static CACHED: OnceLock<Stability> = OnceLock::new();
    *CACHED.get_or_init(|| {
        let raw = std::env::var(ENV_SEMCONV_STABILITY).unwrap_or_default();
        if raw
            .split(',')
            .any(|t| t.trim().eq_ignore_ascii_case("gen_ai_latest_experimental"))
        {
            Stability::GenAiLatest
        } else {
            Stability::DualEmit
        }
    })
}

/// Go `EmitLegacyAttributes`.
pub fn emit_legacy_attributes() -> bool {
    current_stability() == Stability::DualEmit
}

/// Go `LegacyToolAttributes`: the pre-semconv tool span attributes.
pub fn legacy_tool_attributes(
    tool_name: &str,
    tool_type: &str,
    agent_name: &str,
    session_id: &str,
    call_id: &str,
) -> Vec<KeyValue> {
    if !emit_legacy_attributes() {
        return Vec::new();
    }
    let mut attrs = vec![
        KeyValue::new("tool.name", tool_name.to_owned()),
        KeyValue::new("agent", agent_name.to_owned()),
        KeyValue::new("session.id", session_id.to_owned()),
    ];
    if !tool_type.is_empty() {
        attrs.push(KeyValue::new("tool.type", tool_type.to_owned()));
    }
    if !call_id.is_empty() {
        attrs.push(KeyValue::new("tool.call_id", call_id.to_owned()));
    }
    attrs
}

/// Go `pkg/model/provider` `rerankSpan`'s tracer name.
pub const PROVIDER_INSTRUMENTATION_NAME: &str = "github.com/docker/docker-agent/pkg/model/provider";

/// The `rerank` CLIENT span of Go `instrument.go` (`rerankSpan` +
/// `wrapRerank`), here so the model crate needs no OTel dependency.
#[derive(Debug)]
pub struct RerankSpan {
    span: Handle,
}

/// Go `tracedChat.rerankSpan`.
pub fn start_rerank(
    ctx: &Context,
    provider: &str,
    model: &str,
    document_count: usize,
) -> (Context, RerankSpan) {
    let mut attrs = vec![
        KeyValue::new(ATTR_PROVIDER_NAME, provider.to_owned()),
        KeyValue::new(ATTR_REQUEST_MODEL, model.to_owned()),
        KeyValue::new("cagent.rerank.document_count", document_count as i64),
    ];
    attrs.extend(conversation_attribute(ctx));
    let (ctx, span) = super::span_util::start_with_tracer(
        ctx,
        PROVIDER_INSTRUMENTATION_NAME,
        "rerank",
        SpanKind::Client,
        attrs,
    );
    (ctx, RerankSpan { span })
}

impl RerankSpan {
    pub fn record_error(&self, err: &(dyn StdError + 'static)) {
        self.span.record_error(err, "", false);
    }

    pub fn end(&self) {
        self.span.end();
    }
}
