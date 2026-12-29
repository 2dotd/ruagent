//! Port of docker-agent `pkg/config` (root package): sources, the loader,
//! validation and load-time warnings.

pub mod auto;
mod commands;
pub mod context_window;
pub mod discovery;
pub mod effective;
pub mod expansion_warnings;
mod field_names;
pub mod first_available;
mod flavors;
pub mod gather;
pub mod hcl_source;
pub mod hooks;
mod load;
pub mod max_tokens_warning;
pub mod model_alias;
mod mcps;
pub mod ocisource;
mod overrides;
mod rags;
pub mod references;
mod removed_field_hint;
pub mod requirements;
pub mod runtime;
#[cfg(test)]
mod resolve_tests;
mod skills;
pub mod source;
pub mod sources;
mod ssrf;
mod toolsets;
mod validate;
pub mod warning;

pub(crate) use load::sniff_version;
pub use load::{load, LoadOptions};
pub use runtime::{Config as RunConfig, RuntimeConfig};
pub use effective::{effective_compaction_model_ref, effective_title_model_ref};
pub use first_available::resolve_first_available_models;
pub use discovery::discovery_available_providers;
pub use model_alias::resolve_model_aliases;
pub use auto::{
    auto_embedding_model_configs, auto_model_config, available_providers, cloud_provider_env_vars,
    default_models, pick_dmr_model, prefer_local_dmr_models, preferred_max_tokens,
    pull_error_summary, AutoModelFallbackError, DmrModelLister, ProviderEnvVars,
};
pub use context_window::{validate_context_window_caps, validate_context_windows};
pub use gather::{check_required_env_vars, gather_env_vars_for_models, gather_env_vars_for_tools, model_env_requirements, required_evaluator_env_vars, required_model_env_vars};
pub use hcl_source::new_hcl_source;
pub use hooks::{hooks_from_cli, load_hook_drop_ins, load_hook_drop_ins_strict, merge_agent_hooks, merge_hooks};
pub use overrides::{apply_model_override_policy, apply_model_overrides};
pub use references::{
    is_digest_reference, is_external_reference, is_oci_reference, parse_external_agent_ref,
    query_escape, query_unescape, stable_source_key,
};
pub use source::{
    is_url_reference, new_bytes_source, new_file_source, new_url_source, url_cache_dir,
    BytesSource, DynSource, EncryptedConfigSource, FileSource, Source, Sources, UrlSource,
};
pub use ssrf::{ENCRYPTED_CONFIG_BODY_FIELD, ENCRYPTED_CONFIG_DIGEST_HEADER};
pub use validate::{merge_global_providers, validate_provider_config};
pub use warning::Warning;

pub use crate::error::{ERR_GATEWAY_AUTHENTICATION, ERR_SOURCE_FETCH_FAILED};
