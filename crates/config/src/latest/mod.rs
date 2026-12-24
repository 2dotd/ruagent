//! Port of docker-agent `pkg/config/latest` — the work-in-progress config
//! schema (version 16). New config features land here only; `v0..v15` are frozen.

mod auth;
mod evaluators;
mod flex;
mod hooks;
mod lifecycle;
mod methods;
mod routing;
mod types;
mod validate;

pub use auth::{effective_auth, effective_provider_type, AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION};
pub use flex::*;
pub use lifecycle::{
    LIFECYCLE_PROFILE_BEST_EFFORT, LIFECYCLE_PROFILE_RESILIENT, LIFECYCLE_PROFILE_STRICT,
};
pub use methods::{bool_ptr, context_size_from_provider_opts, InternalState};
pub use routing::{EVENT_AFTER_AGENT_COMPLETE, EVENT_BEFORE_AGENT_RUN};
pub use types::*;

use crate::error::{Error, Result};
use crate::versions::{Parsed, Parsers, Upgraders};

/// Go `latest.Version`.
pub const VERSION: &str = "16";

/// Go `StructuredOutputModeNative` / `StructuredOutputModeTool`.
pub const STRUCTURED_OUTPUT_MODE_NATIVE: &str = "native";
pub const STRUCTURED_OUTPUT_MODE_TOOL: &str = "tool";

/// Go `latest.Register`: adds the latest parser (latest has no upgrader).
pub fn register(parsers: &mut Parsers, _upgraders: &mut Upgraders) {
    parsers.insert(VERSION.to_string(), |d| {
        parse(d).map(|c| Parsed::Latest(Box::new(c)))
    });
}

/// Strictly decodes a latest-version document and runs the decode-time
/// validation Go performs in `Config.UnmarshalYAML`.
pub fn parse(data: &[u8]) -> Result<Config> {
    let cfg: Config = if crate::strict::is_null_document(data) {
        Config::default()
    } else {
        crate::strict::from_slice(data).map_err(|e| Error::msg(e.to_string()))?
    };
    cfg.validate_decoded()?;
    cfg.validate()?;
    Ok(cfg)
}

/// Go `ParseModelRef`: splits an inline "provider/model" reference on the
/// first "/" (the model part may contain more slashes).
pub fn parse_model_ref(r: &str) -> Result<ModelConfig> {
    match r.split_once('/') {
        Some((p, m)) if !p.is_empty() && !m.is_empty() => Ok(ModelConfig {
            provider: p.to_string(),
            model: m.to_string(),
            ..Default::default()
        }),
        _ => Err(Error::msg(format!(
            "invalid model reference {r:?}: expected 'provider/model' format"
        ))),
    }
}

/// Go `HasCustomBaseURL`: base_url set on the model or inherited from a
/// custom provider definition. Must be evaluated on the raw config.
pub fn has_custom_base_url(
    m: &ModelConfig,
    providers: &std::collections::BTreeMap<String, ProviderConfig>,
) -> bool {
    !m.base_url.is_empty()
        || providers
            .get(&m.provider)
            .is_some_and(|p| !p.base_url.is_empty())
}
