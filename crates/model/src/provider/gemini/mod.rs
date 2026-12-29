//! Port of `pkg/model/provider/gemini`: the Google Generative Language
//! (Gemini Developer API) and Vertex AI Gemini providers.
//!
//! Unlike most providers, Gemini speaks the **Interactions API**
//! (`POST {base}/{api_version}/interactions`) with server-sent events rather
//! than the classic `generateContent` endpoint. The request is built here as
//! `serde_json::Value` (same approach as the anthropic port); the wire
//! format mirrors `google.golang.org/genai` v1.81.0's interactions models.
//!
//! The Go genai SDK client is replaced by `platform::httpclient`. Submodules
//! are private (Go package-private semantics): only the `Client` and the
//! `new_client` factory escape.
//!
//! INCREMENTAL STATE: slice b (this revision) wires the Interactions SSE
//! dispatch, the provider/embedding trait impls and the `providers.rs`
//! factory row. Rerank is deferred (needs unported `pkg/rag/prompts/rerank.go`);
//! see docs/port/model.md.

mod attachments;
mod classify;
mod client;
mod diagnostics;
mod embed;
mod image_output_guard;
mod image_output_instruction;
mod input;
mod request;
mod schema;
mod service_tier;
mod stream;
mod thinking;
mod wrap;

#[cfg(test)]
mod diagnostics_tests;
#[cfg(test)]
mod image_output_guard_tests;
#[cfg(test)]
mod image_output_instruction_tests;

use std::sync::Arc;

use ruagent_core::{Context, Result};

use crate::config::{environment, ModelConfig};
use crate::provider::options::Opt;

pub use client::Client;

/// Go `gemini.NewClient`, shaped for [`crate::provider::adapt`].
pub async fn new_client(
    ctx: Context,
    cfg: ModelConfig,
    env: Arc<dyn environment::Provider>,
    opts: Vec<Opt>,
) -> Result<Client> {
    Client::new(&ctx, cfg, env, opts).await
}
