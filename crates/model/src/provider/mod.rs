//! Port of `pkg/model/provider`: contracts, options, defaults and the factory
//! registry. Concrete providers are separate modules registered explicitly
//! (Go `providers.NewDefaultRegistry`).

pub mod anthropic;
pub mod base;
pub mod bedrock;
pub mod clone;
pub mod context_window;
pub mod contracts;
pub mod defaults;
pub mod dmr;
pub mod factory;
pub mod gemini;
pub mod instrument;
pub mod internal;
pub mod modelsgateway;
pub mod oaistream;
pub mod openai;
pub mod options;
pub mod provider_state;
pub mod providers;
pub mod providerutil;
pub mod rulebased;
pub mod vertexai;

#[cfg(test)]
mod custom_provider_openai_tests;
#[cfg(test)]
mod named_custom_openai_provider_tests;
#[cfg(test)]
pub(crate) mod test_registry;

/// `pkg/model/provider/catalog`, hosted in `ruagent-platform` (modelinfo imports it).
pub use ruagent_platform::catalog;

pub use clone::{clone, clone_with_options, CloneError, ErrNoRebuilder};
pub use contracts::{Config, ModelProvider};
pub use factory::{adapt, Factory, Registry};
pub use ruagent_core::provider::Provider;

pub const NO_DESKTOP_TOKEN_ERROR_MESSAGE: &str = "failed to get Docker Desktop token for Gateway. Is Docker Desktop running and are you signed in?";
