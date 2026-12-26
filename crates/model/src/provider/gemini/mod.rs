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
//! are private (Go package-private semantics): only the `GeminiClient` and the
//! `new_client` factory escape.
//!
//! INCREMENTAL STATE: the leaf modules, `request`, `stream` and `embed` are
//! wired (service_tier, classify, schema, thinking, wrap, diagnostics,
//! image_output_guard, image_output_instruction, input, attachments,
//! request, stream, embed). The client layer lands next and will add its
//! `mod` line here.

// TODO(qw-b1): remove once the client/request/stream/embed layer is wired and
// consumes these leaf helpers — until then the `pub` fns in these private
// submodules are unreachable and trip `dead_code` under `-D warnings`.
#![allow(dead_code)]

mod attachments;
mod classify;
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
