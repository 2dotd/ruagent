//! Port of `pkg/model/provider/context_window.go`. Only
//! [`validate_context_window`] (Go `ValidateContextWindow`) is in scope;
//! `ValidateContextWindowCap` belongs to the pending `context_window_cap.go`
//! batch (it needs the modelsdev store + `modelinfo.VertexModelsDevProvider`).

use std::collections::BTreeMap;

use crate::config::{context_size_from_provider_opts, ModelConfig, Providers};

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
