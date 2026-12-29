//! Port of docker-agent `pkg/modelsdev/service_tier.go`.

use std::borrow::Cow;

use super::types::{Cost, Rates};
use super::{Id, Store};

/// Go `anthropicFastPremium`: Anthropic publishes fast input and output at
/// twice standard and states that prompt-caching multipliers apply on top,
/// so cache rates double as well.
/// https://platform.claude.com/docs/en/build-with-claude/fast-mode#pricing
const ANTHROPIC_FAST_PREMIUM: Rates = uniform_rates(2.0);

const fn uniform_rates(factor: f64) -> Rates {
    Rates {
        input: factor,
        output: factor,
        cache_read: factor,
        cache_write: factor,
    }
}

impl Rates {
    fn scaled(self, factors: Rates) -> Rates {
        Rates {
            input: self.input * factors.input,
            output: self.output * factors.output,
            cache_read: self.cache_read * factors.cache_read,
            cache_write: self.cache_write * factors.cache_write,
        }
    }
}

fn has_tier_pricing(provider: &str, tier: &str) -> bool {
    match provider {
        "openai" => true,
        "anthropic" => tier == "fast",
        _ => false,
    }
}

impl Cost {
    /// Go `ForServiceTier`: estimates tier pricing from the actual response
    /// tier without mutating `self`. Other providers and unrecognized tiers
    /// keep their catalogue pricing (`Cow::Borrowed`).
    pub fn for_service_tier(&self, id: &Id, tier: &str) -> Cow<'_, Cost> {
        if !has_tier_pricing(&id.provider, tier) {
            return Cow::Borrowed(self);
        }
        // Current tier premiums; models with different rates need a cost
        // override. https://developers.openai.com/api/docs/pricing
        let factors = if id.provider == "anthropic" {
            ANTHROPIC_FAST_PREMIUM
        } else if tier == "fast" || tier == "priority" {
            let factor = if self.fast_multiplier == 0.0 {
                2.0
            } else {
                self.fast_multiplier
            };
            uniform_rates(factor)
        } else if tier == "ultrafast" {
            uniform_rates(6.0)
        } else {
            return Cow::Borrowed(self);
        };

        let mut out = self.clone();
        let base = self.base_rates().scaled(factors);
        out.input = base.input;
        out.output = base.output;
        out.cache_read = base.cache_read;
        out.cache_write = base.cache_write;
        for t in &mut out.tiers {
            t.rates = t.rates.scaled(factors);
        }
        Cow::Owned(out)
    }

    /// Go `withFastPricing`: derives a uniform premium only when gateway and
    /// vendor base rates agree.
    pub(super) fn with_fast_pricing(&self, db: &Store, id: &Id) -> Cow<'_, Cost> {
        if id.provider != "openai" {
            return Cow::Borrowed(self);
        }
        let vercel_cost = |model: &str| {
            db.models
                .get(&super::new_id("vercel", model))
                .and_then(|m| m.cost.as_ref())
        };
        let mut model = id.model.as_str();
        loop {
            let standard = vercel_cost(&format!("openai/{model}"));
            let fast = vercel_cost(&format!("openai/{model}-fast"));
            if let (Some(standard), Some(fast)) = (standard, fast) {
                if standard.rates_for(0) == self.rates_for(0) {
                    let factor = uniform_premium(standard, fast);
                    if factor > 0.0 {
                        let mut out = self.clone();
                        out.fast_multiplier = factor;
                        return Cow::Owned(out);
                    }
                }
            }
            // Dated models may share the alias's pricing, but never assume
            // its base rates match.
            const DATE_LEN: usize = "2006-01-02".len();
            if model.len() <= DATE_LEN + 1 {
                return Cow::Borrowed(self);
            }
            let cut = model.len() - DATE_LEN;
            if !model.is_char_boundary(cut) || model.as_bytes()[cut - 1] != b'-' {
                return Cow::Borrowed(self);
            }
            if !is_date_only(&model[cut..]) {
                return Cow::Borrowed(self);
            }
            model = &model[..cut - 1];
        }
    }
}

/// Go `time.Parse(time.DateOnly, s)`: exactly `YYYY-MM-DD`, a real date.
fn is_date_only(s: &str) -> bool {
    let b = s.as_bytes();
    let shape = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    shape && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// Go `uniformPremium`: the single factor relating every fast rate to its
/// standard counterpart, or 0 when the tables disagree.
fn uniform_premium(standard: &Cost, fast: &Cost) -> f64 {
    let factor = fast.input / standard.input;
    if factor < 1.0 || factor.is_nan() || factor.is_infinite() {
        return 0.0;
    }
    let matches = |base: Rates, premium: Rates| {
        close_rate(base.input * factor, premium.input)
            && close_rate(base.output * factor, premium.output)
            && close_rate(base.cache_read * factor, premium.cache_read)
            && close_rate(base.cache_write * factor, premium.cache_write)
    };
    if !matches(standard.rates_for(0), fast.rates_for(0)) {
        return 0.0;
    }
    for tier in &fast.tiers {
        if tier.tier.size < 0
            || tier.tier.size == i64::MAX
            || (!tier.tier.r#type.is_empty() && tier.tier.r#type != "context")
        {
            return 0.0;
        }
        // Gateway thresholds may name the first long-context token, rather
        // than the last short one.
        if !matches(standard.rates_for(tier.tier.size + 1), tier.rates) {
            return 0.0;
        }
    }
    factor
}

fn close_rate(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-9 * 1f64.max(a.abs().max(b.abs()))
}
