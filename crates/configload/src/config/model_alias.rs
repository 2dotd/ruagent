//! Port of `pkg/config/model_alias.go`: resolve model aliases to their
//! pinned versions in the config (e.g. "claude-haiku-4-5" →
//! "claude-haiku-4-5-20251001"), mutating the config in place.
//!
//! Alias resolution is skipped for models with custom base_url
//! configurations, either set directly on the model or inherited from a
//! custom provider definition, because external providers (like Azure
//! Foundry) may use the alias names directly as deployment names rather
//! than the pinned version names.
//!
//! Deviation: Go's `ctx` argument is only passed to `slog.DebugContext`;
//! Rust's `tracing::debug!` is context-free and this crate keeps `ctx`
//! only where it carries real work (env lookups, catalogue lists), so the
//! parameter is dropped.

use ruagent_config::latest::{self, ModelConfig};
use ruagent_platform::modelsdev::Store;
use tracing::debug;

/// Go `ResolveModelAliases`. Resolves model aliases in the models section
/// and in each model's routing rules; the config is mutated in place.
pub fn resolve_model_aliases(cfg: &mut latest::Config, store: &Store) {
    // Resolve model aliases in the models section
    for (name, m) in cfg.models.iter_mut() {
        if m.is_first_available() || is_inline_model_entry(name, m) {
            continue;
        }

        // Skip alias resolution for models with custom base_url (direct or
        // via provider). Custom endpoints like Azure Foundry use alias
        // names as deployment names.
        if latest::has_custom_base_url(m, &cfg.providers) {
            debug!(
                model_name = %name,
                provider = %m.provider,
                model = %m.model,
                "Skipping model alias resolution for model with custom base_url"
            );
            continue;
        }

        let resolved = store.resolve_model_alias(&m.provider, &m.model);
        if resolved != m.model {
            m.display_model = std::mem::take(&mut m.model);
            m.model = resolved;
        }

        // Resolve model aliases in routing rules
        for rule in &mut m.routing {
            if let Some((provider, model)) = rule.model.split_once('/') {
                let resolved = store.resolve_model_alias(provider, model);
                if resolved != model {
                    rule.model = format!("{provider}/{resolved}");
                }
            }
        }
    }
}

/// Go `isInlineModelEntry`: the map key is the model's own
/// `provider/model` reference (entries added for CLI overrides), so the
/// alias was chosen deliberately and must not be rewritten.
fn is_inline_model_entry(name: &str, m: &ModelConfig) -> bool {
    *name == format!("{}/{}", m.provider, m.model)
}

#[cfg(test)]
#[path = "model_alias_tests.rs"]
mod tests;
