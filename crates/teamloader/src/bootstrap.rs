//! Port of docker-agent `pkg/bootstrap/bootstrap.go`: translates a loaded
//! agent configuration into runtime options. Callers keep ownership of
//! session stores, interaction policy and lifetimes.
//!
//! Deviations: `ruagent-runtime`'s builder has no `WithModelSwitcherConfig`
//! or `WithModelsDevFallback` option, so the model-switcher half is exposed
//! as [`model_switcher_config`] for callers that build a
//! `ModelSwitcher` themselves (ACP does); [`runtime_opts`] applies the
//! budgets.

use std::sync::Arc;

use ruagent_configload::config::RuntimeConfig;
use ruagent_runtime::runtime::model_switcher::{ModelSwitcher, ModelSwitcherConfig};
use ruagent_runtime::runtime::LocalRuntimeBuilder;
use ruagent_runtime::team::Team;

use crate::loader::LoadResult;

/// Go `RuntimeOpts`: the loaded manifest's run-wide and named budgets.
pub fn runtime_opts(loaded: &LoadResult, builder: LocalRuntimeBuilder) -> LocalRuntimeBuilder {
    let builder = match &loaded.budget {
        Some(budget) => builder.with_budget(budget.clone()),
        None => builder,
    };
    builder.with_named_budgets(loaded.budgets.clone(), loaded.agent_budgets.clone())
}

/// Go `RuntimeOpts`' `modelcatalog.Config`, resolving the shared environment
/// when called.
pub fn model_switcher_config(
    loaded: &LoadResult,
    run_config: &RuntimeConfig,
) -> ModelSwitcherConfig {
    ModelSwitcherConfig {
        models: loaded.models.clone(),
        providers: loaded.providers.clone(),
        provider_registry: Arc::clone(&loaded.provider_registry),
        agent_default_models: loaded.agent_default_models.clone(),
        env_provider: run_config.env_provider(),
        encrypted_config: loaded.encrypted_config.clone(),
        models_gateway: run_config.models_gateway.clone(),
    }
}

/// Go `runtime.WithModelSwitcherConfig` applied to `team`.
pub fn model_switcher(
    loaded: &LoadResult,
    run_config: &RuntimeConfig,
    team: &Arc<Team>,
) -> Arc<ModelSwitcher> {
    ModelSwitcher::new(Arc::clone(team), model_switcher_config(loaded, run_config))
}
