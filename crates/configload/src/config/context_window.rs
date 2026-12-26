//! Port of `pkg/config/context_window.go`: provider-dependent
//! `context_window` declarations checked after migration, global provider
//! merging and model resolution, using the factory's API type.

use std::collections::BTreeMap;

use ruagent_config::latest;
use ruagent_core::Context;
use ruagent_model::provider::context_window::{
    validate_context_window, validate_context_window_cap,
};
use ruagent_platform::environment::{self, Provider};
use ruagent_platform::modelsdev::Store;

use super::effective::effective_compaction_model_ref;

/// Go `ValidateContextWindows`.
pub fn validate_context_windows(cfg: &latest::Config) -> Result<(), String> {
    let models = context_window_models(cfg);
    // Go iterates slices.Sorted(maps.Keys(models)); BTreeMap is sorted.
    for (name, m) in &models {
        if let Err(e) = validate_context_window(m, Some(&cfg.providers)) {
            return Err(format!("{name}: {e}"));
        }
    }
    Ok(())
}

/// Go `contextWindowModels`: includes effective inline compaction models,
/// which are not materialized in cfg.Models before the teamloader constructs
/// their providers.
fn context_window_models(cfg: &latest::Config) -> BTreeMap<String, latest::ModelConfig> {
    let mut models: BTreeMap<String, latest::ModelConfig> = cfg
        .models
        .iter()
        .map(|(name, m)| (format!("models.{name}"), m.clone()))
        .collect();
    for a in &cfg.agents.0 {
        let r = effective_compaction_model_ref(cfg, a);
        if cfg.models.contains_key(&r) || r.is_empty() {
            continue;
        }
        if let Ok(m) = latest::parse_model_ref(&r) {
            models.insert(format!("agents.{}.compaction_model", a.name), m);
        }
    }
    models
}

/// Go `ValidateContextWindowCaps`: rejects a model-level context_window above
/// the context window the models.dev catalogue declares for the same model.
/// It runs after alias resolution. Environment-dependent catalogue identities
/// are checked at construction instead, so unused optional candidates need
/// not resolve. It compares the raw catalogue limit rather than the resolved
/// window, which already includes the override. A model the catalogue has no
/// limit for accepts any positive value; nothing is capped by guess.
pub async fn validate_context_window_caps(
    ctx: &Context,
    cfg: &latest::Config,
    store: Option<&Store>,
    env: &dyn Provider,
) -> Result<(), String> {
    // Go iterates slices.Sorted(maps.Keys(cfg.Models)); BTreeMap is sorted.
    for (name, m) in &cfg.models {
        // Provider defaults do not change DisplayOrModel. Defer only that
        // lookup identity, not unrelated runtime fields such as the endpoint.
        if store.is_some() && !environment::refs(m.display_or_model()).is_empty() {
            continue;
        }
        validate_context_window_cap(ctx, m, Some(&cfg.providers), store, env)
            .await
            .map_err(|e| format!("models.{name}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "context_window_tests.rs"]
mod context_window_tests;

#[cfg(test)]
#[path = "context_window_caps_tests.rs"]
mod context_window_caps_tests;
