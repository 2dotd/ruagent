//! Port of `dmr/configure.go`: model-runner `_configure` wire types, request
//! builders, and `provider_opts` parsing/validation.
//!
//! Error-text policy: user-facing `provider_opts` validation errors go through
//! `anyhow` → `Error::Other` (transparent Display keeps the exact Go text);
//! HTTP plumbing errors use `Error::Provider` (internal — Go only debug-logs
//! `configureModel` failures).

use std::time::Duration;

use ruagent_core::{Context, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::{ModelConfig, ProviderOpts, ThinkingBudget};
use crate::httpclient::{HttpClient, RetryPolicy};

/// Go `configureTimeout`.
const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(10);

const ENGINE_LLAMA_CPP: &str = "llama.cpp";
pub(crate) const ENGINE_VLLM: &str = "vllm";

/// Go `noThinkingMinOutputTokens`: the floor enforced for NoThinking requests
/// that also supply a small MaxTokens cap (e.g. session title generation sets
/// max_tokens=20). Even with `chat_template_kwargs.enable_thinking=false`,
/// some engines/templates still emit a few reasoning tokens before visible
/// output, so a tiny cap can leave the visible text starved. The floor only
/// raises a user-supplied cap; if MaxTokens is unset there is nothing to floor
/// (see client.rs for the nil-guarded application site). Mirrors the OpenAI
/// provider's 256-token floor.
pub(crate) const NO_THINKING_MIN_OUTPUT_TOKENS: i64 = 256;

/// Mirrors model-runner's scheduling.ConfigureRequest (Go `configureRequest`).
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub(crate) struct ConfigureRequest {
    #[serde(flatten)]
    pub backend: ConfigureBackendConfig,
    pub model: String,
    /// Go `Mode *string` + `omitempty`: nil omits, a pointer to "" is sent.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub mode: Option<String>,
    /// Go `RawRuntimeFlags string json:"raw-runtime-flags,omitempty"` — the
    /// kebab-case wire key matters: model-runner ignores `raw_runtime_flags`.
    #[serde(
        rename = "raw-runtime-flags",
        skip_serializing_if = "String::is_empty",
        default
    )]
    pub raw_runtime_flags: String,
}

/// Mirrors model-runner's inference.BackendConfiguration
/// (Go `configureBackendConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct ConfigureBackendConfig {
    /// Go `*int32` + `omitempty`: pointer semantics — Some(0) is sent.
    #[serde(rename = "context-size", skip_serializing_if = "Option::is_none", default)]
    pub context_size: Option<i32>,
    /// Go `[]string` + `omitempty`: nil and empty both omit.
    #[serde(rename = "runtime-flags", skip_serializing_if = "Vec::is_empty", default)]
    pub runtime_flags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub speculative: Option<SpeculativeDecodingRequest>,
    /// Wire key is snake_case in model-runner (Go `keep_alive`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub keep_alive: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub vllm: Option<VllmConfig>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub llamacpp: Option<LlamaCppConfig>,
}

/// Mirrors model-runner's inference.VLLMConfig for POST /engines/_configure
/// (Go `vllmConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct VllmConfig {
    /// Go `map[string]any` + `omitempty`: nil and empty both omit.
    #[serde(
        rename = "hf-overrides",
        skip_serializing_if = "Map::is_empty",
        default
    )]
    pub hf_overrides: Map<String, Value>,
    /// Go `*float64` + `omitempty`: pointer semantics — Some(0.0) is sent.
    #[serde(
        rename = "gpu-memory-utilization",
        skip_serializing_if = "Option::is_none",
        default
    )]
    pub gpu_memory_utilization: Option<f64>,
}

/// Mirrors model-runner's inference.LlamaCppConfig for POST /engines/_configure
/// (Go `llamaCppConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct LlamaCppConfig {
    #[serde(
        rename = "reasoning-budget",
        skip_serializing_if = "Option::is_none",
        default
    )]
    pub reasoning_budget: Option<i32>,
}

/// Mirrors model-runner's inference.SpeculativeDecodingConfig
/// (Go `speculativeDecodingRequest`); all fields are Go `omitempty` scalars.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct SpeculativeDecodingRequest {
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub draft_model: String,
    #[serde(skip_serializing_if = "is_zero_i64", default)]
    pub num_tokens: i64,
    #[serde(skip_serializing_if = "is_zero_f64", default)]
    pub min_acceptance_rate: f64,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

/// Go `speculativeDecodingOpts` (the parsed, unvalidated form).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SpeculativeDecodingOpts {
    pub draft_model: String,
    pub num_tokens: i64,
    pub acceptance_rate: f64,
}

/// Go `configureModel`: sends model configuration to Model Runner via
/// POST /engines/_configure. Go falls back to a default `http.Client` when
/// nil; RU always receives the client (never nil).
pub(crate) async fn configure_model(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
    model: &str,
    backend: &ConfigureBackendConfig,
    mode: Option<&str>,
    raw_runtime_flags: &str,
) -> Result<()> {
    let configure_url = build_configure_url(base_url);
    let req_data = serde_json::to_vec(&build_configure_request(
        model,
        backend,
        mode,
        raw_runtime_flags,
    ))
    .map_err(|e| Error::Provider(format!("failed to marshal configure request: {e}")))?;

    let req = http
        .inner()
        .post(&configure_url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(req_data)
        .build()
        .map_err(|e| Error::Provider(format!("failed to create configure request: {e}")))?;

    tracing::debug!(
        model,
        url = %configure_url,
        context_size = ?backend.context_size,
        runtime_flags = ?backend.runtime_flags,
        raw_runtime_flags,
        mode = ?mode,
        speculative = ?backend.speculative,
        llamacpp = ?backend.llamacpp,
        keep_alive = ?backend.keep_alive,
        vllm = ?backend.vllm,
        "Sending model configure request"
    );

    tokio::time::timeout(CONFIGURE_TIMEOUT, async move {
        let resp = http
            .send(ctx, req, RetryPolicy::none())
            .await
            .map_err(|e| Error::Provider(format!("configure request failed: {e}")))?;
        let status = resp.status().as_u16();
        if status != 202 {
            let body = resp.text().await.unwrap_or_default();
            return Err(Error::Provider(format!(
                "configure request failed with status {status}: {}",
                body.trim()
            )));
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        Error::Provider("configure request failed: context deadline exceeded".into())
    })??;

    tracing::debug!(model, "Model configure completed");
    Ok(())
}

/// Go `buildConfigureURL`: derives the /engines/_configure endpoint URL from
/// the OpenAI base URL. Handles:
/// - `http://host:port/engines/v1/` → `http://host:port/engines/_configure`
/// - `http://_/exp/vDD4.40/engines/v1` → `http://_/exp/vDD4.40/engines/_configure`
/// - `http://host:port/engines/llama.cpp/v1/` → `http://host:port/engines/llama.cpp/_configure`
pub(crate) fn build_configure_url(base_url: &str) -> String {
    match reqwest::Url::parse(base_url) {
        Ok(mut u) => {
            let path = u.path();
            let trimmed = path.strip_suffix('/').unwrap_or(path);
            let trimmed = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
            let new_path = format!("{trimmed}/_configure");
            // Go assigns u.Path directly (no error path); this url version's
            // set_path cannot fail for these inputs.
            u.set_path(&new_path);
            u.to_string()
        }
        // Go: url.Parse error → plain string surgery on the raw base URL.
        Err(_) => {
            let trimmed = base_url.strip_suffix('/').unwrap_or(base_url);
            let trimmed = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
            format!("{trimmed}/_configure")
        }
    }
}

/// Go `buildConfigureBackendConfig`.
pub(crate) fn build_configure_backend_config(
    context_size: Option<i64>,
    runtime_flags: &[String],
    spec_opts: Option<&SpeculativeDecodingOpts>,
    llama_cpp: Option<&LlamaCppConfig>,
    vllm: Option<&VllmConfig>,
    keep_alive: Option<&str>,
) -> ConfigureBackendConfig {
    let mut cfg = ConfigureBackendConfig {
        runtime_flags: runtime_flags.to_vec(),
        llamacpp: llama_cpp.cloned(),
        vllm: vllm.cloned(),
        keep_alive: keep_alive.map(str::to_string),
        ..Default::default()
    };
    if let Some(v) = context_size {
        if v > i32::MAX as i64 {
            tracing::warn!(
                requested = v,
                clamped = i32::MAX,
                "context_size exceeds int32 max; clamping"
            );
            cfg.context_size = Some(i32::MAX);
        } else if v >= 0 {
            // 0 ≤ v ≤ i32::MAX is guaranteed by the two guards.
            cfg.context_size = Some(v as i32);
        } else {
            tracing::warn!(requested = v, "context_size is negative; ignoring");
        }
    }
    if let Some(so) = spec_opts {
        cfg.speculative = Some(SpeculativeDecodingRequest {
            draft_model: so.draft_model.clone(),
            num_tokens: so.num_tokens,
            min_acceptance_rate: so.acceptance_rate,
        });
    }
    cfg
}

/// Go `buildConfigureRequest`: constructs the JSON request body for
/// POST /engines/_configure. `mode` and `raw_runtime_flags` are top-level
/// ConfigureRequest fields (not part of BackendConfiguration); pass None / ""
/// to omit.
pub(crate) fn build_configure_request(
    model: &str,
    backend: &ConfigureBackendConfig,
    mode: Option<&str>,
    raw_runtime_flags: &str,
) -> ConfigureRequest {
    ConfigureRequest {
        backend: backend.clone(),
        model: model.to_string(),
        mode: mode.map(str::to_string),
        raw_runtime_flags: raw_runtime_flags.to_string(),
    }
}

/// Go `parseFloat64`: attempts to parse a value as float64 from various types.
pub(crate) fn parse_float64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return None;
            }
            t.parse::<f64>().ok()
        }
        _ => None,
    }
}

/// Go `parseInt`: attempts to parse a value as an int from various types.
pub(crate) fn parse_int(v: &Value) -> Option<i64> {
    parse_float64(v).map(|f| f as i64)
}

/// Go `%T` approximation for `serde_json::Value`s in error text. The exact
/// name depends on how the value was decoded (Go: JSON → float64, YAML/literal
/// → int/uint64); integer numbers render as `int`, non-integers as `float64`
/// (ledger deviation).
fn go_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "<nil>",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_i64() || n.is_u64() => "int",
        Value::Number(_) => "float64",
        Value::String(_) => "string",
        Value::Array(_) => "[]interface {}",
        Value::Object(_) => "map[string]interface {}",
    }
}

/// Go `strconv.ParseBool` accepted spellings.
fn parse_go_bool(s: &str) -> Option<bool> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// Go `parseBoolOpt`: extracts a boolean provider_opts value. It accepts a
/// native bool or a string parseable by `strconv.ParseBool` ("true", "false",
/// "1", "0", ...) and returns false when the key is absent. An unparseable or
/// wrong-typed value is reported as an error so the caller can fail fast.
pub(crate) fn parse_bool_opt(opts: &ProviderOpts, key: &str) -> Result<bool> {
    if opts.is_empty() {
        return Ok(false);
    }
    let Some(v) = opts.get(key) else {
        return Ok(false);
    };
    match v {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => match parse_go_bool(s.trim()) {
            Some(b) => Ok(b),
            None => Err(anyhow::anyhow!(
                "provider_opts: {key:?} must be a boolean, got {s:?}"
            )
            .into()),
        },
        other => Err(anyhow::anyhow!(
            "provider_opts: {key:?} must be a boolean, got {}",
            go_type_name(other)
        )
        .into()),
    }
}

/// Go `parseInt64Value`: parses an int64 from YAML/JSON-decoded values.
/// goccy/go-yaml decodes a positive integer as uint64 (see #4522); serde_json
/// keeps i64/u64/f64 forms, all mapped here.
pub(crate) fn parse_int64_value(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                // Go: uint64 above MaxInt64 is not an int64.
                i64::try_from(u).ok()
            } else {
                n.as_f64().map(|f| f as i64)
            }
        }
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return None;
            }
            t.parse::<i64>().ok()
        }
        _ => None,
    }
}

/// Go `parseContextSize`: extracts context_size from provider_opts.
/// Returns None when unset, letting model-runner use its default. The
/// model-level context_size is deliberately not read: it is accounting
/// metadata and must never reconfigure the engine.
pub(crate) fn parse_context_size(opts: &ProviderOpts) -> Option<i64> {
    if opts.is_empty() {
        return None;
    }
    let v = opts.get("context_size")?;
    parse_int64_value(v)
}

/// Go `resolveReasoningBudget`: normalizes a ThinkingBudget to a token count
/// understood by model-runner backends. Returns `(budget, ok)`:
/// - unset → `(0, false)` — budget unset, caller should omit the field entirely
/// - disabled → `(0, true)` — budget explicitly disabled, caller should send 0
/// - tokens ≠ 0 or effort set → `(tokens, true)` — explicit token count
/// - adaptive / unknown effort → `(-1, true)` — unlimited
/// - named effort → mapped token count
pub(crate) fn resolve_reasoning_budget(tb: Option<&ThinkingBudget>) -> (i64, bool) {
    let Some(tb) = tb else {
        return (0, false);
    };
    if tb.is_disabled() {
        return (0, true);
    }
    if tb.tokens != 0 || tb.effort.is_empty() {
        return (tb.tokens, true);
    }
    if tb.is_adaptive() {
        return (-1, true);
    }
    if let Some(tok) = tb.effort_tokens() {
        return (tok, true);
    }
    (-1, true) // unknown effort → unlimited
}

/// Go `buildLlamaCppConfig`: constructs the llamacpp engine configuration from
/// the model config. Currently maps thinking_budget to model-runner's
/// `llamacpp.reasoning-budget`. Returns None when no relevant config is set.
pub(crate) fn build_llama_cpp_config(cfg: Option<&ModelConfig>) -> Option<LlamaCppConfig> {
    let cfg = cfg?;
    let (budget, ok) = resolve_reasoning_budget(cfg.thinking_budget.as_ref());
    if !ok {
        return None;
    }
    // Go: int32(budget) — the resolved budget fits in int32.
    Some(LlamaCppConfig {
        reasoning_budget: Some(budget as i32),
    })
}

/// Go `buildVLLMRequestFields`: constructs per-request extra fields for the
/// vLLM engine. Currently maps thinking_budget to vLLM's
/// `thinking_token_budget` sampling parameter. Returns None when no extra
/// fields are needed.
pub(crate) fn build_vllm_request_fields(cfg: Option<&ModelConfig>) -> Option<Value> {
    let cfg = cfg?;
    let (budget, ok) = resolve_reasoning_budget(cfg.thinking_budget.as_ref());
    if !ok {
        return None;
    }
    Some(serde_json::json!({ "thinking_token_budget": budget }))
}

/// Go `dmrParseResult`: bundles every piece of model-runner configuration
/// that can be derived from a ModelConfig. Returning a struct keeps the
/// surface ergonomic as more fields are added.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DmrParseResult {
    pub context_size: Option<i64>,
    pub runtime_flags: Vec<String>,
    pub raw_runtime_flags: String,
    pub spec_opts: Option<SpeculativeDecodingOpts>,
    pub llama_cpp: Option<LlamaCppConfig>,
    pub vllm: Option<VllmConfig>,
    pub keep_alive: Option<String>,
    pub mode: Option<String>,
    pub supports_images: bool,
    pub supports_pdf: bool,
}

/// Go `parseDMRProviderOpts`: extracts DMR-specific provider options from the
/// model config: context size, runtime flags, speculative decoding settings,
/// backend-specific structured options, and top-level ConfigureRequest fields
/// (mode, keep_alive, raw_runtime_flags).
///
/// `engine` is the active model-runner backend (e.g. "llama.cpp", "vllm",
/// "mlx", "sglang"). Any validation error on a user-supplied field is
/// returned so the caller can fail fast rather than round-tripping the server
/// and reading the 4xx body.
pub(crate) fn parse_dmr_provider_opts(
    engine: &str,
    cfg: Option<&ModelConfig>,
) -> Result<DmrParseResult> {
    let mut res = DmrParseResult::default();
    let Some(cfg) = cfg else {
        return Ok(res);
    };

    res.context_size = parse_context_size(&cfg.provider_opts);

    if engine.is_empty() || engine == ENGINE_LLAMA_CPP {
        res.llama_cpp = build_llama_cpp_config(Some(cfg));
    }

    if engine == ENGINE_VLLM {
        res.vllm = parse_vllm_config(&cfg.provider_opts)?;
    }

    res.keep_alive = parse_keep_alive(&cfg.provider_opts)?;

    res.mode = parse_mode(&cfg.provider_opts)?;

    res.raw_runtime_flags = parse_raw_runtime_flags(&cfg.provider_opts)?;

    res.supports_images = parse_bool_opt(&cfg.provider_opts, "supports_images")?;

    res.supports_pdf = parse_bool_opt(&cfg.provider_opts, "supports_pdf")?;

    tracing::debug!(provider_opts = ?cfg.provider_opts, engine, "DMR provider opts");

    if cfg.provider_opts.is_empty() {
        return Ok(res);
    }

    res.runtime_flags = parse_runtime_flags(&cfg.provider_opts);
    res.spec_opts = parse_speculative_opts(&cfg.provider_opts);

    if !res.runtime_flags.is_empty() && !res.raw_runtime_flags.is_empty() {
        return Err(anyhow::anyhow!(
            "provider_opts: cannot set both runtime_flags and raw_runtime_flags; pick one"
        )
        .into());
    }

    Ok(res)
}

/// Go `parseVLLMConfig`: extracts vLLM-specific configuration from
/// provider_opts. Currently supports `gpu_memory_utilization` and
/// `hf_overrides` keys. Returns nil when none of the keys are present or all
/// values are invalid. `hf_overrides` is validated client-side with the same
/// key rules model-runner enforces (see model-runner's
/// pkg/inference/hf_overrides.go).
pub(crate) fn parse_vllm_config(opts: &ProviderOpts) -> Result<Option<VllmConfig>> {
    if opts.is_empty() {
        return Ok(None);
    }

    let mut vllm = VllmConfig::default();
    let mut any = false;

    if let Some(gpu_mem) = opts.get("gpu_memory_utilization") {
        if let Some(val) = parse_float64(gpu_mem) {
            if !(0.0..=1.0).contains(&val) {
                return Err(anyhow::anyhow!(
                    "provider_opts.gpu_memory_utilization must be between 0.0 and 1.0, got {val}"
                )
                .into());
            }
            vllm.gpu_memory_utilization = Some(val);
            any = true;
        }
    }

    if let Some(Value::Object(overrides)) = opts.get("hf_overrides") {
        validate_hf_overrides(overrides)?;
        vllm.hf_overrides = overrides.clone();
        any = true;
    }

    if any {
        Ok(Some(vllm))
    } else {
        Ok(None)
    }
}

/// Go `validHFOverridesKeyRegex` (`^[a-zA-Z_][a-zA-Z0-9_]*$`), scanned
/// manually: the `regex` crate is not a model-crate dependency and the
/// pattern is a simple character check.
fn valid_hf_overrides_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Go `validateHFOverrides`: mirrors inference.HFOverrides.Validate() from
/// model-runner so the client can fail fast on bad input instead of waiting
/// for a 400.
pub(crate) fn validate_hf_overrides(overrides: &Map<String, Value>) -> Result<()> {
    for (key, value) in overrides {
        if !valid_hf_overrides_key(key) {
            return Err(anyhow::anyhow!(
                "invalid hf_overrides key {key:?}: must contain only alphanumeric characters and underscores, and start with a letter or underscore"
            )
            .into());
        }
        validate_hf_overrides_value(key, value)?;
    }
    Ok(())
}

fn validate_hf_overrides_value(key: &str, value: &Value) -> Result<()> {
    match value {
        // Go accepts string, bool, every numeric type and nil.
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(()),
        Value::Array(items) => {
            for (i, elem) in items.iter().enumerate() {
                validate_hf_overrides_value(&format!("{key}[{i}]"), elem)?;
            }
            Ok(())
        }
        Value::Object(nested) => {
            for (nested_key, nested_value) in nested {
                if !valid_hf_overrides_key(nested_key) {
                    return Err(anyhow::anyhow!(
                        "invalid hf_overrides nested key {nested_key:?} in {key:?}: must contain only alphanumeric characters and underscores, and start with a letter or underscore"
                    )
                    .into());
                }
                validate_hf_overrides_value(&format!("{key}.{nested_key}"), nested_value)?;
            }
            Ok(())
        }
    }
}

/// Go `parseKeepAlive`: extracts keep_alive from provider_opts and validates
/// it using the same rules as model-runner's inference.ParseKeepAlive:
/// - Go duration strings: "5m", "1h", "30s"
/// - "0" to unload immediately
/// - Any negative value ("-1", "-1m") to keep loaded forever
///
/// Returns None when unset, letting model-runner use its default (5 minutes).
pub(crate) fn parse_keep_alive(opts: &ProviderOpts) -> Result<Option<String>> {
    if opts.is_empty() {
        return Ok(None);
    }
    let Some(v) = opts.get("keep_alive") else {
        return Ok(None);
    };
    let Value::String(s) = v else {
        return Err(anyhow::anyhow!(
            "provider_opts.keep_alive must be a string (e.g. \"5m\", \"1h\", \"-1\"), got {}",
            go_type_name(v)
        )
        .into());
    };
    let s = s.trim().to_string();
    if s.is_empty() {
        return Err(anyhow::anyhow!("provider_opts.keep_alive must not be empty").into());
    }
    validate_keep_alive(&s)?;
    Ok(Some(s))
}

/// Go `validateKeepAlive`: enforces the same rules as model-runner's
/// inference.ParseKeepAlive.
fn validate_keep_alive(s: &str) -> Result<()> {
    if s == "0" || s == "-1" {
        return Ok(());
    }
    parse_go_duration(s)
        .map_err(|e| anyhow::anyhow!("invalid keep_alive duration {s:?}: {e}"))?;
    Ok(())
}

/// Go `time.ParseDuration` syntax: optional sign, then one or more
/// (decimal, unit) pairs with units ns|us|µs|μs|ms|s|m|h. Only the syntax is
/// validated — magnitudes are not range-checked (Go also rejects int64-ns
/// overflow; ledger deviation). Error texts mirror Go's `time` package
/// prefixes; no dmr test asserts them beyond the "invalid keep_alive" prefix.
fn parse_go_duration(s: &str) -> std::result::Result<(), &'static str> {
    let mut rest = s.strip_prefix(['+', '-']).unwrap_or(s);
    if rest.is_empty() {
        return Err("time: invalid duration");
    }
    while !rest.is_empty() {
        let digit_end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digit_end == 0 {
            return Err("time: invalid duration");
        }
        let (_, after) = rest.split_at(digit_end);
        let unit_len = if after.is_empty() {
            return Err("time: missing unit in duration");
        } else if after.starts_with("ns")
            || after.starts_with("us")
            || after.starts_with("\u{b5}s")
            || after.starts_with("\u{3bc}s")
            || after.starts_with("ms")
        {
            2
        } else if after.starts_with('h') || after.starts_with('m') || after.starts_with('s') {
            1
        } else {
            return Err("time: unknown unit");
        };
        rest = &rest[digit_end + unit_len..];
    }
    Ok(())
}

/// Go `validModes`: mirrors the set accepted by model-runner's ParseBackendMode.
const VALID_MODES: [&str; 4] = ["completion", "embedding", "reranking", "image-generation"];

/// Go `parseMode`: extracts mode from provider_opts. When unset the scheduler
/// auto-detects mode from the request path, so None is the safe default.
pub(crate) fn parse_mode(opts: &ProviderOpts) -> Result<Option<String>> {
    if opts.is_empty() {
        return Ok(None);
    }
    let Some(v) = opts.get("mode") else {
        return Ok(None);
    };
    let Value::String(s) = v else {
        return Err(anyhow::anyhow!(
            "provider_opts.mode must be a string, got {}",
            go_type_name(v)
        )
        .into());
    };
    let s = s.trim().to_string();
    if !VALID_MODES.contains(&s.as_str()) {
        return Err(anyhow::anyhow!(
            "provider_opts.mode {s:?} is invalid; must be one of: completion, embedding, reranking, image-generation"
        )
        .into());
    }
    Ok(Some(s))
}

/// Go `parseRawRuntimeFlags`: extracts raw_runtime_flags as a single
/// shell-style string. Model-runner parses this via shellwords; keep user
/// validation minimal and reject empty/whitespace-only values.
pub(crate) fn parse_raw_runtime_flags(opts: &ProviderOpts) -> Result<String> {
    if opts.is_empty() {
        return Ok(String::new());
    }
    let Some(v) = opts.get("raw_runtime_flags") else {
        return Ok(String::new());
    };
    let Value::String(s) = v else {
        return Err(anyhow::anyhow!(
            "provider_opts.raw_runtime_flags must be a string, got {}",
            go_type_name(v)
        )
        .into());
    };
    if s.trim().is_empty() {
        return Ok(String::new());
    }
    Ok(s.clone())
}

/// Go `parseRuntimeFlags`: extracts the "runtime_flags" key from provider
/// opts.
pub(crate) fn parse_runtime_flags(opts: &ProviderOpts) -> Vec<String> {
    let Some(v) = opts.get("runtime_flags") else {
        return Vec::new();
    };
    match v {
        // Go: []any → fmt.Sprint per item; strings stay verbatim.
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        // Go: strings.Fields(strings.ReplaceAll(t, ",", " ")).
        Value::String(s) => s
            .replace(',', " ")
            .split_whitespace()
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

/// Go `parseSpeculativeOpts`: extracts speculative decoding options from
/// provider opts.
pub(crate) fn parse_speculative_opts(opts: &ProviderOpts) -> Option<SpeculativeDecodingOpts> {
    let mut so = SpeculativeDecodingOpts::default();
    let mut found = false;

    match opts.get("speculative_draft_model") {
        Some(Value::String(s)) if !s.is_empty() => {
            so.draft_model = s.clone();
            found = true;
        }
        _ => {}
    }
    if let Some(v) = opts.get("speculative_num_tokens") {
        if let Some(n) = parse_int(v) {
            so.num_tokens = n;
            found = true;
        }
    }
    if let Some(v) = opts.get("speculative_acceptance_rate") {
        if let Some(f) = parse_float64(v) {
            so.acceptance_rate = f;
            found = true;
        }
    }

    found.then_some(so)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Port of `TestParseContextSizeFromYAMLInteger`
    /// (configure_context_size_test.go).
    ///
    /// Go decodes the opts from YAML, where goccy/go-yaml renders a bare
    /// integer as uint64 (the `require.True(isUint)` assertion); serde_json
    /// decodes it as an integer number instead, so that decode-specific
    /// assertion is adapted away and the numeric behaviour is what remains
    /// (ledger deviation).
    #[test]
    fn parse_context_size_from_yaml_integer() {
        let cfg: ModelConfig = serde_json::from_value(json!({
            "provider": "dmr",
            "model": "ai/qwen3",
            "provider_opts": { "context_size": 64000 }
        }))
        .unwrap();

        assert_eq!(parse_context_size(&cfg.provider_opts), Some(64000));

        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(res.context_size, Some(64000));
    }

    /// Port of `TestParseInt64ValueNumericForms`
    /// (configure_context_size_test.go). Go's uint64 cases map onto
    /// serde_json's u64/i64 number forms.
    #[test]
    fn parse_int64_value_numeric_forms() {
        assert_eq!(parse_int64_value(&json!(64000u64)), Some(64000));
        // Go: uint64(math.MaxUint64) is not an int64.
        assert_eq!(parse_int64_value(&Value::from(u64::MAX)), None);
        assert_eq!(parse_int64_value(&json!(" 64000 ")), Some(64000));

        assert_eq!(parse_context_size(&ProviderOpts::new()), None);
        let mut opts = ProviderOpts::new();
        opts.insert("context_size".into(), json!(true));
        assert_eq!(parse_context_size(&opts), None);
    }

    /// provider_opts fixture: (key, value) pairs into a fresh `ProviderOpts`.
    fn opts(pairs: &[(&str, Value)]) -> ProviderOpts {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect()
    }

    /// Port of `TestBuildConfigureURL` (client_test.go): 7 sub-cases —
    /// standard engines path with/without trailing slash, Docker Desktop
    /// experimental prefix with/without trailing slash, backend-scoped path,
    /// container internal host, custom port.
    #[test]
    fn build_configure_url_variants() {
        for (base, expected) in [
            (
                "http://127.0.0.1:12434/engines/v1/",
                "http://127.0.0.1:12434/engines/_configure",
            ),
            (
                "http://127.0.0.1:12434/engines/v1",
                "http://127.0.0.1:12434/engines/_configure",
            ),
            (
                "http://_/exp/vDD4.40/engines/v1",
                "http://_/exp/vDD4.40/engines/_configure",
            ),
            (
                "http://_/exp/vDD4.40/engines/v1/",
                "http://_/exp/vDD4.40/engines/_configure",
            ),
            (
                "http://127.0.0.1:12434/engines/llama.cpp/v1/",
                "http://127.0.0.1:12434/engines/llama.cpp/_configure",
            ),
            (
                "http://model-runner.docker.internal/engines/v1/",
                "http://model-runner.docker.internal/engines/_configure",
            ),
            (
                "http://localhost:8080/engines/v1/",
                "http://localhost:8080/engines/_configure",
            ),
        ] {
            assert_eq!(build_configure_url(base), expected, "base {base}");
        }
    }

    /// Port of `TestBuildConfigureRequest` (client_test.go): 7 sub-cases —
    /// all options, without speculative, without context size, minimal,
    /// llama.cpp reasoning budget, context-size clamp above int32 max,
    /// negative context size ignored.
    #[test]
    fn build_configure_request_cases() {
        // with all options
        let spec = SpeculativeDecodingOpts {
            draft_model: "ai/qwen3:1B".into(),
            num_tokens: 5,
            acceptance_rate: 0.8,
        };
        let backend = build_configure_backend_config(
            Some(8192),
            &["--threads".to_string(), "8".to_string()],
            Some(&spec),
            None,
            None,
            None,
        );
        let req = build_configure_request("ai/qwen3:14B-Q6_K", &backend, None, "");
        assert_eq!(req.model, "ai/qwen3:14B-Q6_K");
        assert_eq!(req.backend.context_size, Some(8192));
        assert_eq!(req.backend.runtime_flags, ["--threads", "8"]);
        let spec = req.backend.speculative.as_ref().expect("speculative");
        assert_eq!(spec.draft_model, "ai/qwen3:1B");
        assert_eq!(spec.num_tokens, 5);
        assert!((spec.min_acceptance_rate - 0.8).abs() < 0.001);
        assert_eq!(req.mode, None);
        assert_eq!(req.raw_runtime_flags, "");
        assert_eq!(req.backend.keep_alive, None);
        assert_eq!(req.backend.vllm, None);

        // without speculative options
        let backend = build_configure_backend_config(
            Some(4096),
            &["--threads".to_string(), "8".to_string()],
            None,
            None,
            None,
            None,
        );
        let req = build_configure_request("ai/qwen3:14B-Q6_K", &backend, None, "");
        assert_eq!(req.model, "ai/qwen3:14B-Q6_K");
        assert_eq!(req.backend.context_size, Some(4096));
        assert_eq!(req.backend.runtime_flags, ["--threads", "8"]);
        assert!(req.backend.speculative.is_none());
        assert_eq!(req.mode, None);
        assert_eq!(req.raw_runtime_flags, "");
        assert_eq!(req.backend.keep_alive, None);
        assert_eq!(req.backend.vllm, None);

        // without context size
        let spec = SpeculativeDecodingOpts {
            draft_model: "ai/qwen3:1B".into(),
            num_tokens: 5,
            acceptance_rate: 0.0,
        };
        let backend = build_configure_backend_config(None, &[], Some(&spec), None, None, None);
        let req = build_configure_request("ai/qwen3:14B-Q6_K", &backend, None, "");
        assert_eq!(req.model, "ai/qwen3:14B-Q6_K");
        assert_eq!(req.backend.context_size, None);
        assert!(req.backend.runtime_flags.is_empty());
        let spec = req.backend.speculative.as_ref().expect("speculative");
        assert_eq!(spec.draft_model, "ai/qwen3:1B");
        assert_eq!(spec.num_tokens, 5);
        assert_eq!(req.mode, None);
        assert_eq!(req.raw_runtime_flags, "");
        assert_eq!(req.backend.keep_alive, None);
        assert_eq!(req.backend.vllm, None);

        // minimal config
        let backend = build_configure_backend_config(None, &[], None, None, None, None);
        let req = build_configure_request("ai/qwen3:14B-Q6_K", &backend, None, "");
        assert_eq!(req.model, "ai/qwen3:14B-Q6_K");
        assert_eq!(req.backend.context_size, None);
        assert!(req.backend.runtime_flags.is_empty());
        assert!(req.backend.speculative.is_none());
        assert!(req.backend.llamacpp.is_none());
        assert_eq!(req.mode, None);
        assert_eq!(req.raw_runtime_flags, "");
        assert_eq!(req.backend.keep_alive, None);
        assert_eq!(req.backend.vllm, None);

        // with llama.cpp reasoning budget
        let llama = LlamaCppConfig {
            reasoning_budget: Some(16384),
        };
        let backend = build_configure_backend_config(None, &[], None, Some(&llama), None, None);
        let req = build_configure_request("ai/qwen3:14B-Q6_K", &backend, None, "");
        let llama = req.backend.llamacpp.as_ref().expect("llamacpp");
        assert_eq!(llama.reasoning_budget, Some(16384));
        assert_eq!(req.mode, None);
        assert_eq!(req.raw_runtime_flags, "");
        assert_eq!(req.backend.keep_alive, None);
        assert_eq!(req.backend.vllm, None);

        // context size above int32 max is clamped
        let backend =
            build_configure_backend_config(Some(i32::MAX as i64 + 1), &[], None, None, None, None);
        let req = build_configure_request("ai/qwen3:14B-Q6_K", &backend, None, "");
        assert_eq!(req.backend.context_size, Some(i32::MAX));

        // negative context size is ignored
        let backend = build_configure_backend_config(Some(-1), &[], None, None, None, None);
        let req = build_configure_request("ai/qwen3:14B-Q6_K", &backend, None, "");
        assert_eq!(
            req.backend.context_size, None,
            "negative context size should be ignored"
        );
    }

    /// Port of `TestConfigureModelViaAPI` (client_test.go): 3 sub-cases —
    /// successful configuration (202 + captured body), server error (500),
    /// server conflict (409). Go asserts the request method/path/content-type
    /// in the handler; RU reads them back from `received_requests`.
    #[tokio::test]
    async fn configure_model_via_api() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        // successful configuration
        {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/engines/_configure"))
                .respond_with(ResponseTemplate::new(202))
                .mount(&server)
                .await;

            let spec = SpeculativeDecodingOpts {
                draft_model: "ai/qwen3:1B".into(),
                num_tokens: 5,
                acceptance_rate: 0.8,
            };
            let backend = build_configure_backend_config(
                Some(8192),
                &["--threads".to_string(), "8".to_string()],
                Some(&spec),
                None,
                None,
                None,
            );
            configure_model(
                &Context::background(),
                &HttpClient::new(),
                &format!("{}/engines/v1/", server.uri()),
                "ai/qwen3:14B",
                &backend,
                None,
                "",
            )
            .await
            .expect("configure should succeed");

            let reqs = server.received_requests().await.unwrap();
            assert_eq!(reqs.len(), 1);
            let req = &reqs[0];
            assert_eq!(req.url.path(), "/engines/_configure");
            assert_eq!(
                req.headers
                    .get("content-type")
                    .and_then(|v| v.to_str().ok()),
                Some("application/json")
            );
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["model"], json!("ai/qwen3:14B"));
            assert_eq!(body["context-size"], json!(8192));
            assert_eq!(body["runtime-flags"], json!(["--threads", "8"]));
            assert_eq!(body["speculative"]["draft_model"], json!("ai/qwen3:1B"));
            assert_eq!(body["speculative"]["num_tokens"], json!(5));
            assert!(
                (body["speculative"]["min_acceptance_rate"]
                    .as_f64()
                    .unwrap()
                    - 0.8)
                    .abs()
                    < 0.001
            );
        }

        // server returns error
        {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/engines/_configure"))
                .respond_with(ResponseTemplate::new(500).set_body_string("internal error"))
                .mount(&server)
                .await;

            let backend = build_configure_backend_config(None, &[], None, None, None, None);
            let err = configure_model(
                &Context::background(),
                &HttpClient::new(),
                &format!("{}/engines/v1/", server.uri()),
                "ai/qwen3:14B",
                &backend,
                None,
                "",
            )
            .await
            .unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("500"), "unexpected error: {msg}");
            assert!(msg.contains("internal error"), "unexpected error: {msg}");
        }

        // server returns conflict
        {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/engines/_configure"))
                .respond_with(ResponseTemplate::new(409).set_body_string("runner already active"))
                .mount(&server)
                .await;

            let backend = build_configure_backend_config(None, &[], None, None, None, None);
            let err = configure_model(
                &Context::background(),
                &HttpClient::new(),
                &format!("{}/engines/v1/", server.uri()),
                "ai/qwen3:14B",
                &backend,
                None,
                "",
            )
            .await
            .unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("409"), "unexpected error: {msg}");
            assert!(msg.contains("runner already active"), "unexpected error: {msg}");
        }
    }

    /// Port of `TestParseDMRProviderOptsWithSpeculativeDecoding`
    /// (client_test.go): context_size, runtime_flags and the three
    /// speculative keys all parse; no thinking budget → no llamacpp config.
    #[test]
    fn parse_dmr_provider_opts_with_speculative_decoding() {
        let cfg = ModelConfig {
            provider_opts: opts(&[
                ("context_size", json!(16384)),
                ("speculative_draft_model", json!("ai/qwen3:1B")),
                ("speculative_num_tokens", json!("5")),
                ("speculative_acceptance_rate", json!("0.75")),
                ("runtime_flags", json!(["--threads", "8"])),
            ]),
            max_tokens: Some(4096),
            ..Default::default()
        };

        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(res.context_size, Some(16384));
        assert_eq!(res.runtime_flags, ["--threads", "8"]);
        let spec = res.spec_opts.as_ref().expect("spec_opts");
        assert_eq!(spec.draft_model, "ai/qwen3:1B");
        assert_eq!(spec.num_tokens, 5);
        assert!((spec.acceptance_rate - 0.75).abs() < 0.001);
        assert!(res.llama_cpp.is_none());
    }

    /// Port of `TestParseDMRProviderOptsWithoutSpeculativeDecoding`
    /// (client_test.go): max_tokens alone never produces a context_size.
    #[test]
    fn parse_dmr_provider_opts_without_speculative_decoding() {
        let cfg = ModelConfig {
            provider_opts: opts(&[("runtime_flags", json!(["--threads", "8"]))]),
            max_tokens: Some(4096),
            ..Default::default()
        };

        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(
            res.context_size, None,
            "context_size not in provider_opts, should be nil regardless of max_tokens"
        );
        assert_eq!(res.runtime_flags, ["--threads", "8"]);
        assert!(res.spec_opts.is_none());
        assert!(res.llama_cpp.is_none());
    }

    /// Port of `TestParseDMRProviderOptsContextSizeFromProviderOpts`
    /// (client_test.go).
    #[test]
    fn parse_dmr_provider_opts_context_size_from_provider_opts() {
        let cfg = ModelConfig {
            provider_opts: opts(&[("context_size", json!(32768))]),
            max_tokens: Some(4096),
            ..Default::default()
        };

        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(res.context_size, Some(32768));
        assert!(res.runtime_flags.is_empty());
        assert!(res.spec_opts.is_none());
        assert!(res.llama_cpp.is_none());
    }

    /// Port of `TestParseDMRProviderOptsContextSizeNeitherSet`
    /// (client_test.go).
    #[test]
    fn parse_dmr_provider_opts_context_size_neither_set() {
        let cfg = ModelConfig {
            provider: "dmr".into(),
            model: "ai/qwen3".into(),
            ..Default::default()
        };

        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(res.context_size, None);
        assert!(res.runtime_flags.is_empty());
        assert!(res.spec_opts.is_none());
        assert!(res.llama_cpp.is_none());
    }

    /// Port of `TestParseDMRProviderOptsThinkingBudget`
    /// (client_test.go): 5 sub-cases — llama.cpp effort/tokens/disabled,
    /// empty engine defaults to llama.cpp, vllm engine skips llamacpp.
    #[test]
    fn parse_dmr_provider_opts_thinking_budget() {
        // llama.cpp: effort maps to token budget
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::effort("medium")),
            ..Default::default()
        };
        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(res.llama_cpp.expect("llama_cpp").reasoning_budget, Some(8192));

        // llama.cpp: explicit tokens
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::tokens(2048)),
            ..Default::default()
        };
        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(
            res.llama_cpp.expect("llama_cpp").reasoning_budget,
            Some(2048)
        );

        // llama.cpp: disabled
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::effort("none")),
            ..Default::default()
        };
        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(res.llama_cpp.expect("llama_cpp").reasoning_budget, Some(0));

        // empty engine defaults to llama.cpp
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::tokens(4096)),
            ..Default::default()
        };
        let res = parse_dmr_provider_opts("", Some(&cfg)).unwrap();
        assert_eq!(
            res.llama_cpp.expect("llama_cpp").reasoning_budget,
            Some(4096)
        );

        // vllm engine: no llamacpp config (thinking handled per-request)
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::effort("high")),
            ..Default::default()
        };
        let res = parse_dmr_provider_opts("vllm", Some(&cfg)).unwrap();
        assert!(
            res.llama_cpp.is_none(),
            "vllm engine should not produce llamacpp config; thinking_budget is sent per-request instead"
        );
    }

    /// Port of `TestParseVLLMConfig` (client_test.go): 13 sub-cases covering
    /// empty/irrelevant opts, gpu_memory_utilization forms and range
    /// validation, hf_overrides shapes and key validation.
    #[test]
    fn parse_vllm_config_cases() {
        // nil opts returns nil (RU: empty ProviderOpts stands in for Go's nil)
        assert!(parse_vllm_config(&ProviderOpts::new()).unwrap().is_none());

        // empty opts returns nil
        assert!(parse_vllm_config(&opts(&[])).unwrap().is_none());

        // unrelated opts returns nil
        assert!(parse_vllm_config(&opts(&[("foo", json!("bar"))]))
            .unwrap()
            .is_none());

        // gpu_memory_utilization as float
        let got = parse_vllm_config(&opts(&[("gpu_memory_utilization", json!(0.9))]))
            .unwrap()
            .expect("vllm config");
        assert!((got.gpu_memory_utilization.unwrap() - 0.9).abs() < 0.001);
        assert!(got.hf_overrides.is_empty());

        // gpu_memory_utilization as string
        let got = parse_vllm_config(&opts(&[("gpu_memory_utilization", json!("0.75"))]))
            .unwrap()
            .expect("vllm config");
        assert!((got.gpu_memory_utilization.unwrap() - 0.75).abs() < 0.001);

        // gpu_memory_utilization with invalid type is ignored
        assert!(
            parse_vllm_config(&opts(&[("gpu_memory_utilization", json!([1, 2]))]))
                .unwrap()
                .is_none()
        );

        // gpu_memory_utilization out of range returns error
        for val in [-0.1, 1.5, 2.0] {
            let err = parse_vllm_config(&opts(&[("gpu_memory_utilization", json!(val))]))
                .unwrap_err();
            assert!(
                err.to_string().contains("gpu_memory_utilization"),
                "expected error for gpu_memory_utilization={val}, got {err}"
            );
        }

        // hf_overrides as map
        let overrides = json!({"max_model_len": 4096, "dtype": "bfloat16"});
        let got = parse_vllm_config(&opts(&[("hf_overrides", overrides.clone())]))
            .unwrap()
            .expect("vllm config");
        assert_eq!(got.hf_overrides["max_model_len"], json!(4096));
        assert_eq!(got.hf_overrides["dtype"], json!("bfloat16"));
        assert_eq!(got.hf_overrides.len(), 2);
        assert_eq!(got.gpu_memory_utilization, None);

        // hf_overrides with non-map value is ignored
        assert!(
            parse_vllm_config(&opts(&[("hf_overrides", json!("not-a-map"))]))
                .unwrap()
                .is_none()
        );

        // hf_overrides with invalid key returns error
        let err = parse_vllm_config(&opts(&[(
            "hf_overrides",
            json!({"--malicious": "bad"}),
        )]))
        .unwrap_err();
        assert!(
            err.to_string().contains("invalid hf_overrides key"),
            "unexpected error: {err}"
        );

        // hf_overrides with invalid nested key returns error
        let err = parse_vllm_config(&opts(&[(
            "hf_overrides",
            json!({"good_key": {"--bad": 1}}),
        )]))
        .unwrap_err();
        assert!(
            err.to_string().contains("invalid hf_overrides nested key"),
            "unexpected error: {err}"
        );

        // hf_overrides with valid nested values is accepted
        let overrides = json!({
            "rope_scaling": { "type": "yarn", "factor": 2.0 },
            "tags": ["v1", "v2"],
        });
        let got = parse_vllm_config(&opts(&[("hf_overrides", overrides.clone())]))
            .unwrap()
            .expect("vllm config");
        assert_eq!(got.hf_overrides["rope_scaling"]["type"], json!("yarn"));
        assert!((got.hf_overrides["rope_scaling"]["factor"].as_f64().unwrap() - 2.0).abs() < 0.001);
        assert_eq!(got.hf_overrides["tags"], json!(["v1", "v2"]));
        assert_eq!(got.hf_overrides.len(), 2);

        // both options together
        let got = parse_vllm_config(&opts(&[
            ("gpu_memory_utilization", json!(0.85)),
            ("hf_overrides", json!({"dtype": "float16"})),
        ]))
        .unwrap()
        .expect("vllm config");
        assert!((got.gpu_memory_utilization.unwrap() - 0.85).abs() < 0.001);
        assert_eq!(got.hf_overrides["dtype"], json!("float16"));
    }

    /// Port of `TestParseDMRProviderOptsVLLMEngine` (client_test.go): 3
    /// sub-cases — vllm engine populates vllm config, llama.cpp engine
    /// ignores vllm opts, end-to-end flow into the configure request JSON.
    #[test]
    fn parse_dmr_provider_opts_vllm_engine() {
        // vllm engine populates vllm config
        let cfg = ModelConfig {
            provider_opts: opts(&[
                ("gpu_memory_utilization", json!(0.9)),
                ("hf_overrides", json!({"max_model_len": 8192})),
            ]),
            ..Default::default()
        };
        let res = parse_dmr_provider_opts("vllm", Some(&cfg)).unwrap();
        assert!(
            res.llama_cpp.is_none(),
            "llamacpp config should not be set for vllm engine"
        );
        let vllm = res.vllm.as_ref().expect("vllm config");
        assert!((vllm.gpu_memory_utilization.expect("gpu") - 0.9).abs() < 0.001);
        assert_eq!(vllm.hf_overrides["max_model_len"], json!(8192));

        // llama.cpp engine ignores vllm opts
        let cfg = ModelConfig {
            provider_opts: opts(&[
                ("gpu_memory_utilization", json!(0.9)),
                ("hf_overrides", json!({"dtype": "float16"})),
            ]),
            ..Default::default()
        };
        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert!(
            res.vllm.is_none(),
            "vllm config should not be set for llama.cpp engine"
        );

        // vllm engine flows end-to-end into configure request JSON
        let cfg = ModelConfig {
            provider_opts: opts(&[
                ("gpu_memory_utilization", json!(0.85)),
                ("hf_overrides", json!({"test_key": "test-value"})),
            ]),
            ..Default::default()
        };
        let res = parse_dmr_provider_opts("vllm", Some(&cfg)).unwrap();
        let backend = build_configure_backend_config(
            res.context_size,
            &res.runtime_flags,
            res.spec_opts.as_ref(),
            res.llama_cpp.as_ref(),
            res.vllm.as_ref(),
            None,
        );
        let req = build_configure_request("ai/vllm-model", &backend, None, "");
        let parsed = serde_json::to_value(&req).unwrap();
        assert!(
            (parsed["vllm"]["gpu-memory-utilization"].as_f64().unwrap() - 0.85).abs() < 0.001,
            "vllm key should be present in JSON"
        );
        assert_eq!(parsed["vllm"]["hf-overrides"]["test_key"], json!("test-value"));
    }

    /// Port of `TestBuildVLLMRequestFields` (client_test.go): 7 sub-cases —
    /// nil config, nil budget, disabled (0), explicit tokens, medium/high
    /// effort mappings, adaptive (-1).
    #[test]
    fn build_vllm_request_fields_cases() {
        // nil config returns nil
        assert!(build_vllm_request_fields(None).is_none());

        // nil budget returns nil
        let cfg = ModelConfig::default();
        assert!(build_vllm_request_fields(Some(&cfg)).is_none());

        // disabled (effort none) returns 0
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::effort("none")),
            ..Default::default()
        };
        let fields = build_vllm_request_fields(Some(&cfg)).expect("fields");
        assert_eq!(fields["thinking_token_budget"], json!(0));

        // explicit token count
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::tokens(4096)),
            ..Default::default()
        };
        let fields = build_vllm_request_fields(Some(&cfg)).expect("fields");
        assert_eq!(fields["thinking_token_budget"], json!(4096));

        // effort medium maps to 8192
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::effort("medium")),
            ..Default::default()
        };
        let fields = build_vllm_request_fields(Some(&cfg)).expect("fields");
        assert_eq!(fields["thinking_token_budget"], json!(8192));

        // effort high maps to 16384
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::effort("high")),
            ..Default::default()
        };
        let fields = build_vllm_request_fields(Some(&cfg)).expect("fields");
        assert_eq!(fields["thinking_token_budget"], json!(16384));

        // adaptive returns -1 (unlimited)
        let cfg = ModelConfig {
            thinking_budget: Some(ThinkingBudget::effort("adaptive")),
            ..Default::default()
        };
        let fields = build_vllm_request_fields(Some(&cfg)).expect("fields");
        assert_eq!(fields["thinking_token_budget"], json!(-1));
    }

    /// Port of `TestResolveReasoningBudget` (client_test.go): 12 sub-cases —
    /// nil, disabled forms, explicit tokens (incl. -1 dynamic), named effort
    /// mappings, adaptive forms, unknown effort.
    #[test]
    fn resolve_reasoning_budget_cases() {
        for (input, want_budget, want_ok) in [
            (None, 0, false),
            (Some(ThinkingBudget::tokens(0)), 0, true),
            (Some(ThinkingBudget::effort("none")), 0, true),
            (Some(ThinkingBudget::tokens(4096)), 4096, true),
            (Some(ThinkingBudget::tokens(-1)), -1, true),
            (Some(ThinkingBudget::effort("minimal")), 1024, true),
            (Some(ThinkingBudget::effort("low")), 2048, true),
            (Some(ThinkingBudget::effort("medium")), 8192, true),
            (Some(ThinkingBudget::effort("high")), 16384, true),
            (Some(ThinkingBudget::effort("adaptive")), -1, true),
            (Some(ThinkingBudget::effort("adaptive/low")), -1, true),
            (Some(ThinkingBudget::effort("unknown")), -1, true),
        ] {
            let (got_budget, got_ok) = resolve_reasoning_budget(input.as_ref());
            assert_eq!(got_budget, want_budget, "input {input:?}");
            assert_eq!(got_ok, want_ok, "input {input:?}");
        }
    }

    /// Port of `TestConfigureRequestJSONSerialization` (client_test.go): 3
    /// sub-cases — full request wire keys, minimal request omits nil fields,
    /// schema-parity fields (mode/raw-runtime-flags/keep_alive/vllm).
    #[test]
    fn configure_request_json_serialization() {
        // full request serializes correctly
        {
            let req = ConfigureRequest {
                backend: ConfigureBackendConfig {
                    context_size: Some(8192),
                    runtime_flags: vec!["--keep-alive".into(), "5m".into()],
                    speculative: Some(SpeculativeDecodingRequest {
                        draft_model: "ai/qwen3:1B".into(),
                        num_tokens: 5,
                        min_acceptance_rate: 0.8,
                    }),
                    keep_alive: None,
                    vllm: None,
                    llamacpp: Some(LlamaCppConfig {
                        reasoning_budget: Some(-1),
                    }),
                },
                model: "ai/qwen3:14B".into(),
                mode: None,
                raw_runtime_flags: String::new(),
            };
            let parsed = serde_json::to_value(&req).unwrap();
            assert_eq!(parsed["model"], json!("ai/qwen3:14B"));
            assert_eq!(parsed["context-size"], json!(8192));
            assert_eq!(parsed["runtime-flags"], json!(["--keep-alive", "5m"]));
            assert_eq!(parsed["speculative"]["draft_model"], json!("ai/qwen3:1B"));
            assert_eq!(parsed["speculative"]["num_tokens"], json!(5));
            assert!(
                (parsed["speculative"]["min_acceptance_rate"]
                    .as_f64()
                    .unwrap()
                    - 0.8)
                    .abs()
                    < 0.001
            );
            assert!(
                (parsed["llamacpp"]["reasoning-budget"].as_f64().unwrap() + 1.0).abs() < 0.001
            );
        }

        // minimal request omits nil fields
        {
            let req = ConfigureRequest {
                model: "ai/qwen3:14B".into(),
                ..Default::default()
            };
            let parsed = serde_json::to_value(&req).unwrap();
            assert_eq!(parsed["model"], json!("ai/qwen3:14B"));
            for key in [
                "context-size",
                "runtime-flags",
                "speculative",
                "llamacpp",
                "mode",
                "raw-runtime-flags",
                "keep_alive",
                "vllm",
            ] {
                assert!(parsed.get(key).is_none(), "{key} should be omitted");
            }
        }

        // schema parity fields serialize with expected keys
        {
            let req = ConfigureRequest {
                backend: ConfigureBackendConfig {
                    keep_alive: Some("5m".into()),
                    vllm: Some(VllmConfig {
                        hf_overrides: serde_json::from_value(json!({"foo": "bar"})).unwrap(),
                        gpu_memory_utilization: Some(0.9),
                    }),
                    ..Default::default()
                },
                model: "ai/qwen3:14B".into(),
                mode: Some("completion".into()),
                raw_runtime_flags: "--foo --bar".into(),
            };
            let parsed = serde_json::to_value(&req).unwrap();
            assert_eq!(parsed["mode"], json!("completion"));
            assert_eq!(parsed["raw-runtime-flags"], json!("--foo --bar"));
            assert_eq!(parsed["keep_alive"], json!("5m"));
            assert_eq!(parsed["vllm"]["hf-overrides"]["foo"], json!("bar"));
            assert!((parsed["vllm"]["gpu-memory-utilization"].as_f64().unwrap() - 0.9).abs() < 0.001);
        }
    }

    /// Port of `TestParseKeepAlive` (client_test.go): 6 sub-cases — nil/unset
    /// opts, valid durations, non-string, empty, bad duration.
    #[test]
    fn parse_keep_alive_cases() {
        // nil opts returns nil (RU: empty ProviderOpts stands in for Go's nil)
        assert_eq!(parse_keep_alive(&ProviderOpts::new()).unwrap(), None);

        // unset returns nil
        assert_eq!(
            parse_keep_alive(&opts(&[("other", json!(1))])).unwrap(),
            None
        );

        // valid durations
        for v in ["5m", "1h", "30s", "2h30m", "0", "-1"] {
            let got = parse_keep_alive(&opts(&[("keep_alive", json!(v))]))
                .unwrap_or_else(|e| panic!("value {v:?} should be valid: {e}"));
            assert_eq!(got.as_deref(), Some(v));
        }

        // non-string rejected
        let err = parse_keep_alive(&opts(&[("keep_alive", json!(300))])).unwrap_err();
        assert!(err.to_string().contains("must be a string"), "got {err}");

        // empty string rejected
        assert!(parse_keep_alive(&opts(&[("keep_alive", json!("   "))])).is_err());

        // bad duration rejected
        let err = parse_keep_alive(&opts(&[("keep_alive", json!("not-a-duration"))])).unwrap_err();
        assert!(err.to_string().contains("invalid keep_alive"), "got {err}");
    }

    /// Port of `TestParseMode` (client_test.go): 5 sub-cases — nil/unset
    /// opts, valid modes, unknown mode, non-string.
    #[test]
    fn parse_mode_cases() {
        // nil opts returns nil (RU: empty ProviderOpts stands in for Go's nil)
        assert_eq!(parse_mode(&ProviderOpts::new()).unwrap(), None);

        // unset returns nil
        assert_eq!(parse_mode(&opts(&[("other", json!(1))])).unwrap(), None);

        // valid modes accepted
        for m in ["completion", "embedding", "reranking", "image-generation"] {
            let got = parse_mode(&opts(&[("mode", json!(m))]))
                .unwrap_or_else(|e| panic!("mode {m:?} should be valid: {e}"));
            assert_eq!(got.as_deref(), Some(m));
        }

        // unknown mode rejected
        let err = parse_mode(&opts(&[("mode", json!("nonsense"))])).unwrap_err();
        assert!(err.to_string().contains("invalid"), "got {err}");

        // non-string rejected
        let err = parse_mode(&opts(&[("mode", json!(1))])).unwrap_err();
        assert!(err.to_string().contains("must be a string"), "got {err}");
    }

    /// Port of `TestParseRawRuntimeFlags` (client_test.go): 4 sub-cases —
    /// unset, set, whitespace-only, non-string.
    #[test]
    fn parse_raw_runtime_flags_cases() {
        // unset returns empty (RU: empty ProviderOpts stands in for Go's nil)
        assert_eq!(parse_raw_runtime_flags(&ProviderOpts::new()).unwrap(), "");

        // set returns value
        assert_eq!(
            parse_raw_runtime_flags(&opts(&[("raw_runtime_flags", json!("--foo bar"))])).unwrap(),
            "--foo bar"
        );

        // whitespace only returns empty
        assert_eq!(
            parse_raw_runtime_flags(&opts(&[("raw_runtime_flags", json!("   "))])).unwrap(),
            ""
        );

        // non-string rejected
        assert!(parse_raw_runtime_flags(&opts(&[("raw_runtime_flags", json!(123))])).is_err());
    }

    /// Port of `TestParseDMRProviderOptsKeepAliveAndMode`
    /// (client_test.go).
    #[test]
    fn parse_dmr_provider_opts_keep_alive_and_mode() {
        let cfg = ModelConfig {
            provider_opts: opts(&[("keep_alive", json!("10m")), ("mode", json!("embedding"))]),
            ..Default::default()
        };

        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        assert_eq!(res.keep_alive.as_deref(), Some("10m"));
        assert_eq!(res.mode.as_deref(), Some("embedding"));
    }

    /// Port of `TestParseDMRProviderOptsRejectsBothRuntimeFlagVariants`
    /// (client_test.go).
    #[test]
    fn parse_dmr_provider_opts_rejects_both_runtime_flag_variants() {
        let cfg = ModelConfig {
            provider_opts: opts(&[
                ("runtime_flags", json!(["--threads", "8"])),
                ("raw_runtime_flags", json!("--threads 8")),
            ]),
            ..Default::default()
        };

        let err = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap_err();
        assert!(err.to_string().contains("cannot set both"), "got {err}");
    }

    /// Port of `TestParseDMRProviderOptsPropagatesValidationError`
    /// (client_test.go): 3 sub-cases — bad keep_alive, bad mode, bad
    /// hf_overrides (vllm engine) all fail the whole parse.
    #[test]
    fn parse_dmr_provider_opts_propagates_validation_error() {
        // bad keep_alive fails parseDMRProviderOpts
        let cfg = ModelConfig {
            provider_opts: opts(&[("keep_alive", json!("banana"))]),
            ..Default::default()
        };
        assert!(parse_dmr_provider_opts("llama.cpp", Some(&cfg)).is_err());

        // bad mode fails parseDMRProviderOpts
        let cfg = ModelConfig {
            provider_opts: opts(&[("mode", json!("banana"))]),
            ..Default::default()
        };
        assert!(parse_dmr_provider_opts("llama.cpp", Some(&cfg)).is_err());

        // bad hf_overrides fails parseDMRProviderOpts (vllm engine)
        let cfg = ModelConfig {
            provider_opts: opts(&[("hf_overrides", json!({"--bad": 1}))]),
            ..Default::default()
        };
        assert!(parse_dmr_provider_opts("vllm", Some(&cfg)).is_err());
    }

    /// Port of `TestConfigureRequestTopLevelFieldsEndToEnd`
    /// (client_test.go): parse → backend config → request → JSON keeps the
    /// top-level keep_alive/mode/raw-runtime-flags fields.
    #[test]
    fn configure_request_top_level_fields_end_to_end() {
        let cfg = ModelConfig {
            provider_opts: opts(&[
                ("keep_alive", json!("-1")),
                ("mode", json!("completion")),
                ("raw_runtime_flags", json!("--threads 8 --ctx 4096")),
            ]),
            ..Default::default()
        };

        let res = parse_dmr_provider_opts("llama.cpp", Some(&cfg)).unwrap();
        let backend = build_configure_backend_config(
            res.context_size,
            &res.runtime_flags,
            res.spec_opts.as_ref(),
            res.llama_cpp.as_ref(),
            res.vllm.as_ref(),
            res.keep_alive.as_deref(),
        );
        let req = build_configure_request("ai/qwen3", &backend, res.mode.as_deref(), &res.raw_runtime_flags);

        let parsed = serde_json::to_value(&req).unwrap();
        assert_eq!(parsed["model"], json!("ai/qwen3"));
        assert_eq!(parsed["keep_alive"], json!("-1"));
        assert_eq!(parsed["mode"], json!("completion"));
        assert_eq!(parsed["raw-runtime-flags"], json!("--threads 8 --ctx 4096"));
    }
}
