//! Port of `pkg/model/provider/oaistream`: shared pieces for OpenAI-compatible
//! Chat Completions providers (stream adapter, message conversion, error
//! wrapping, error-body middleware, reasoning replay policy).

pub mod adapter;
mod attachments;
pub mod messages;
pub mod middleware;
pub mod reasoning_replay;
pub mod types;
pub mod wrap;

pub use adapter::{decode_sse_json, events_from_response, EventStream, StreamAdapter};
pub use messages::{
    convert_messages, convert_messages_full, convert_messages_with_transform,
    convert_multi_content, convert_multi_content_with, merge_consecutive_messages,
    DocumentConverter, DropDocuments,
};
pub use middleware::ErrorBodyMiddleware;
pub use reasoning_replay::{
    replay_reasoning, without_replayed_reasoning, PROVIDER_OPT_REPLAY_REASONING,
};
pub use wrap::{wrap_http_error, wrap_stream_error, StreamError};
