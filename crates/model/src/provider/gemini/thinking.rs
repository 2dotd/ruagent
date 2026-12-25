//! Port of `gemini/thinking.go`: maps the thinking configuration onto Gemini
//! thinking levels. The effort ladder comes from the platform port of
//! `modelinfo.SupportedThinkingLevels` ([`crate::modelinfo::supported_thinking_levels`]);
//! the store-based gating comes from
//! [`crate::modelinfo::resolve_gemini_thinking_support`], mirroring Go's split
//! between `Client.supportsThinking` and the name-based ladder.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Map, Value};

use crate::config::ThinkingBudget;
use crate::effort::{self, Level};
use crate::modelinfo;
use crate::modelsdev::{Id, Store};

/// Go `minNoThinkingOutputTokens`: keeps a small explicit max_output_tokens
/// from being consumed by the reasoning Gemini always does, even at the
/// lowest level.
pub const MIN_NO_THINKING_OUTPUT_TOKENS: i64 = 512;

/// Wire values of `interactions.ThinkingSummaries` (lowercase strings).
pub const SUMMARIES_AUTO: &str = "auto";
pub const SUMMARIES_NONE: &str = "none";

/// Go `Client.clampWarnOnce` / `Client.tokenBudgetWarnOnce` /
/// `Client.unsupportedParamsWarnOnce`: each warning fires at most once per
/// client. Crate-visible so the request builder and tests share one state.
#[derive(Debug, Default)]
pub struct WarnFlags {
    pub(crate) clamp: AtomicBool,
    pub(crate) token_budget: AtomicBool,
    pub(crate) unsupported_params: AtomicBool,
}

/// Go `(c *Client).supportsThinking`.
pub fn supports_thinking(store: Option<&Store>, id: &Id, model: &str) -> bool {
    modelinfo::resolve_gemini_thinking_support(store, id, model)
}

/// Go `modelinfo.SupportedThinkingLevels("google", model)`: the ordered
/// levels for the google family (name-based, no store gating).
fn supported_thinking_levels(model_id: &str) -> Vec<Level> {
    modelinfo::supported_thinking_levels("google", model_id)
}

/// Go `applyThinking`: maps the thinking configuration onto Gemini thinking
/// levels. See https://ai.google.dev/gemini-api/docs/thinking. `config` is
/// the generationConfig object under construction (snake_case wire keys).
pub fn apply_thinking(
    model: &str,
    store: Option<&Store>,
    id: &Id,
    no_thinking: bool,
    budget: Option<&ThinkingBudget>,
    flags: &WarnFlags,
    config: &mut Map<String, Value>,
) {
    if no_thinking || budget.is_some_and(|b| b.is_disabled()) {
        if supports_thinking(store, id, model) {
            apply_lowest_thinking(config);
        }
        return;
    }

    let Some(budget) = budget else { return };
    config.insert("thinking_summaries".into(), json!(SUMMARIES_AUTO));

    if budget.is_adaptive() {
        // Plain "adaptive" leaves the level unset so the model uses its default.
        let norm = budget.effort.trim().to_lowercase();
        if let Some(sub) = norm.strip_prefix("adaptive/") {
            if let Some(level) = thinking_level(model, sub, flags) {
                config.insert("thinking_level".into(), json!(level));
            }
        }
        return;
    }

    if let Some(level) = thinking_level(model, &budget.effort, flags) {
        config.insert("thinking_level".into(), json!(level));
        return;
    }

    // -1 is the "dynamic" budget, which is the model default.
    if budget.tokens > 0 && !flags.token_budget.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            model,
            tokens = budget.tokens,
            "Gemini models only accept effort levels for thinking_budget; ignoring token budget so the model default applies"
        );
    }
}

/// Go `applyLowestThinking`: used where thinking should be off: Gemini models
/// that think cannot disable it, so they get the lowest level instead.
pub fn apply_lowest_thinking(config: &mut Map<String, Value>) {
    config.insert("thinking_level".into(), json!("low"));
    config.insert("thinking_summaries".into(), json!(SUMMARIES_NONE));
    if let Some(max) = config.get("max_output_tokens").and_then(Value::as_i64) {
        if max < MIN_NO_THINKING_OUTPUT_TOKENS {
            config.insert(
                "max_output_tokens".into(),
                json!(MIN_NO_THINKING_OUTPUT_TOKENS),
            );
        }
    }
}

/// Go `(c *Client).thinkingLevel`: maps an effort string to the nearest level
/// the model supports.
fn thinking_level(model: &str, effort_str: &str, flags: &WarnFlags) -> Option<&'static str> {
    let l = effort::parse(effort_str)?;
    if l == Level::None {
        return None;
    }
    let supported = supported_thinking_levels(model);
    let clamped = effort::clamp(&supported, l);
    if clamped != l && !flags.clamp.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            model,
            requested = %l,
            effective = %clamped,
            "Gemini: clamped unsupported thinking_budget effort to nearest model-supported level"
        );
    }
    effort::for_gemini(clamped)
}
