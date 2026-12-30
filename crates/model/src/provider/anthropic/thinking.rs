//! Port of `anthropic/thinking.go`, `capabilities.go`, `thinking_binding.go`
//! and `speed.go`: extended-thinking request shaping and model predicates.

use serde_json::{json, Map, Value};

use super::fallbacks::{fallback_targets, validate_fallback_spec};
use super::Client;
use crate::config::{ModelConfig, ProviderOpts, ThinkingBudget};
use crate::effort;
use crate::modelinfo;
use ruagent_core::{Error, Result};

pub const THINKING_DISPLAY_SUMMARIZED: &str = "summarized";
pub const THINKING_DISPLAY_OMITTED: &str = "omitted";
pub const THINKING_DISPLAY_DISPLAY: &str = "display";
pub const THINKING_DISPLAY_UPDATES: &str = "updates";

/// Go `noThinkingMinOutputTokens`: adaptive models reason even with thinking
/// off, so a tiny cap (titles use 20) would leave no visible output.
pub const NO_THINKING_MIN_OUTPUT_TOKENS: i64 = 256;

/// Go `minThinkingTokens`.
pub const MIN_THINKING_TOKENS: i64 = 1024;

pub const BETA_INTERLEAVED_THINKING: &str = "interleaved-thinking-2025-05-14";
pub const BETA_THINKING_DISPLAY_UPDATES: &str = "thinking-display-updates-2026-08-18";
pub const BETA_THINKING_BINDING_CONTROLS: &str = "thinking-binding-controls-2026-08-01";
pub const BETA_FAST_MODE: &str = "fast-mode-2026-02-01";

/// Go `claudeModel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClaudeModel {
    family: String,
    major: i64,
    minor: i64,
}

impl ClaudeModel {
    pub(crate) fn at_least(&self, family: &str, major: i64, minor: i64) -> bool {
        self.family == family
            && (self.major > major || (self.major == major && self.minor >= minor))
    }
}

fn leading_digits(s: &str) -> (i64, usize) {
    let w = s.bytes().take_while(u8::is_ascii_digit).count();
    (s[..w].parse().unwrap_or(0), w)
}

/// Go `parseClaudeModel`: `claude-<family>-<major>[-<minor>][-<date>]` from
/// bare, gateway-qualified, Bedrock and Vertex ids.
pub(crate) fn parse_claude_model(id: &str) -> Option<ClaudeModel> {
    let lower = id.trim().to_lowercase();
    let mut m = lower.rsplit('/').next().unwrap_or("");
    if let Some(i) = m.find("anthropic.") {
        m = &m[i + "anthropic.".len()..];
    }
    m = m.split_once('@').map_or(m, |(a, _)| a);
    let rest = m.strip_prefix("claude-")?;
    let (family, rest) = rest.split_once('-').unwrap_or((rest, ""));
    let (major, w) = leading_digits(rest);
    if w == 0 || w > 2 {
        return None;
    }
    let mut minor = 0;
    if let Some(tail) = rest[w..].strip_prefix(['-', '.']) {
        let (n, mw) = leading_digits(tail);
        if mw > 0 && mw <= 2 {
            minor = n;
        }
    }
    Some(ClaudeModel {
        family: family.to_owned(),
        major,
        minor,
    })
}

/// Go `usesDefaultThinking`: the model thinks unless told not to.
pub fn uses_default_thinking(model: &str) -> bool {
    if modelinfo::lookup_claude5(model).is_some() {
        return true;
    }
    parse_claude_model(model).is_some_and(|m| {
        m.at_least("opus", 5, 0)
            || m.at_least("sonnet", 5, 0)
            || m.family == "fable"
            || m.family == "mythos"
    })
}

/// Go `requiresThinking`: `thinking: disabled` is rejected.
pub fn requires_thinking(model: &str) -> bool {
    if let Some(c5) = modelinfo::lookup_claude5(model) {
        return !c5.can_disable_thinking;
    }
    parse_claude_model(model).is_some_and(|m| m.family == "fable" || m.family == "mythos")
}

/// Go `checksThinkingPrefix`.
pub fn checks_thinking_prefix(model: &str) -> bool {
    if let Some(c5) = modelinfo::lookup_claude5(model) {
        return c5.checks_thinking_prefix;
    }
    parse_claude_model(model)
        .is_some_and(|m| m.at_least("fable", 5, 1) || m.at_least("mythos", 5, 1))
}

pub fn rejects_sampling(model: &str) -> bool {
    modelinfo::rejects_sampling(model)
}

/// Go `supportsProgressUpdates`.
pub fn supports_progress_updates(model: &str) -> bool {
    parse_claude_model(model).is_some_and(|m| {
        m.at_least("opus", 5, 5)
            || m.at_least("sonnet", 5, 5)
            || m.at_least("fable", 5, 0)
            || m.at_least("mythos", 5, 1)
    })
}

/// Go `anthropicThinkingDisplay`: invalid or non-string values are ignored.
pub fn anthropic_thinking_display(opts: &ProviderOpts) -> Option<&'static str> {
    let v = opts.get("thinking_display")?;
    let Some(s) = v.as_str() else {
        tracing::debug!(key = "thinking_display", expected_type = "string", value = %v, "provider_opts type mismatch, ignoring");
        return None;
    };
    match s.trim().to_lowercase().as_str() {
        THINKING_DISPLAY_SUMMARIZED => Some(THINKING_DISPLAY_SUMMARIZED),
        THINKING_DISPLAY_OMITTED => Some(THINKING_DISPLAY_OMITTED),
        THINKING_DISPLAY_DISPLAY => Some(THINKING_DISPLAY_DISPLAY),
        THINKING_DISPLAY_UPDATES => Some(THINKING_DISPLAY_UPDATES),
        _ => {
            tracing::warn!(
                value = s,
                "Anthropic provider_opts: invalid thinking_display value, ignoring"
            );
            None
        }
    }
}

/// Go `validateThinkingDisplay`: fallback models get the same request, so
/// they are checked too.
pub fn validate_thinking_display(cfg: &ModelConfig) -> Result<()> {
    let Some(display) = anthropic_thinking_display(&cfg.provider_opts) else {
        return Ok(());
    };
    if display != THINKING_DISPLAY_DISPLAY && display != THINKING_DISPLAY_UPDATES {
        return Ok(());
    }
    let models = std::iter::once(cfg.model.clone()).chain(fallback_targets(&cfg.provider_opts));
    for model in models {
        if display == THINKING_DISPLAY_UPDATES {
            if !supports_progress_updates(&model) {
                return Err(Error::Provider(format!(
                    "anthropic: model {model:?} does not support thinking_display: updates"
                )));
            }
            continue;
        }
        if !modelinfo::supports_full_thinking_display(&model) {
            return Err(Error::Provider(format!(
                "anthropic: model {model:?} does not support thinking_display: {THINKING_DISPLAY_DISPLAY:?}; use {THINKING_DISPLAY_SUMMARIZED:?} or {THINKING_DISPLAY_OMITTED:?}"
            )));
        }
    }
    Ok(())
}

/// Go `validateThinkingOptions`.
pub fn validate_thinking_options(cfg: &ModelConfig) -> Result<()> {
    validate_fallback_spec(cfg)?;
    validate_thinking_display(cfg)?;
    if let Some(raw) = cfg.provider_opts.get("thinking_prefix_mismatch") {
        if !matches!(raw.as_str(), Some("error" | "drop_block")) {
            return Err(Error::Provider(
                "anthropic: thinking_prefix_mismatch must be error or drop_block".into(),
            ));
        }
    }
    Ok(())
}

/// Go `validateSpeed`.
pub fn validate_speed(cfg: &ModelConfig) -> Result<()> {
    match cfg.provider_opts.get("speed") {
        None => Ok(()),
        Some(Value::String(s)) if s.is_empty() || s == "fast" || s == "standard" => Ok(()),
        Some(_) => Err(Error::Provider(
            "anthropic: speed must be fast or standard".into(),
        )),
    }
}

/// Go `fastModeEnabled`.
pub fn fast_mode_enabled(opts: &ProviderOpts) -> bool {
    opts.get("speed").and_then(Value::as_str) == Some("fast")
}

/// Go `effortBudgetTokens`: an effort or adaptive budget as Bedrock tokens.
fn effort_budget_tokens(b: &ThinkingBudget) -> Option<i64> {
    let level = match b.adaptive_effort() {
        Some(e) => effort::parse(&e)?,
        None => b.effort_level()?,
    };
    effort::bedrock_tokens(level)
}

/// Go `anthropicThinkingEffort`: the API effort for adaptive or effort
/// budgets; `None` for token budgets.
pub fn anthropic_thinking_effort(b: Option<&ThinkingBudget>) -> Option<String> {
    let b = b?;
    if let Some(e) = b.adaptive_effort() {
        return Some(e);
    }
    effort::for_anthropic(b.effort_level()?).map(str::to_owned)
}

/// Go `defaultAdaptiveDisplay`: newer models omit thinking by default, which
/// would hide reasoning from the UI.
fn default_adaptive_display(display: Option<&'static str>) -> &'static str {
    display.unwrap_or(THINKING_DISPLAY_SUMMARIZED)
}

/// Go `validThinkingTokens`.
fn valid_thinking_tokens(tokens: i64, max_tokens: i64) -> Option<i64> {
    if tokens < MIN_THINKING_TOKENS {
        tracing::warn!(
            tokens,
            "Anthropic thinking_budget below minimum (1024), ignoring"
        );
        return None;
    }
    if tokens >= max_tokens {
        tracing::warn!(
            tokens,
            max_tokens,
            "Anthropic thinking_budget must be less than max_tokens, ignoring"
        );
        return None;
    }
    Some(tokens)
}

fn output_config(body: &mut Map<String, Value>) -> &mut Map<String, Value> {
    let v = body
        .entry("output_config")
        .or_insert_with(|| Value::Object(Map::new()));
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    v.as_object_mut().expect("object")
}

pub(crate) fn set_output_config(body: &mut Map<String, Value>, key: &str, value: Value) {
    output_config(body).insert(key.into(), value);
}

impl Client {
    /// Go `floorMaxTokensForNoThinking`.
    pub(crate) fn floor_max_tokens_for_no_thinking(&self, max_tokens: i64) -> i64 {
        if self.cfg.model_options.no_thinking() && max_tokens < NO_THINKING_MIN_OUTPUT_TOKENS {
            return NO_THINKING_MIN_OUTPUT_TOKENS;
        }
        max_tokens
    }

    /// Go `adjustMaxTokensForThinking`: max_tokens covers thinking + output.
    pub(crate) fn adjust_max_tokens_for_thinking(&self, max_tokens: i64) -> Result<i64> {
        let Some(budget) = self.resolve_thinking_budget() else {
            return Ok(max_tokens);
        };
        if anthropic_thinking_effort(Some(&budget)).is_some() {
            return Ok(max_tokens);
        }
        let thinking = budget.tokens;
        if thinking <= 0 {
            return Ok(max_tokens);
        }
        let min_required = thinking + 1024;
        if max_tokens <= thinking {
            if self.cfg.model_config.max_tokens.is_some() {
                tracing::error!(
                    max_tokens,
                    thinking_budget = thinking,
                    "Anthropic: max_tokens must be greater than thinking_budget"
                );
                return Err(Error::Provider(format!(
                    "anthropic: max_tokens ({max_tokens}) must be greater than thinking_budget ({thinking}); increase max_tokens to at least {min_required}"
                )));
            }
            tracing::info!(
                original_max_tokens = max_tokens,
                thinking_budget = thinking,
                new_max_tokens = min_required,
                "Anthropic: auto-adjusting max_tokens to accommodate thinking_budget"
            );
            // 8192 is the default max_tokens when unspecified.
            return Ok(thinking + 8192);
        }
        Ok(max_tokens)
    }

    /// Go `interleavedThinkingEnabled`: off unless explicitly enabled.
    pub(crate) fn interleaved_thinking_enabled(&self) -> bool {
        match self
            .cfg
            .model_config
            .provider_opts
            .get("interleaved_thinking")
        {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => {
                !matches!(s.trim().to_lowercase().as_str(), "false" | "0" | "no")
            }
            Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
            _ => false,
        }
    }

    /// Go `thinkingBudget`: Claude 5.x thinks by default, so a defaults-time
    /// `none` (turned into WithNoThinking) comes back as an explicit none.
    pub(crate) fn thinking_budget(&self) -> Option<ThinkingBudget> {
        if let Some(b) = &self.cfg.model_config.thinking_budget {
            return Some(b.clone());
        }
        if modelinfo::lookup_claude5(&self.cfg.model_config.model).is_some()
            && self.cfg.model_options.no_thinking()
        {
            return Some(ThinkingBudget::effort("none"));
        }
        None
    }

    /// Go `resolveThinkingBudget`: adapts the configured budget to what the
    /// model accepts, in both directions (token → adaptive on Opus 4.6+,
    /// effort → tokens on pre-adaptive models, issue #3362).
    pub(crate) fn resolve_thinking_budget(&self) -> Option<ThinkingBudget> {
        let model = &self.cfg.model_config.model;
        let Some(budget) = self.thinking_budget() else {
            if checks_thinking_prefix(model) || self.progress_updates_enabled() {
                return Some(ThinkingBudget::effort("adaptive"));
            }
            return None;
        };
        if budget.is_disabled() {
            if requires_thinking(model) {
                return Some(ThinkingBudget::effort("adaptive/low"));
            }
            return Some(budget);
        }
        if anthropic_thinking_effort(Some(&budget)).is_some() {
            if modelinfo::supports_adaptive_thinking(model) {
                return Some(budget);
            }
            let Some(tokens) = effort_budget_tokens(&budget) else {
                return Some(budget);
            };
            tracing::warn!(model = %model, effort = %budget.effort, budget_tokens = tokens, "Anthropic: model does not support adaptive thinking; using token-based thinking budget");
            return Some(ThinkingBudget::tokens(tokens));
        }
        if budget.tokens <= 0
            || (!modelinfo::rejects_token_thinking(model) && !uses_default_thinking(model))
        {
            return Some(budget);
        }
        tracing::warn!(model = %model, thinking_budget_tokens = budget.tokens, "Anthropic: model rejects token-based thinking budgets; switching to adaptive thinking, the token ceiling is not enforced");
        Some(ThinkingBudget::effort("adaptive"))
    }

    /// Go `requestThinks`.
    pub(crate) fn request_thinks(&self) -> bool {
        match self.resolve_thinking_budget() {
            None => uses_default_thinking(&self.cfg.model_config.model),
            Some(b) => !b.is_disabled(),
        }
    }

    /// Go `sendsEffort`: a token budget coerced to adaptive on Claude 5.x
    /// leaves the model's default effort.
    pub(crate) fn sends_effort(&self) -> bool {
        let Some(b) = self.thinking_budget() else {
            return false;
        };
        !(modelinfo::lookup_claude5(&self.cfg.model_config.model).is_some()
            && b.effort.is_empty()
            && b.tokens > 0)
    }

    pub(crate) fn progress_updates_enabled(&self) -> bool {
        anthropic_thinking_display(&self.cfg.model_config.provider_opts)
            == Some(THINKING_DISPLAY_UPDATES)
    }

    /// Go `applyThinkingConfig` / `applyBetaThinkingConfig`. Returns whether
    /// thinking is on (sampling parameters must then be omitted).
    pub(crate) fn apply_thinking_config(
        &self,
        body: &mut Map<String, Value>,
        betas: &mut Vec<String>,
        max_tokens: i64,
        beta: bool,
    ) -> bool {
        let Some(budget) = self.resolve_thinking_budget() else {
            return !beta && uses_default_thinking(&self.cfg.model_config.model);
        };
        if budget.is_disabled() {
            body.insert("thinking".into(), json!({"type": "disabled"}));
            return false;
        }
        let display = anthropic_thinking_display(&self.cfg.model_config.provider_opts);
        if beta && display == Some(THINKING_DISPLAY_UPDATES) {
            betas.push(BETA_THINKING_DISPLAY_UPDATES.into());
        }
        if let Some(effort) = anthropic_thinking_effort(Some(&budget)) {
            let display = default_adaptive_display(display);
            body.insert(
                "thinking".into(),
                json!({"type": "adaptive", "display": display}),
            );
            if self.sends_effort() {
                set_output_config(body, "effort", Value::String(effort.clone()));
            }
            let shown = display;
            tracing::debug!(effort = %effort, display = shown, "Anthropic API using adaptive thinking");
            return true;
        }
        let Some(tokens) = valid_thinking_tokens(budget.tokens, max_tokens) else {
            return false;
        };
        let mut thinking = json!({"type": "enabled", "budget_tokens": tokens});
        if let Some(d) = display {
            thinking["display"] = json!(d);
        }
        body.insert("thinking".into(), thinking);
        let shown = display.unwrap_or("");
        tracing::debug!(
            budget_tokens = tokens,
            display = shown,
            "Anthropic API using thinking_budget"
        );
        true
    }

    /// Go `thinkingBindingBehavior`: prefix-checking models (or fallbacks)
    /// drop invalidated thinking instead of failing the request.
    pub(crate) fn thinking_binding_behavior(&self) -> Option<String> {
        let c = &self.cfg.model_config;
        if let Some(v) = c
            .provider_opts
            .get("thinking_prefix_mismatch")
            .and_then(Value::as_str)
        {
            return Some(v.to_owned());
        }
        std::iter::once(c.model.clone())
            .chain(fallback_targets(&c.provider_opts))
            .any(|m| checks_thinking_prefix(&m))
            .then(|| "drop_block".to_owned())
    }

    /// Go `applyThinkingBinding`: never turns thinking on just for the binding.
    pub(crate) fn apply_thinking_binding(
        &self,
        body: &mut Map<String, Value>,
        betas: &mut Vec<String>,
    ) {
        let Some(behavior) = self.thinking_binding_behavior() else {
            return;
        };
        if let Some(t) = body.get_mut("thinking").and_then(Value::as_object_mut) {
            if matches!(
                t.get("type").and_then(Value::as_str),
                Some("adaptive" | "enabled")
            ) {
                t.insert(
                    "block_binding".into(),
                    json!({"prefix_mismatch_behavior": behavior}),
                );
            }
        }
        betas.push(BETA_THINKING_BINDING_CONTROLS.into());
    }
}

/// Go `thinkingTransformations`: `path: reason` of every `thinking_dropped`
/// input transformation.
pub(crate) fn thinking_transformations(entries: &[Value]) -> Vec<String> {
    entries
        .iter()
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("thinking_dropped"))
        .map(|e| {
            let field = |k| e.get(k).and_then(Value::as_str).unwrap_or("");
            format!("{}: {}", field("path"), field("reason"))
        })
        .collect()
}

/// Go `applySpeed`.
pub(crate) fn apply_speed(
    body: &mut Map<String, Value>,
    betas: &mut Vec<String>,
    opts: &ProviderOpts,
) {
    if !fast_mode_enabled(opts) {
        return;
    }
    body.insert("speed".into(), json!("fast"));
    betas.push(BETA_FAST_MODE.into());
}

#[cfg(test)]
pub(crate) mod tests;
