//! Port of docker-agent `pkg/runtime/pricing/pricing.go`: per-call costs
//! without mutating catalogue entries.
//!
//! Deviations:
//! - Go takes `base.Config` (from `pkg/model/provider/base`); this crate
//!   does not depend on `ruagent-model`, so [`BaseConfig`] carries the two
//!   fields pricing reads (`ModelConfig` and the resolved `BaseURL`).
//! - Go returns the same `*Model` when nothing changes and tests check
//!   pointer identity; Rust returns `Cow::Borrowed` for "unchanged" and
//!   `Cow::Owned` for a derived copy. `None` is Go's nil model.
//! - The run loop still prices through `local::compute_message_cost` over
//!   its narrowed `ModelDefinition`; switching it to the catalogue `Model`
//!   is runtime-loop work outside this package.

use std::borrow::Cow;

use ruagent_config::latest::{CostConfig, ModelConfig};
use ruagent_core::chat::Usage;
use ruagent_platform::modelsdev::{Cost, Id, Model};

/// The parts of Go `base.Config` pricing reads.
#[derive(Debug, Clone, Copy)]
pub struct BaseConfig<'a> {
    pub model_config: &'a ModelConfig,
    /// Resolved endpoint (unlike `model_config.base_url`, the user value).
    pub base_url: &'a str,
}

fn is_custom_endpoint(endpoint: &str) -> bool {
    !endpoint.is_empty() && endpoint.trim_end_matches('/') != "https://api.openai.com/v1"
}

/// Go `ApplyModelCost`: resolves configured and serving-tier rates for a
/// call.
pub fn apply_model_cost<'a>(
    m: Option<&'a Model>,
    id: &Id,
    usage: Option<&Usage>,
    config: BaseConfig<'_>,
) -> Option<Cow<'a, Model>> {
    let cfg = config.model_config;
    // Unreported routing endpoints and custom endpoints cannot use vendor
    // tier multipliers.
    let custom_endpoint = is_custom_endpoint(&cfg.base_url) || is_custom_endpoint(config.base_url);
    let (Some(m), Some(usage)) = (m, usage) else {
        return apply_config_cost(m, id, cfg.cost.as_ref());
    };
    if cfg.cost.is_some() || custom_endpoint || !cfg.routing.is_empty() {
        return apply_config_cost(Some(m), id, cfg.cost.as_ref());
    }
    let Some(cost) = &m.cost else {
        return Some(Cow::Borrowed(m));
    };
    match cost.for_service_tier(id, &usage.service_tier) {
        Cow::Borrowed(_) => Some(Cow::Borrowed(m)),
        Cow::Owned(priced) => {
            let mut out = m.clone();
            out.cost = Some(priced);
            Some(Cow::Owned(out))
        }
    }
}

/// Go `ApplyConfigCost`: overlays a config-declared price table (USD per 1M
/// tokens) onto the catalogue entry, returning `m` untouched when there is
/// no override. Never mutates `m` (the store's entries are shared). An
/// uncatalogued model gets a minimal synthesized entry so the call is still
/// priced: the escape hatch for custom endpoints models.dev cannot describe.
pub fn apply_config_cost<'a>(
    m: Option<&'a Model>,
    id: &Id,
    cost: Option<&CostConfig>,
) -> Option<Cow<'a, Model>> {
    let Some(cost) = cost else {
        return m.map(Cow::Borrowed);
    };
    let mut out = match m {
        Some(m) => m.clone(),
        None => Model {
            name: id.model.clone(),
            ..Default::default()
        },
    };
    out.cost = Some(Cost {
        input: cost.input,
        output: cost.output,
        cache_read: cost.cache_read,
        cache_write: cost.cache_write,
        ..Default::default()
    });
    Some(Cow::Owned(out))
}

/// Go `ComputeMessageCost`: prices the whole call at the tier selected by
/// its prompt size. `None` means unpriced; `Some(0.0)` means free.
pub fn compute_message_cost(usage: Option<&Usage>, m: Option<&Model>) -> Option<f64> {
    let usage = usage?;
    let cost = m?.cost.as_ref()?;
    let rates = cost.rates_for(usage.prompt_tokens());
    Some(
        (usage.input_tokens as f64 * rates.input
            + usage.output_tokens as f64 * rates.output
            + usage.cached_input_tokens as f64 * rates.cache_read
            + usage.cache_write_tokens as f64 * rates.cache_write)
            / 1e6,
    )
}

#[cfg(test)]
mod cost_test;
