//! Port of `dmr/configure.go`: model-runner `_configure` wire types, request
//! builders, and `provider_opts` parsing/validation.
//!
//! Error-text policy: user-facing `provider_opts` validation errors go through
//! `anyhow` → `Error::Other` (transparent Display keeps the exact Go text);
//! HTTP plumbing errors use `Error::Provider` (internal — Go only debug-logs
//! `configureModel` failures).

// client.rs / context.rs consume these in the following slices; Go keeps
// everything here package-private, and the crate has no package-private.
#![allow(dead_code)]

use std::time::Duration;

use ruagent_core::{Context, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::{ModelConfig, ProviderOpts, ThinkingBudget};
use crate::httpclient::{HttpClient, RetryPolicy};

/// Go `configureTimeout`.
const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(10);

const ENGINE_LLAMA_CPP: &str = "llama.cpp";
const ENGINE_VLLM: &str = "vllm";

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
    #[serde(skip_serializing_if = "String::is_empty", default)]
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
    use serde_json::json;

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
}
