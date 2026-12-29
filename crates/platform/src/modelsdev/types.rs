//! Port of `pkg/modelsdev/types.go`: the models.dev catalogue shapes as
//! served by https://models.dev/api.json (unknown fields are ignored, like
//! Go's `encoding/json`).
//!
//! These are the wire/catalogue types. The in-memory [`super::Store`]
//! keeps its own trimmed [`super::Model`] view until `store.go` is ported;
//! [`Database::to_store`] bridges the two.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Go `Database`: the complete models.dev database.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Database {
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
}

/// Go `Provider`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    #[serde(default)]
    pub models: BTreeMap<String, Model>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(f: &f64) -> bool {
    *f == 0.0
}

/// Go `Model`. Boolean capabilities default to false when absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Model {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub family: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    #[serde(default)]
    pub limit: Limit,
    #[serde(default)]
    pub modalities: Modalities,
    /// Supports internal reasoning.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reasoning: bool,
    /// Supports tool/function calls.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tool_call: bool,
    /// The API accepts the temperature parameter.
    #[serde(default, skip_serializing_if = "is_false")]
    pub temperature: bool,
    /// Accepts file/image attachments.
    #[serde(default, skip_serializing_if = "is_false")]
    pub attachment: bool,
    /// Has openly-released weights.
    #[serde(default, skip_serializing_if = "is_false")]
    pub open_weights: bool,
    /// Public release date (YYYY-MM-DD).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub release_date: String,
}

/// Go `Cost`: base rates and optional context tiers, USD per 1M tokens.
///
/// Deviations: Go's unexported `fastMultiplier` is `pub fast_multiplier`
/// (serde-skipped, not part of the wire shape) so other crates can build
/// `Cost` literals with `..Default::default()`; only `Store::get_model` sets
/// it. Derivations (`for_model`, `for_service_tier`, `with_fast_pricing`)
/// return `Cow::Borrowed` where Go returns the same `*Cost`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub output: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_read: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<CostTier>,
    /// Derived at lookup from matching catalogue price tables; 0 = none.
    #[serde(skip)]
    pub fast_multiplier: f64,
}

/// Go `Rates`: a single price band, USD per 1M tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub output: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_read: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write: f64,
}

/// Go `CostTier`: replaces all base rates above its threshold; omitted
/// rates are zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CostTier {
    #[serde(flatten)]
    pub rates: Rates,
    #[serde(default)]
    pub tier: TierSpec,
}

/// Go `TierSpec`: the threshold above which a [`CostTier`] applies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TierSpec {
    /// The tier dimension; models.dev only defines "context".
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    pub r#type: String,
    /// The exclusive prompt-token threshold.
    #[serde(default)]
    pub size: i64,
}

impl Cost {
    /// Go `Cost.RatesFor`: the highest threshold exceeded by the prompt, or
    /// the base rates. Prompt tokens include cache reads and writes, not
    /// output tokens.
    pub fn rates_for(&self, prompt_tokens: i64) -> Rates {
        let best = self
            .tiers
            .iter()
            .filter(|t| t.tier.r#type.is_empty() || t.tier.r#type == "context")
            .filter(|t| prompt_tokens > t.tier.size)
            // Go keeps the first of equal sizes (strict `>`).
            .fold(None::<&CostTier>, |best, t| match best {
                Some(b) if t.tier.size <= b.tier.size => Some(b),
                _ => Some(t),
            });
        match best {
            Some(t) => t.rates,
            None => self.base_rates(),
        }
    }

    pub(super) fn base_rates(&self) -> Rates {
        Rates {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
        }
    }
}

/// Go `Limit`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    #[serde(default)]
    pub context: i64,
    #[serde(default)]
    pub output: i64,
}

/// Go `Modalities`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modalities {
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub output: Vec<String>,
}

/// Go `CachedData`: the on-disk cache of the database with metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedData {
    pub database: Database,
    pub last_refresh: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub etag: String,
}

impl Database {
    /// Builds the in-memory [`super::Store`] view of this catalogue.
    pub fn to_store(&self) -> super::Store {
        let mut store = super::Store::new();
        for (provider, p) in &self.providers {
            for (id, m) in &p.models {
                store = store.with_model(
                    super::new_id(provider, id),
                    super::Model {
                        id: id.clone(),
                        name: m.name.clone(),
                        family: m.family.clone(),
                        reasoning: m.reasoning,
                        tool_call: m.tool_call,
                        cost: m.cost.clone(),
                        limit: super::Limit {
                            context: m.limit.context,
                            output: m.limit.output,
                        },
                        modalities: super::Modalities {
                            input: m.modalities.input.clone(),
                            output: m.modalities.output.clone(),
                        },
                    },
                );
            }
        }
        store
    }
}
