//! Context plumbing for GenAI telemetry (Go `conversation.go`, the content
//! capture switches of `content.go`, and the parent span Go carries in
//! `context.Context`).
//!
//! Deviations: the conversation ID is a typed `Context` value rather than OTel
//! baggage (no cross-process propagation is wired), and the active OTel
//! context rides the `Context` as [`OtelParent`] because the Rust `Context`
//! is not an OTel context.

use opentelemetry::KeyValue;
use ruagent_core::Context;

use super::attrs::ATTR_CONVERSATION_ID;

/// Go `EnvCaptureMessageContent`.
pub const ENV_CAPTURE_MESSAGE_CONTENT: &str = "OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT";

#[derive(Debug, Clone)]
struct ConversationId(String);

#[derive(Debug, Clone, Copy)]
struct ContentCaptureOff;

/// The OTel context of the innermost GenAI span, the parent of the next one.
#[derive(Debug, Clone)]
pub struct OtelParent(pub opentelemetry::Context);

/// Go `WithConversationID`.
pub fn with_conversation_id(ctx: &Context, id: &str) -> Context {
    if id.is_empty() {
        return ctx.clone();
    }
    ctx.with_value(ConversationId(id.to_owned()))
}

/// Go `ConversationIDFromContext`.
pub fn conversation_id_from_context(ctx: &Context) -> String {
    ctx.value::<ConversationId>()
        .map(|c| c.0.clone())
        .unwrap_or_default()
}

pub(crate) fn conversation_attribute(ctx: &Context) -> Option<KeyValue> {
    let id = conversation_id_from_context(ctx);
    (!id.is_empty()).then(|| KeyValue::new(ATTR_CONVERSATION_ID, id))
}

/// Go `IsContentCaptureEnabled`: message content goes on spans only when
/// the operator opts in.
pub fn is_content_capture_enabled() -> bool {
    matches!(
        std::env::var(ENV_CAPTURE_MESSAGE_CONTENT)
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            .as_str(),
        "true" | "1" | "yes" | "on"
    )
}

/// Go `WithoutContentCapture`: a call path whose content must never reach
/// telemetry, whatever the environment says.
pub fn without_content_capture(ctx: &Context) -> Context {
    ctx.with_value(ContentCaptureOff)
}

/// Go `ContentCaptureOff`.
pub fn content_capture_off(ctx: &Context) -> bool {
    ctx.value::<ContentCaptureOff>().is_some()
}

/// The parent OTel context for a new span: the innermost GenAI span on
/// `ctx`, else the thread's current OTel context.
pub(crate) fn parent(ctx: &Context) -> opentelemetry::Context {
    ctx.value::<OtelParent>()
        .map(|p| p.0.clone())
        .unwrap_or_else(opentelemetry::Context::current)
}

/// Go `ErrorLogAttr`: the value to log for `err` — only its class when
/// content capture is off (error text can quote the request).
pub fn error_log_value(ctx: &Context, err: &(dyn std::error::Error + 'static)) -> String {
    if content_capture_off(ctx) {
        super::errors::classify_error(err)
    } else {
        err.to_string()
    }
}
