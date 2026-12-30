//! Port of `pkg/telemetry/genai`: OpenTelemetry GenAI semantic-convention
//! spans and metrics for model calls (chat, embeddings), plus the runtime
//! spans (fallback, retrieval, cache, sandbox) and the evaluation event.
//!
//! Spans go to the global tracer provider and metrics to the global meter
//! provider; both are no-ops until the process installs an SDK. Deviation:
//! the metric instruments bind to the meter provider on first use (Go's
//! global delegates), so install the provider before the first model call.

pub mod attrs;
pub mod content;
pub mod context;
pub mod embedding;
pub mod errors;
mod metrics;
pub mod runtime;
pub mod span;
pub(crate) mod span_util;
pub mod stream;
#[doc(hidden)]
pub mod testing;

pub use attrs::*;
pub use content::{set_input_messages, set_output_messages, set_tool_definitions};
pub use context::{
    content_capture_off, conversation_id_from_context, error_log_value, is_content_capture_enabled,
    with_conversation_id, without_content_capture, OtelParent, ENV_CAPTURE_MESSAGE_CONTENT,
};
pub use embedding::{start_embedding, EmbeddingRequest, EmbeddingSpan};
pub use errors::{classify_error, StreamKeyValue, StreamValue, ERROR_TYPE_OTHER};
pub use runtime::*;
pub use span::{server_address_from_url, start_chat, ChatRequest, ChatSpan};
pub use span_util::{string_slice, INSTRUMENTATION_NAME};
pub use stream::{wrap_stream, wrap_stream_with_attributer, StreamAttributer};

#[cfg(test)]
mod tests;
