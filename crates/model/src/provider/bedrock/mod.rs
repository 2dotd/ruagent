//! Port of `pkg/model/provider/bedrock`: the Bedrock Converse/Converse-Stream
//! client over the AWS event-stream wire format. Bearer-token-only auth (the
//! AWS credential chain is unavailable in this build). See docs/port/model.md
//! for the port ledger.

pub mod adapter;
pub mod attachments;
pub mod awsconfig;
pub mod client;
pub mod convert;
pub mod eventstream;
pub mod native_blocks;
pub mod types;
pub mod wrap;

pub use client::Client;

/// Go `providerName`: recorded raw provider state is namespaced under this.
pub const PROVIDER_STATE_NAME: &str = "amazon-bedrock";

use std::sync::Arc;

use ruagent_core::{Context, Result};

use crate::config::{environment, ModelConfig};
use crate::provider::options::Opt;

/// Go `bedrock.NewClient`, shaped for [`crate::provider::adapt`].
pub async fn new_client(
    ctx: Context,
    cfg: ModelConfig,
    env: Arc<dyn environment::Provider>,
    opts: Vec<Opt>,
) -> Result<Client> {
    Client::new(&ctx, cfg, env, opts).await
}
