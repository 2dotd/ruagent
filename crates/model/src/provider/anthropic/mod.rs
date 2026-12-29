//! Port of `pkg/model/provider/anthropic`: the Claude Messages API client
//! (standard and Beta paths over SSE). See docs/port/model.md for what is
//! pending (conversation updates, native compaction,
//! fallback attribution, federation, rerank).

pub mod adapter;
mod attachments;
pub mod attribution;
#[cfg(any(test, feature = "anthropictest"))]
pub mod anthropictest;
pub mod client;
pub mod compaction;
pub mod conversation_updates;
pub mod convert;
pub mod fallbacks;
pub mod federation;
pub mod replay;
pub mod rerank;
pub(crate) mod strict_tools;
pub mod thinking;
pub mod vertex;
pub mod workload_auth;
pub mod wrap;

#[cfg(test)]
mod features_integration_tests;
#[cfg(test)]
mod opencode_tests;
#[cfg(test)]
mod request_logging_tests;
#[cfg(test)]
mod system_context_tests;

pub use client::Client;
pub use convert::convert_parameters_to_schema;

use std::sync::Arc;

use ruagent_core::{Context, Result};

use crate::config::{environment, ModelConfig};
use crate::provider::options::Opt;

/// Go `providerStateName`: both Messages APIs record under this name.
pub const PROVIDER_STATE_NAME: &str = "anthropic";

/// Go `anthropic.NewClient`, shaped for [`crate::provider::adapt`].
pub async fn new_client(
    ctx: Context,
    cfg: ModelConfig,
    env: Arc<dyn environment::Provider>,
    opts: Vec<Opt>,
) -> Result<Client> {
    Client::new(&ctx, cfg, env, opts).await
}
