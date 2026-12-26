//! Port of `pkg/model/provider/vertexai`: support for non-Gemini models
//! hosted on Google Cloud's Vertex AI Model Garden.
//!
//! Model Garden hosts models from various publishers (Anthropic, Meta,
//! Mistral, …) and exposes them through two different APIs:
//!
//! - Anthropic Claude models: the Anthropic-native `:rawPredict` /
//!   `:streamRawPredict` endpoints (Claude models do not support the
//!   OpenAI-compatible path).
//! - Other publishers: Vertex AI's OpenAI-compatible `/chat/completions`
//!   endpoint.
//!
//! Authentication uses Google Application Default Credentials, or the token
//! source given to [`modelgarden::new_client_with_token_source`]. This build
//! has no Google auth stack; the ADC path returns a typed error (see the
//! deviations list in docs/port/model.md).
//!
//! The Gemini path (`provider: google` without a `publisher` opt) lives in
//! [`crate::provider::gemini`]; the factory publisher routing that picks
//! between the two is tracked in docs/port/model.md.

pub mod modelgarden;