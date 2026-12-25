//! Port of `anthropic/fallbacks.go`: the request side of server-side
//! fallbacks (`fallbacks` provider_opt, validation, the `fallbacks` param).
//! Attribution of the serving model (`ServedBy`, usage attempts) waits for
//! the matching `chat` fields in core; see docs/port/model.md.

use serde_json::{json, Value};

use super::thinking::{anthropic_thinking_effort, rejects_sampling, MIN_THINKING_TOKENS};
use super::Client;
use crate::config::{ModelConfig, ProviderOpts};
use crate::modelinfo;
use crate::provider::options::ModelOptions;
use ruagent_core::{Error, Result};

pub const BETA_SERVER_SIDE_FALLBACK: &str = "server-side-fallback-2026-07-01";
pub const MAX_FALLBACKS: usize = 3;
const CLAUDE_API_HOST: &str = "api.anthropic.com";

/// Go `fallbackSpec`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FallbackSpec {
    pub default: bool,
    pub models: Vec<String>,
}

impl FallbackSpec {
    pub fn enabled(&self) -> bool {
        self.default || !self.models.is_empty()
    }

    pub fn param(&self) -> Value {
        if self.default {
            return json!("default");
        }
        Value::Array(self.models.iter().map(|m| json!({"model": m})).collect())
    }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float64",
        Value::Number(_) => "int",
        Value::Object(_) => "map[string]interface {}",
        _ => "unknown",
    }
}

/// Go `parseFallbacks`: `"default"` or at most three distinct model ids.
pub fn parse_fallbacks(opts: &ProviderOpts) -> Result<FallbackSpec> {
    let entries = match opts.get("fallbacks") {
        None | Some(Value::Null) => return Ok(FallbackSpec::default()),
        Some(Value::String(s)) if s == "default" => {
            return Ok(FallbackSpec {
                default: true,
                models: vec![],
            })
        }
        Some(Value::String(s)) => {
            return Err(Error::Provider(format!(
                r#"anthropic: fallbacks must be "default" or a list of model IDs, got {s:?}"#
            )))
        }
        Some(Value::Array(a)) => a,
        Some(other) => {
            return Err(Error::Provider(format!(
                r#"anthropic: fallbacks must be "default" or a list of model IDs, got {}"#,
                type_name(other)
            )))
        }
    };
    if entries.len() > MAX_FALLBACKS {
        return Err(Error::Provider(format!(
            "anthropic: fallbacks accepts at most {MAX_FALLBACKS} models, got {}",
            entries.len()
        )));
    }
    let mut models: Vec<String> = Vec::new();
    for e in entries {
        let m = e.as_str().filter(|m| !m.is_empty()).ok_or_else(|| {
            let shown = match e {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            Error::Provider(format!(
                "anthropic: fallbacks entries must be model IDs, got {shown}"
            ))
        })?;
        if models.iter().any(|x| x == m) {
            return Err(Error::Provider(format!(
                "anthropic: fallbacks lists {m:?} twice"
            )));
        }
        models.push(m.to_owned());
    }
    Ok(FallbackSpec {
        default: false,
        models,
    })
}

pub fn fallbacks_enabled(opts: &ProviderOpts) -> bool {
    parse_fallbacks(opts).is_ok_and(|s| s.enabled())
}

/// Go `fallbackTargets`: none for `"default"` (the server picks).
pub fn fallback_targets(opts: &ProviderOpts) -> Vec<String> {
    parse_fallbacks(opts).map(|s| s.models).unwrap_or_default()
}

/// Go `replayedFallbackTargets`: models replayed fallback markers handed the
/// conversation to.
pub fn replayed_fallback_targets(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .filter_map(|m| m.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("fallback"))
        .filter_map(|b| {
            b.pointer("/to/model")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

/// Go `validateFallbackHost`: only the Claude API serves fallbacks.
pub fn validate_fallback_host(cfg: &ModelConfig, gateway: &str) -> Result<()> {
    if !parse_fallbacks(&cfg.provider_opts).is_ok_and(|s| s.enabled()) {
        return Ok(());
    }
    if !gateway.is_empty() {
        return Err(Error::Provider(
            "anthropic: fallbacks requires the Claude API and is not available through a gateway"
                .into(),
        ));
    }
    let base_url = if cfg.base_url.is_empty() {
        std::env::var("ANTHROPIC_BASE_URL").unwrap_or_default()
    } else {
        cfg.base_url.clone()
    };
    if !base_url.is_empty() {
        let ok = reqwest::Url::parse(&base_url)
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(|h| h.eq_ignore_ascii_case(CLAUDE_API_HOST))
            })
            .unwrap_or(false);
        if !ok {
            return Err(Error::Provider(format!(
                "anthropic: fallbacks requires the Claude API and is not available through base URL {base_url:?}"
            )));
        }
    }
    Ok(())
}

/// Go `withoutRejectedSampling`: a no-thinking clone drops sampling a listed
/// fallback rejects.
pub fn without_rejected_sampling(cfg: ModelConfig, auxiliary_no_thinking: bool) -> ModelConfig {
    if !auxiliary_no_thinking
        || !fallback_targets(&cfg.provider_opts)
            .iter()
            .any(|m| rejects_sampling(m))
    {
        return cfg;
    }
    let mut stripped = cfg;
    stripped.temperature = None;
    stripped.top_p = None;
    stripped.provider_opts.remove("top_k");
    stripped
}

/// Go `requestShape`.
#[derive(Debug, Default, PartialEq, Eq)]
struct RequestShape {
    sampling: bool,
    top_k: bool,
    token_thinking: bool,
}

/// Go `sentRequestShape`: mirrors the request builder after budget resolution.
fn sent_request_shape(cfg: &ModelConfig) -> RequestShape {
    let c = Client::bare(cfg.clone(), ModelOptions::default());
    let budget = c.resolve_thinking_budget();
    let adaptive = anthropic_thinking_effort(budget.as_ref()).is_some();
    let thinking = budget
        .as_ref()
        .is_some_and(|b| !b.is_disabled() && (adaptive || b.tokens >= MIN_THINKING_TOKENS));
    let top_k = cfg.provider_opts.contains_key("top_k");
    let primary_rejects = rejects_sampling(&cfg.model);
    RequestShape {
        sampling: !thinking
            && !primary_rejects
            && (cfg.temperature.is_some() || cfg.top_p.is_some()),
        top_k: top_k && !thinking && !primary_rejects,
        token_thinking: thinking && !adaptive && budget.is_some_and(|b| b.tokens > 0),
    }
}

/// Go `validateFallbackSpec`: rules the API enforces with a 400.
pub fn validate_fallback_spec(cfg: &ModelConfig) -> Result<()> {
    let spec = parse_fallbacks(&cfg.provider_opts)?;
    if spec.models.contains(&cfg.model) {
        return Err(Error::Provider(format!(
            "anthropic: fallback {:?} is the same as the model",
            cfg.model
        )));
    }
    if !spec.models.is_empty() {
        let sent = sent_request_shape(cfg);
        for m in &spec.models {
            if sent.sampling && rejects_sampling(m) {
                return Err(Error::Provider(format!("anthropic: the request sends temperature or top_p (thinking is off), which fallback {m:?} rejects; remove them or that fallback")));
            }
            if sent.top_k && rejects_sampling(m) {
                return Err(Error::Provider(format!(
                    "anthropic: the request sends top_k, which fallback {m:?} rejects; remove it or that fallback"
                )));
            }
            if sent.token_thinking && modelinfo::rejects_token_thinking(m) {
                return Err(Error::Provider(format!("anthropic: {} thinks with a token budget, which fallback {m:?} rejects; turn thinking off or remove that fallback", cfg.model)));
            }
        }
    }
    if modelinfo::lookup_claude5(&cfg.model).is_some_and(|m| m.no_server_side_fallback) {
        if !spec.models.is_empty() {
            return Err(Error::Provider(format!(
                "anthropic: {} has no server-side fallback; remove the fallbacks list",
                cfg.model
            )));
        }
        if spec.default {
            tracing::warn!(model = %cfg.model, "Anthropic: fallbacks: default has no effect on this model");
        }
    }
    Ok(())
}

impl Client {
    /// Go `serverSideFallbacksEnabled`: title clones never fall back.
    pub(crate) fn server_side_fallbacks_enabled(&self) -> bool {
        !self.cfg.model_options.generating_title()
            && fallbacks_enabled(&self.cfg.model_config.provider_opts)
    }
}

#[cfg(test)]
mod tests;
