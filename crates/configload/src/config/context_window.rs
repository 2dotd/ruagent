//! Port of `pkg/config/context_window.go`: provider-dependent
//! `context_window` declarations checked after migration, global provider
//! merging and model resolution, using the factory's API type.

use std::collections::BTreeMap;

use ruagent_config::latest;
use ruagent_model::provider::context_window::validate_context_window;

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

#[cfg(test)]
#[path = "context_window_tests.rs"]
mod context_window_tests;
