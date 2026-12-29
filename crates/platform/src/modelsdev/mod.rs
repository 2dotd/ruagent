//! Subset of docker-agent `pkg/modelsdev`: `ID`, canonical provider IDs, cost
//! tables (`types.go` costs, `catalog_cost.go`, `service_tier.go`) and an
//! in-memory `Store` with alias resolution (the HTTP-fetching catalogue is
//! deferred), plus the catalogue wire types (`types`), the embedded
//! snapshot (`embedded`) and its generator (`internal::gen`).

mod catalog_cost;
mod service_tier;
#[cfg(test)]
mod service_tier_test;

pub use types::{Cost, CostTier, Rates, TierSpec};

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use regex::Regex;

pub mod embedded;
pub mod internal;
pub mod types;

pub use ruagent_core::provider::ModelId;

/// Go `modelsdev.ID`; core already defines the same shape.
pub type Id = ModelId;

pub fn new_id(provider: &str, model: &str) -> Id {
    ModelId::new(provider, model)
}

/// Port of `ParseID` (error text matches Go).
pub fn parse_id(r: &str) -> Result<Id, String> {
    ModelId::parse(r)
        .ok_or_else(|| format!("invalid model reference {r:?}: expected 'provider/model' format"))
}

pub fn parse_id_or_zero(r: &str) -> Id {
    ModelId::parse(r).unwrap_or_default()
}

/// Go `ID.String()`: empty for the zero ID.
pub fn id_string(id: &Id) -> String {
    if id.provider.is_empty() && id.model.is_empty() {
        String::new()
    } else {
        format!("{}/{}", id.provider, id.model)
    }
}

pub fn canonical_provider_id(provider: &str) -> &str {
    match provider {
        "fireworks" => "fireworks-ai",
        "together" => "togetherai",
        "moonshot" => "moonshotai",
        "opencode-zen" => "opencode",
        other => other,
    }
}

/// Go `datePattern` (store.go:539): matches date suffixes like -20251101,
/// -2024-11-20, etc.
fn date_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"-\d{4}-?\d{2}-?\d{2}$").expect("valid date pattern"))
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Limit {
    pub context: i64,
    pub output: i64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Modalities {
    pub input: Vec<String>,
    pub output: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// Go `modelsdev.Model.Family` (e.g. "text-embedding"): feeds the
    /// embedding filter in the models listing.
    pub family: String,
    pub reasoning: bool,
    pub tool_call: bool,
    /// Go `Model.Cost` (`*Cost`; nil = unpriced).
    pub cost: Option<Cost>,
    pub limit: Limit,
    pub modalities: Modalities,
}

/// In-memory stand-in for `modelsdev.Store`; lookups never hit the network.
#[derive(Debug, Default, Clone)]
pub struct Store {
    models: HashMap<Id, Model>,
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_model(mut self, id: Id, model: Model) -> Self {
        self.models.insert(id, model);
        self
    }

    /// Go `GetModel`: returns a copy (Go `*Model` over a value copy) whose
    /// cost carries the catalogue corrections (`forModel`) and, for exact
    /// matches, the derived fast-tier premium (`withFastPricing`).
    pub fn get_model(&self, id: &Id) -> Result<Model, String> {
        if id.provider.is_empty() || id.model.is_empty() {
            return Err(format!("invalid model ID: {:?}", id_string(id)));
        }
        if let Some(mut m) = self.lookup_model(id) {
            m.cost = m
                .cost
                .map(|c| c.with_fast_pricing(self, id).into_owned());
            return Ok(m);
        }
        // Go `Store.GetModel` (store.go:329): a legacy alias provider falls
        // back to its canonical models.dev ID (fireworks -> fireworks-ai, …).
        // Deviation: Go also probes google-vertex and tracks `exists` for the
        // error text; this flat store keeps the single error message.
        let canonical = canonical_provider_id(&id.provider);
        if canonical != id.provider {
            if let Some(m) = self.lookup_model(&new_id(canonical, &id.model)) {
                return Ok(m);
            }
        }
        Err(format!("model {id} not found"))
    }

    /// Go `lookupModel` (catalogue-cost correction only; the bedrock/ovh
    /// ID fallbacks belong to the deferred fetch catalogue).
    fn lookup_model(&self, id: &Id) -> Option<Model> {
        let mut m = self.models.get(id)?.clone();
        m.cost = m.cost.map(|c| c.for_model(id).into_owned());
        Some(m)
    }

    /// Go `db.Providers` walk (`cmd/root/models.go` collectModels): every
    /// stored model as `(provider, model, model)`, sorted for determinism
    /// (Go's map iteration order is random but the caller sorts rows anyway).
    pub fn all_models(&self) -> Vec<(&str, &str, &Model)> {
        let mut out: Vec<(&str, &str, &Model)> = self
            .models
            .iter()
            .map(|(id, m)| (id.provider.as_str(), id.model.as_str(), m))
            .collect();
        out.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        out
    }

    /// Go `ResolveModelAlias` (pkg/modelsdev/store.go:545): resolves a model
    /// alias to its pinned version — the model whose display name is the
    /// alias's display name minus " (latest)" and whose ID carries a date
    /// suffix. Already-pinned (date-suffixed), unknown and non-alias models
    /// return the input unchanged.
    ///
    /// Deviations: Go's `getProvider` may fetch the catalogue over HTTP
    /// first; this in-memory store never does, so the provider probe is the
    /// exact ID followed by the canonical (legacy-mapped) ID, in Go's lookup
    /// order. (A provider with zero models is indistinguishable from absent
    /// in this flat store.) Go returns the first random map match when
    /// several pinned variants share the base display name; the sorted pick
    /// keeps the result stable.
    pub fn resolve_model_alias(&self, provider: &str, model: &str) -> String {
        if provider.is_empty() || model.is_empty() {
            return model.to_string();
        }

        // If the model already has a date suffix, it's already pinned.
        if date_pattern().is_match(model) {
            return model.to_string();
        }

        // Go `getProvider`: the exact provider ID, else the canonical one.
        let canonical = canonical_provider_id(provider);
        let mut provider_models: Vec<(&Id, &Model)> = self
            .models
            .iter()
            .filter(|(id, _)| id.provider == provider)
            .collect();
        if provider_models.is_empty() {
            provider_models = self
                .models
                .iter()
                .filter(|(id, _)| id.provider == canonical)
                .collect();
        }

        // Check if the model exists and is marked as "(latest)".
        let Some((_, alias)) = provider_models.iter().find(|(id, _)| id.model == model) else {
            return model.to_string();
        };
        if !alias.name.contains("(latest)") {
            return model.to_string();
        }

        // Find the pinned version by matching the base display name,
        // e.g. "Claude Sonnet 4 (latest)" -> "Claude Sonnet 4".
        let base_display_name = alias
            .name
            .strip_suffix(" (latest)")
            .unwrap_or(alias.name.as_str());
        let mut pinned: Vec<&str> = provider_models
            .iter()
            .filter(|(id, m)| {
                id.model != model
                    && !m.name.contains("(latest)")
                    && m.name == base_display_name
                    && date_pattern().is_match(&id.model)
            })
            .map(|(id, _)| id.model.as_str())
            .collect();
        pinned.sort();
        match pinned.first() {
            Some(pinned_model) => (*pinned_model).to_string(),
            None => model.to_string(),
        }
    }
}

impl fmt::Display for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Store({} models)", self.models.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_id_cases() {
        assert_eq!(
            parse_id("openai/gpt-4o").unwrap(),
            new_id("openai", "gpt-4o")
        );
        assert_eq!(parse_id("dmr/ai/qwen3").unwrap().model, "ai/qwen3");
        assert_eq!(
            parse_id("x").unwrap_err(),
            "invalid model reference \"x\": expected 'provider/model' format"
        );
        assert_eq!(parse_id_or_zero("/x"), Id::default());
    }

    #[test]
    fn zero_id_string_is_empty() {
        assert_eq!(id_string(&Id::default()), "");
        assert_eq!(id_string(&new_id("a", "b")), "a/b");
    }

    #[test]
    fn canonical_ids() {
        assert_eq!(canonical_provider_id("fireworks"), "fireworks-ai");
        assert_eq!(canonical_provider_id("together"), "togetherai");
        assert_eq!(canonical_provider_id("moonshot"), "moonshotai");
        assert_eq!(canonical_provider_id("opencode-zen"), "opencode");
        assert_eq!(canonical_provider_id("chatgpt"), "chatgpt");
    }

    #[test]
    fn store_lookup() {
        let s = Store::new().with_model(
            new_id("openai", "m"),
            Model {
                limit: Limit {
                    context: 10,
                    output: 1,
                },
                ..Default::default()
            },
        );
        assert_eq!(
            s.get_model(&new_id("openai", "m")).unwrap().limit.context,
            10
        );
        assert!(s.get_model(&new_id("", "m")).is_err());
        assert!(s.get_model(&new_id("openai", "x")).is_err());
    }

    /// Go `TestResolveModelAlias` fixture (store_test.go:324): alias/pinned
    /// display-name pairs per provider.
    fn alias_store() -> Store {
        Store::new()
            .with_model(
                new_id("anthropic", "claude-haiku-4-5"),
                Model {
                    name: "Claude Haiku 4.5 (latest)".to_string(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("anthropic", "claude-haiku-4-5-20251001"),
                Model {
                    name: "Claude Haiku 4.5".to_string(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("anthropic", "claude-sonnet-4-0"),
                Model {
                    name: "Claude Sonnet 4 (latest)".to_string(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("anthropic", "claude-sonnet-4-20250514"),
                Model {
                    name: "Claude Sonnet 4".to_string(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("anthropic", "claude-3-5-sonnet-latest"),
                Model {
                    name: "Claude 3.5 Sonnet (latest)".to_string(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("anthropic", "claude-3-5-sonnet-20241022"),
                Model {
                    name: "Claude 3.5 Sonnet".to_string(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("anthropic", "claude-3-opus-20240229"),
                Model {
                    name: "Claude 3 Opus".to_string(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("openai", "gpt-4o"),
                Model {
                    name: "GPT-4o (latest)".to_string(),
                    ..Default::default()
                },
            )
            .with_model(
                new_id("openai", "gpt-4o-2024-11-20"),
                Model {
                    name: "GPT-4o".to_string(),
                    ..Default::default()
                },
            )
    }

    #[test]
    fn resolve_model_alias_cases() {
        let store = alias_store();
        for (name, provider, model, expected) in [
            (
                "resolves alias with same prefix",
                "anthropic",
                "claude-haiku-4-5",
                "claude-haiku-4-5-20251001",
            ),
            (
                "resolves alias with -0 suffix",
                "anthropic",
                "claude-sonnet-4-0",
                "claude-sonnet-4-20250514",
            ),
            (
                "resolves alias with -latest suffix",
                "anthropic",
                "claude-3-5-sonnet-latest",
                "claude-3-5-sonnet-20241022",
            ),
            (
                "keeps pinned model unchanged",
                "anthropic",
                "claude-haiku-4-5-20251001",
                "claude-haiku-4-5-20251001",
            ),
            (
                "keeps pinned model without alias unchanged",
                "anthropic",
                "claude-3-opus-20240229",
                "claude-3-opus-20240229",
            ),
            ("resolves openai alias", "openai", "gpt-4o", "gpt-4o-2024-11-20"),
            (
                "returns original for unknown provider",
                "unknown",
                "model",
                "model",
            ),
            (
                "returns original for unknown model",
                "anthropic",
                "unknown-model",
                "unknown-model",
            ),
            ("returns original for empty provider", "", "model", "model"),
            ("returns original for empty model", "anthropic", "", ""),
        ] {
            assert_eq!(store.resolve_model_alias(provider, model), expected, "{name}");
        }
    }

    /// Port of Go `TestStore_ResolveModelAlias_LegacyProviders`
    /// (store_test.go:588): the canonical-provider fallback, and a direct
    /// entry under the legacy name winning over the canonical one. The Go
    /// test's trailing `GetModel` assert probes the fetch database and has no
    /// in-memory equivalent, so it is not ported.
    #[test]
    fn resolve_model_alias_legacy_providers() {
        for (legacy, canonical) in [
            ("fireworks", "fireworks-ai"),
            ("together", "togetherai"),
            ("moonshot", "moonshotai"),
            ("opencode-zen", "opencode"),
        ] {
            let store = Store::new()
                .with_model(
                    new_id(canonical, "latest"),
                    Model {
                        name: "Model (latest)".to_string(),
                        ..Default::default()
                    },
                )
                .with_model(
                    new_id(canonical, "model-20260101"),
                    Model {
                        name: "Model".to_string(),
                        ..Default::default()
                    },
                );
            assert_eq!(
                store.resolve_model_alias(legacy, "latest"),
                "model-20260101",
                "{legacy}"
            );
            assert_eq!(
                store.resolve_model_alias(canonical, "latest"),
                "model-20260101",
                "{canonical}"
            );
            assert_eq!(store.resolve_model_alias(legacy, "unknown"), "unknown", "{legacy}");

            let store = store.with_model(
                new_id(legacy, "latest"),
                Model {
                    name: "Direct model".to_string(),
                    ..Default::default()
                },
            );
            assert_eq!(
                store.resolve_model_alias(legacy, "latest"),
                "latest",
                "direct provider wins"
            );
        }
    }
}
