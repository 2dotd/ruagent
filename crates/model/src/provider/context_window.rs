//! Port of `pkg/model/provider/context_window.go`: [`validate_context_window`]
//! (Go `ValidateContextWindow`) and [`validate_context_window_cap`] (Go
//! `ValidateContextWindowCap`).

use std::collections::BTreeMap;

use ruagent_core::Context;
use serde_json::Value;

use crate::config::{context_size_from_provider_opts, ModelConfig, Providers};
use crate::modelsdev::Store;

use super::defaults::{apply_provider_defaults, resolve_provider_type};

/// Go `ValidateContextWindow`: checks declarations against the effective API
/// type, including inherited provider options. It does not mutate the
/// configuration.
pub fn validate_context_window(
    cfg: &ModelConfig,
    providers: Option<&Providers>,
) -> Result<(), String> {
    if let Some(w) = cfg.context_window {
        if w <= 0 {
            return Err(format!("context_window must be greater than 0, got {w}"));
        }
    }
    let effective = apply_provider_defaults(cfg, providers);
    // Go: raw, present := effective.ProviderOpts["context_size"]
    let Some(raw) = effective.provider_opts.get("context_size") else {
        return Ok(());
    };
    let mut owner = String::from("provider_opts");
    if !cfg.provider_opts.contains_key("context_size") {
        owner = format!("providers.{}.provider_opts", cfg.provider);
    }
    let provider_type = resolve_provider_type(&effective);
    if provider_type != "dmr" {
        if owner != "provider_opts" {
            return Err(format!(
                "{owner}.context_size is only used by the dmr provider, not {provider_type:?}; remove it from the provider and set context_window on models using this provider instead (replace inline provider/model references with named models entries)"
            ));
        }
        return Err(format!(
            "{owner}.context_size is only used by the dmr provider, not {provider_type:?}; move it to context_window on this model"
        ));
    }
    if let Some(cw) = cfg.context_window {
        let declared = context_size_from_provider_opts(&BTreeMap::from([(
            "context_size".to_string(),
            raw.clone(),
        )]));
        if declared > 0 && declared != cw {
            return Err(format!(
                "context_window {cw} conflicts with {owner}.context_size {declared}; set only one, or make them equal"
            ));
        }
    }
    Ok(())
}

/// Go `ValidateContextWindowCap`: compares declarations with raw catalogue
/// limits, using provider defaults and the environment-expanded
/// DisplayOrModel identity. Endpoint expansion belongs to construction, not
/// catalogue lookup. Unknown models or catalogue entries without limits
/// accept any positive window.
pub async fn validate_context_window_cap(
    ctx: &Context,
    cfg: &ModelConfig,
    providers: Option<&Providers>,
    store: Option<&Store>,
    env: &dyn ruagent_platform::environment::Provider,
) -> Result<(), String> {
    let Some(declared) = cfg.context_window else {
        return Ok(());
    };
    if cfg.is_first_available() {
        return Ok(());
    }
    let Some(store) = store else {
        return Err(
            "cannot check context_window against the models.dev catalogue: the catalogue is unavailable"
                .to_string(),
        );
    };
    let effective = apply_provider_defaults(cfg, providers);
    let model = ruagent_platform::environment::expand(ctx, effective.display_or_model(), env)
        .await
        .map_err(|e| format!("cannot resolve model for context_window validation: {e}"))?;
    let mut catalogue_provider = effective.provider.clone();
    if resolve_provider_type(&effective) == "google" {
        // Go: publisher, _ := effective.ProviderOpts["publisher"].(string)
        let publisher = effective
            .provider_opts
            .get("publisher")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !publisher.is_empty() && !publisher.eq_ignore_ascii_case("google") {
            catalogue_provider =
                crate::modelinfo::vertex_models_dev_provider(publisher).to_string();
        }
    }
    let id = crate::modelsdev::new_id(&catalogue_provider, &model);
    // Go: err != nil || entry == nil || entry.Limit.Context <= 0 → accept.
    let Ok(entry) = store.get_model(&id) else {
        return Ok(());
    };
    let window = entry.limit.context;
    if window <= 0 {
        return Ok(());
    }
    if declared > window {
        return Err(format!(
            "context_window {declared} exceeds the context window of {id}, which is {window} tokens in the models.dev catalogue; set context_window to at most {window}, or remove it to use the catalogue window"
        ));
    }
    Ok(())
}
