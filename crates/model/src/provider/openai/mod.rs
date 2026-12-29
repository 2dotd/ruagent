//! Port of `pkg/model/provider/openai`: the OpenAI client (Chat Completions
//! and Responses API over SSE). See docs/port/model.md for what is pending.

pub mod chatgpt;
mod attachments;
pub mod client;
mod embed;
mod rerank;
#[cfg(test)]
mod chatgpt_tests;
#[cfg(test)]
mod chatgpt_overload_tests;
#[cfg(test)]
mod opencode_tests;
pub mod headers;
pub mod prompt_cache;
pub mod responses;
mod response_logging;
pub mod schema;
pub mod state;
pub mod tool_search;
pub mod ws;
#[cfg(test)] mod catalog_alias_tests;
#[cfg(test)] mod chat_tools_reasoning_tests;
#[cfg(test)]
pub(crate) mod request_logging_tests;
#[cfg(test)] mod sse_comment_tests;
#[cfg(test)] mod tool_deferrals_tests;
#[cfg(test)] mod tool_search_tests;
#[cfg(test)] mod wrap_transport_tests;

pub use client::Client;
pub use responses::ResponseStreamAdapter;
pub use schema::convert_parameters_to_schema;

use std::sync::Arc;

use ruagent_core::{Context, Result};

use crate::config::{environment, ModelConfig};
use crate::provider::options::Opt;

/// Go `openai.NewClient`, shaped for [`crate::provider::adapt`].
pub async fn new_client(
    ctx: Context,
    cfg: ModelConfig,
    env: Arc<dyn environment::Provider>,
    opts: Vec<Opt>,
) -> Result<Client> {
    Client::new(&ctx, cfg, env, opts).await
}
