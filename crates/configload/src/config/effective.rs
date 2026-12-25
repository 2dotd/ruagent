//! Port of `pkg/config/compaction.go` and `title.go`.

use ruagent_config::latest;

/// Go `EffectiveCompactionModelRef`: agent setting, then the first agent model
/// (alloy parts in order) that sets one, then that model's provider; "" means
/// compaction reuses the agent's own model.
pub fn effective_compaction_model_ref(cfg: &latest::Config, a: &latest::AgentConfig) -> String {
    if !a.compaction_model.is_empty() {
        return a.compaction_model.clone();
    }
    let models = || a.model.split(',').filter_map(|n| cfg.models.get(n));
    if let Some(m) = models().find(|m| !m.compaction_model.is_empty()) {
        return m.compaction_model.clone();
    }
    models()
        .filter_map(|m| cfg.providers.get(&m.provider))
        .find(|p| !p.compaction_model.is_empty())
        .map(|p| p.compaction_model.clone())
        .unwrap_or_default()
}

/// Go `EffectiveTitleModelRef`: the first agent model that sets `title_model`.
pub fn effective_title_model_ref(cfg: &latest::Config, a: &latest::AgentConfig) -> String {
    a.model
        .split(',')
        .filter_map(|n| cfg.models.get(n))
        .find(|m| !m.title_model.is_empty())
        .map(|m| m.title_model.clone())
        .unwrap_or_default()
}
