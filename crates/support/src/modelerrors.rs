//! Port of `pkg/modelerrors`: error classification for LLM providers —
//! retryability, rate limiting, context-window overflow, HTTP status
//! extraction and user-facing formatting.
//!
//! Go walks `errors.Is/As` over an `Unwrap` chain and matches on
//! `err.Error()`, which for `%w` wrappers already contains every inner
//! message. Rust error types often keep sources out of `Display`, so the
//! matchers here walk [`std::error::Error::source`] and match against
//! [`chain_text`], which appends any source text not already shown.

use std::error::Error as StdError;
use std::fmt;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

/// A borrowed error at any depth of a chain.
pub type DynError = dyn StdError + 'static;
/// An owned, thread-safe error.
pub type BoxError = Box<dyn StdError + Send + Sync + 'static>;

/// Go `ErrInvalidFunctionCall`: the model failed to produce a valid tool
/// call. Its diagnostic text must never be classified as transport/context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidFunctionCall;

impl fmt::Display for InvalidFunctionCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("model produced an invalid function call")
    }
}

impl StdError for InvalidFunctionCall {}

/// Go `ErrSchemaEnforcementFailed`: the output never matched a strict tool or
/// structured-output schema. The request is valid, so a resend can succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaEnforcementFailed;

impl fmt::Display for SchemaEnforcementFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "model output did not match the required schema; \
             if this persists, check that the prompt and the schema ask for the same keys and values",
        )
    }
}

impl StdError for SchemaEnforcementFailed {}

/// Go `context.Canceled` / `context.DeadlineExceeded`. `tokio::time::error::Elapsed`
/// in a chain is treated as `DeadlineExceeded` too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextError {
    Canceled,
    DeadlineExceeded,
}

impl fmt::Display for ContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ContextError::Canceled => "context canceled",
            ContextError::DeadlineExceeded => "context deadline exceeded",
        })
    }
}

impl StdError for ContextError {}

/// HTTP API error with metadata for retry decisions. Providers wrap SDK
/// errors in it so the retry loop can find status and Retry-After without
/// provider-specific imports.
#[derive(Debug)]
pub struct StatusError {
    pub status_code: u16,
    /// Parsed Retry-After; zero when absent.
    pub retry_after: Duration,
    pub err: BoxError,
}

impl StatusError {
    pub fn new(status_code: u16, err: impl Into<BoxError>) -> Self {
        Self {
            status_code,
            retry_after: Duration::ZERO,
            err: err.into(),
        }
    }

    pub fn with_retry_after(mut self, d: Duration) -> Self {
        self.retry_after = d;
        self
    }
}

impl fmt::Display for StatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let underlying = self.err.to_string();
        // Lift structured details out of the SDK envelope so users see what
        // the provider said instead of a generic "400 Bad Request".
        match parse_provider_error(&underlying) {
            Some(details) => write!(f, "HTTP {}: {}", self.status_code, details),
            None => write!(f, "HTTP {}: {}", self.status_code, underlying),
        }
    }
}

impl StdError for StatusError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(self.err.as_ref())
    }
}

/// Wraps `err` in a [`StatusError`] with the parsed `Retry-After` header
/// value. Returns `err` unchanged when `status_code < 400`.
pub fn wrap_http_error(
    status_code: u16,
    retry_after_header: Option<&str>,
    err: impl Into<BoxError>,
) -> BoxError {
    let err = err.into();
    if status_code < 400 {
        return err;
    }
    let retry_after = retry_after_header
        .map(parse_retry_after_header)
        .unwrap_or_default();
    Box::new(StatusError {
        status_code,
        retry_after,
        err,
    })
}

/// Parses retry hints embedded in provider error headers (JSON numbers or
/// numeric strings, case-insensitive names). A valid `retry-after-ms` wins so
/// an invalid `retry-after` cannot mask it.
pub fn retry_after_from_headers<'a, K, I>(headers: I) -> Duration
where
    K: AsRef<str> + 'a,
    I: IntoIterator<Item = (K, &'a Value)>,
{
    let (mut seconds, mut millis) = (Duration::ZERO, Duration::ZERO);
    for (name, value) in headers {
        match name.as_ref().to_lowercase().as_str() {
            "retry-after-ms" => {
                let d = parse_retry_duration(value, Duration::from_millis(1));
                if !d.is_zero() {
                    millis = d;
                }
            }
            "retry-after" => {
                let d = parse_retry_duration(value, Duration::from_secs(1));
                if !d.is_zero() {
                    seconds = d;
                }
            }
            _ => {}
        }
    }
    if !millis.is_zero() {
        millis
    } else {
        seconds
    }
}

fn parse_retry_duration(value: &Value, unit: Duration) -> Duration {
    let text = match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            // Go formats float64 with 'f' -1, so 30.0 → "30".
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 9.2e18 => (f as i64).to_string(),
            _ => n.to_string(),
        },
        other => other.to_string(),
    };
    let Ok(n) = text.parse::<i64>() else {
        return Duration::ZERO;
    };
    if n <= 0 {
        return Duration::ZERO;
    }
    // Mirror Go's int64-nanosecond Duration overflow guard.
    let unit_ns = unit.as_nanos() as i64;
    if n > i64::MAX / unit_ns {
        return Duration::ZERO;
    }
    Duration::from_nanos((n * unit_ns) as u64)
}

/// Default retries per model (2 retries = 3 attempts) for retryable errors.
pub const DEFAULT_RETRIES: u32 = 2;
/// How long to stick with a fallback model after a non-retryable error.
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(60);

/// Shape of a context overflow:
/// - `Tokens`: conversation exceeds the context window; compaction helps.
/// - `Wire`: request body exceeds a wire limit (e.g. 413); compaction usually can't help.
/// - `Media`: an attachment exceeds media constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverflowKind {
    Tokens,
    Wire,
    Media,
}

impl OverflowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            OverflowKind::Tokens => "tokens",
            OverflowKind::Wire => "wire",
            OverflowKind::Media => "media",
        }
    }
}

impl fmt::Display for OverflowKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The failure was the context exceeding a provider-side limit; triggers
/// auto-compaction instead of surfacing raw HTTP errors. `kind == None` is
/// Go's empty Kind (legacy wrap).
#[derive(Debug)]
pub struct ContextOverflowError {
    pub underlying: Option<BoxError>,
    pub kind: Option<OverflowKind>,
}

impl ContextOverflowError {
    /// Infers `kind` from `underlying`, defaulting to [`OverflowKind::Tokens`].
    pub fn new(underlying: Option<BoxError>) -> Self {
        let kind = underlying
            .as_deref()
            .and_then(|e| classify_overflow(e as &DynError))
            .unwrap_or(OverflowKind::Tokens);
        Self {
            underlying,
            kind: Some(kind),
        }
    }

    pub fn wrap(underlying: impl Into<BoxError>) -> Self {
        Self::new(Some(underlying.into()))
    }
}

impl fmt::Display for ContextOverflowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.underlying {
            None => f.write_str("context window overflow"),
            Some(e) => write!(f, "context window overflow: {e}"),
        }
    }
}

impl StdError for ContextOverflowError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.underlying.as_deref().map(|e| e as &DynError)
    }
}

/// Token-count rejections (case-insensitive substrings). Heuristic: provider
/// wording drifts; add a phrase to support a provider.
const TOKEN_OVERFLOW_PATTERNS: &[&str] = &[
    "prompt is too long",
    "prompt too long",
    "maximum context length",
    "context length exceeded",
    "context_length_exceeded",
    "input is too long",
    "input token count",
    "exceeds the context window",
    "reduce the length of the messages",
    "exceeded model token limit",
    "context window exceeds limit",
    "model_context_window_exceeded",
    "exceeds the available context size",
    "max_tokens must be greater than",
    "maximum number of tokens",
    "content length exceeds",
    "exceeds the model's max token",
    "token limit",
    "reduce your prompt",
];

const WIRE_OVERFLOW_PATTERNS: &[&str] = &[
    "request_too_large",
    "request too large",
    "payload too large",
    "request entity too large",
];

const MEDIA_OVERFLOW_PATTERNS: &[&str] = &["image exceeds", "image dimensions exceed", "pdf pages"];

// ---- chain helpers --------------------------------------------------------

/// Iterates `err` and every `source()` below it.
pub fn chain<'a>(err: &'a DynError) -> impl Iterator<Item = &'a DynError> {
    std::iter::successors(Some(err), |e: &&'a DynError| (*e).source())
}

/// First error of type `T` in the chain (Go `errors.As`).
pub fn find_in_chain<T: StdError + 'static>(err: &DynError) -> Option<&T> {
    chain(err).find_map(|e| e.downcast_ref::<T>())
}

/// `err`'s message plus any source message it does not already contain.
pub fn chain_text(err: &DynError) -> String {
    let mut text = err.to_string();
    for src in chain(err).skip(1) {
        let s = src.to_string();
        if !s.is_empty() && !text.contains(&s) {
            text.push_str(": ");
            text.push_str(&s);
        }
    }
    text
}

fn is_invalid_function_call(err: &DynError) -> bool {
    find_in_chain::<InvalidFunctionCall>(err).is_some()
}

/// Go `errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded)`.
pub fn is_context_error(err: &DynError) -> bool {
    chain(err).any(|e| e.is::<ContextError>() || e.is::<tokio::time::error::Elapsed>())
}

/// Go `net.Error.Timeout()`: an `io::Error` of kind `TimedOut` in the chain.
fn is_network_timeout(err: &DynError) -> bool {
    chain(err).any(|e| {
        e.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::TimedOut)
    })
}

// ---- overflow ---------------------------------------------------------------

/// Whether `err` is a context overflow of any kind; see [`overflow_kind_of`].
pub fn is_context_overflow_error(err: &DynError) -> bool {
    find_in_chain::<ContextOverflowError>(err).is_some() || classify_overflow(err).is_some()
}

/// The overflow kind of `err`, or `None`. A wrapped [`ContextOverflowError`]
/// with a kind wins; a legacy wrap classifies its underlying, else `Tokens`.
pub fn overflow_kind_of(err: &DynError) -> Option<OverflowKind> {
    if let Some(coe) = find_in_chain::<ContextOverflowError>(err) {
        if coe.kind.is_some() {
            return coe.kind;
        }
        if let Some(u) = coe.underlying.as_deref() {
            if let Some(k) = classify_overflow(u as &DynError) {
                return Some(k);
            }
        }
        return Some(OverflowKind::Tokens);
    }
    classify_overflow(err)
}

/// Two tiers: structured signals (body `error.type`/`error.code`, HTTP 413)
/// win over substring patterns (media, then wire, then tokens).
fn classify_overflow(err: &DynError) -> Option<OverflowKind> {
    if is_invalid_function_call(err) {
        return None;
    }
    if let Some(coe) = find_in_chain::<ContextOverflowError>(err) {
        if coe.kind.is_some() {
            return coe.kind;
        }
    }

    let raw = chain_text(err);

    if let Some(body) = first_json_object(&raw) {
        if let Ok(ProviderErrorBody {
            error: Some(detail),
            ..
        }) = serde_json::from_str::<ProviderErrorBody>(body)
        {
            let ty = detail.r#type.as_deref().unwrap_or("");
            if ty == "request_too_large" {
                return Some(OverflowKind::Wire);
            }
            if scalar_string(&detail.code) == "context_length_exceeded" {
                return Some(OverflowKind::Tokens);
            }
            // llama.cpp / Docker Model Runner.
            if ty == "exceed_context_size_error" {
                return Some(OverflowKind::Tokens);
            }
        }
    }

    if find_in_chain::<StatusError>(err).is_some_and(|se| se.status_code == 413) {
        return Some(OverflowKind::Wire);
    }

    let msg = raw.to_lowercase();
    let hit = |ps: &[&str]| ps.iter().any(|p| msg.contains(p));
    if hit(MEDIA_OVERFLOW_PATTERNS) {
        Some(OverflowKind::Media)
    } else if hit(WIRE_OVERFLOW_PATTERNS) {
        Some(OverflowKind::Wire)
    } else if hit(TOKEN_OVERFLOW_PATTERNS) {
        Some(OverflowKind::Tokens)
    } else {
        None
    }
}

// ---- status codes -----------------------------------------------------------

// Go's \b and \d are ASCII-only.
static STATUS_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)([45][0-9]{2})(?-u:\b)").expect("valid regex"));

/// Status from a [`StatusError`] in the chain, else the first 4xx/5xx number
/// in the message (fallback for providers that don't wrap yet). 0 if none.
fn extract_http_status_code(err: &DynError) -> u16 {
    if is_invalid_function_call(err) {
        return 0;
    }
    if let Some(se) = find_in_chain::<StatusError>(err) {
        return se.status_code;
    }
    STATUS_CODE_RE
        .captures(&chain_text(err))
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(0)
}

/// Retry the SAME model: 5xx (500/502/503/504), 529 overloaded, 408.
/// 429 is not retryable here (the provider asks us to back off).
fn is_retryable_status_code(status_code: u16) -> bool {
    matches!(status_code, 500 | 502 | 503 | 504 | 529 | 408)
}

/// Messages that are transient even under a non-retryable status. Lowercase.
/// Vertex/Gemini intermittently 400s with "number of function response
/// parts" for well-formed requests (docker-agent#2683).
const TRANSIENT_STATUS_CODE_PATTERNS: &[&str] = &["number of function response parts"];

fn matches_transient_pattern(err: &DynError) -> bool {
    let msg = chain_text(err).to_lowercase();
    TRANSIENT_STATUS_CODE_PATTERNS
        .iter()
        .any(|p| msg.contains(&p.to_lowercase()))
}

const RETRYABLE_PATTERNS: &[&str] = &[
    "timeout",
    "connection reset",
    "connection refused",
    "no such host",
    "temporary failure",
    "service unavailable",
    "internal server error",
    "bad gateway",
    "gateway timeout",
    "overloaded",
    "overloaded_error",
    "other side closed",
    "fetch failed",
    "reset before headers",
    "upstream connect",
    "internal_error",
];

/// Body cut off mid-stream (clean FIN mid-event), typically an idle timeout
/// during a long prefill (docker-agent#3298). Lowercase.
const STREAM_TRUNCATION_PATTERNS: &[&str] = &["unexpected eof", "unexpected end of json input"];

/// Whether the model stream was cut off before a clean completion.
/// Context cancellation/deadline is the caller tearing down, so excluded.
pub fn is_stream_truncation_error(err: &DynError) -> bool {
    if is_invalid_function_call(err) || is_context_error(err) {
        return false;
    }
    let msg = chain_text(err).to_lowercase();
    STREAM_TRUNCATION_PATTERNS.iter().any(|p| msg.contains(p))
}

const NON_RETRYABLE_PATTERNS: &[&str] = &[
    "rate limit",
    "too many requests",
    "throttl",
    "quota",
    "capacity",
    "invalid",
    "unauthorized",
    "authentication",
    "api key",
];

/// Fallback used by [`classify_model_error`] when no status is known.
fn is_retryable_model_error(err: &DynError) -> bool {
    if is_invalid_function_call(err) || is_context_error(err) {
        return false;
    }
    // Retrying the same oversized payload always fails.
    if is_context_overflow_error(err) {
        tracing::debug!(error = %err, "Context overflow error, not retryable");
        return false;
    }
    let status_code = extract_http_status_code(err);
    if status_code != 0 {
        let retryable = is_retryable_status_code(status_code) || matches_transient_pattern(err);
        tracing::debug!(status_code, retryable, "Classified error by status code");
        return retryable;
    }
    if is_network_timeout(err) {
        tracing::debug!(error = %err, "Network timeout error, retryable");
        return true;
    }
    // Before the pattern loops so truncated JSON isn't caught by "invalid".
    if is_stream_truncation_error(err) {
        tracing::debug!(error = %err, "Stream truncated mid-response, retryable");
        return true;
    }
    let msg = chain_text(err).to_lowercase();
    if let Some(p) = RETRYABLE_PATTERNS.iter().find(|p| msg.contains(*p)) {
        tracing::debug!(pattern = p, "Matched retryable error pattern");
        return true;
    }
    if let Some(p) = NON_RETRYABLE_PATTERNS.iter().find(|p| msg.contains(*p)) {
        tracing::debug!(pattern = p, "Matched non-retryable error pattern");
        return false;
    }
    tracing::debug!(error = %err, "Unknown error type, not retrying");
    false
}

/// Parses `Retry-After`: integer seconds or an HTTP-date (RFC 7231 §7.1.3).
/// Zero for empty, invalid or non-positive values.
pub fn parse_retry_after_header(value: &str) -> Duration {
    if value.is_empty() {
        return Duration::ZERO;
    }
    if let Ok(secs) = value.parse::<i64>() {
        if secs > 0 {
            return Duration::from_secs(secs as u64);
        }
    }
    if let Ok(t) = httpdate::parse_http_date(value) {
        if let Ok(d) = t.duration_since(SystemTime::now()) {
            return d;
        }
    }
    Duration::ZERO
}

/// Retry/fallback decision for `err` as `(retryable, rate_limited, retry_after)`.
/// - `retryable`: retry the SAME model with backoff (5xx, timeouts)
/// - `rate_limited`: a 429; caller picks retry vs fallback (`retryable` is false)
/// - `retry_after`: provider's Retry-After (only for a 429 [`StatusError`])
pub fn classify_model_error(err: &DynError) -> (bool, bool, Duration) {
    const NO: (bool, bool, Duration) = (false, false, Duration::ZERO);
    if is_invalid_function_call(err) || is_context_error(err) {
        return NO;
    }
    if find_in_chain::<SchemaEnforcementFailed>(err).is_some() {
        return (true, false, Duration::ZERO);
    }
    if is_context_overflow_error(err) {
        return NO;
    }
    if let Some(se) = find_in_chain::<StatusError>(err) {
        if se.status_code == 429 {
            return (false, true, se.retry_after);
        }
        return (
            is_retryable_status_code(se.status_code) || matches_transient_pattern(err),
            false,
            Duration::ZERO,
        );
    }
    let status_code = extract_http_status_code(err);
    if status_code == 429 {
        return (false, true, Duration::ZERO);
    }
    if status_code != 0 {
        return (
            is_retryable_status_code(status_code) || matches_transient_pattern(err),
            false,
            Duration::ZERO,
        );
    }
    (is_retryable_model_error(err), false, Duration::ZERO)
}

/// User-friendly message: kind-specific advice for overflows, guidance for
/// stream truncation, otherwise `err.to_string()`. Provider-agnostic.
pub fn format_error(err: &DynError) -> String {
    match overflow_kind_of(err) {
        Some(OverflowKind::Wire) => {
            return "Your message is too large for the AI provider. \
                    Try a smaller paste, attach the file separately, or split the content."
                .to_string()
        }
        Some(OverflowKind::Media) => {
            return "An image or file in this conversation is too large for the AI provider. \
                    Try a smaller file or remove it from context."
                .to_string()
        }
        // Names the action, not a /compact command: not every frontend has one.
        Some(OverflowKind::Tokens) => {
            return "The conversation has exceeded the model's context window. \
                    Compact the conversation to reduce its size, or start a new session."
                .to_string()
        }
        None => {}
    }
    if is_stream_truncation_error(err) {
        return "The connection to the model was closed unexpectedly before it completed its response. \
                With local models (e.g. Docker Model Runner), this can happen when an idle or \
                connection timeout in the model server (or a proxy in front of it) drops a silent \
                prefill before the first token, or cuts a long response mid-stream. \
                Try a shorter prompt, or raise the model server's idle/keep-alive timeout."
            .to_string();
    }
    err.to_string()
}

/// [`format_error`] that accepts an optional error (Go `FormatError(nil)` → "").
pub fn format_error_opt(err: Option<&DynError>) -> String {
    err.map(format_error).unwrap_or_default()
}

// ---- provider body parsing --------------------------------------------------

static REQUEST_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(Request-ID:\s*([^)\s]+)\)").expect("valid regex"));

/// Union of provider error bodies (Anthropic, OpenAI, Gemini, proxies).
#[derive(Debug, Default, Deserialize)]
struct ProviderErrorBody {
    #[serde(default)]
    error: Option<ProviderErrorDetail>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ProviderErrorDetail {
    #[serde(default, rename = "type")]
    r#type: Option<String>,
    #[serde(default)]
    message: Option<String>,
    /// string (OpenAI) or number (Gemini)
    #[serde(default)]
    code: Value,
    #[serde(default)]
    param: Value,
    #[serde(default)]
    status: Option<String>,
}

/// Focused details line from `<METHOD> "<URL>": <code> <text>[ (Request-ID: id)] <json>`.
fn parse_provider_error(s: &str) -> Option<String> {
    let body = first_json_object(s)?;
    let parsed: ProviderErrorBody = serde_json::from_str(body).ok()?;
    let mut details = format_provider_error(&parsed);
    if details.is_empty() {
        return None;
    }
    if let Some(c) = REQUEST_ID_RE.captures(s) {
        details.push_str(" (Request-ID: ");
        details.push_str(&c[1]);
        details.push(')');
    }
    Some(details)
}

/// `<type>: <message> (code=…, param=…, status=…)`, falling back to the
/// top-level `message`.
fn format_provider_error(p: &ProviderErrorBody) -> String {
    let Some(e) = p
        .error
        .as_ref()
        .filter(|e| e.message.as_deref().is_some_and(|m| !m.is_empty()))
    else {
        return p.message.clone().unwrap_or_default();
    };
    let ty = e.r#type.as_deref().unwrap_or("");
    let mut msg = e.message.clone().unwrap_or_default();
    if !ty.is_empty() {
        msg = format!("{ty}: {msg}");
    }
    let mut meta = Vec::new();
    let code = scalar_string(&e.code);
    if !code.is_empty() {
        meta.push(format!("code={code}"));
    }
    let param = scalar_string(&e.param);
    if !param.is_empty() {
        meta.push(format!("param={param}"));
    }
    let status = e.status.as_deref().unwrap_or("");
    if !status.is_empty() && !status.eq_ignore_ascii_case(ty) {
        meta.push(format!("status={status}"));
    }
    if !meta.is_empty() {
        msg = format!("{msg} ({})", meta.join(", "));
    }
    msg
}

/// First complete JSON object in `s`, trying each `{` (URLs may contain
/// braces). Parsing is capped at 1 MiB per attempt.
fn first_json_object(s: &str) -> Option<&str> {
    const MAX_JSON_SIZE: usize = 1 << 20;
    let mut pos = 0;
    while let Some(idx) = s[pos..].find('{') {
        let start = pos + idx;
        let mut end = (start + MAX_JSON_SIZE).min(s.len());
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        let mut stream =
            serde_json::Deserializer::from_str(&s[start..end]).into_iter::<serde::de::IgnoredAny>();
        if let Some(Ok(_)) = stream.next() {
            return Some(&s[start..start + stream.byte_offset()]);
        }
        pos = start + 1;
    }
    None
}

/// JSON scalar as text; whole numbers without ".0". "" for null/empty.
fn scalar_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 && f.abs() < 9.2e18 {
                (f as i64).to_string()
            } else {
                format_float_g(f)
            }
        }
        other => other.to_string(),
    }
}

/// Go `strconv.FormatFloat(f, 'g', -1, 64)`.
fn format_float_g(f: f64) -> String {
    if !f.is_finite() {
        return if f.is_nan() {
            "NaN".into()
        } else if f > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        };
    }
    let sci = format!("{f:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..21).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", exp.abs())
    } else {
        format!("{f}")
    }
}

/// Whether `err` carries a status warranting backoff (429, 408, retryable
/// 5xx). Prefers a [`StatusError`]; otherwise regex-matches the message,
/// which can false-positive on port numbers. No context-error handling.
pub fn retryable_http_status(err: &DynError) -> bool {
    let code = extract_http_status_code(err);
    code != 0 && (code == 429 || is_retryable_status_code(code))
}

#[cfg(test)]
mod tests;
