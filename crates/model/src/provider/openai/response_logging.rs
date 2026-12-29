//! Port of `pkg/model/provider/openai/response_logging.go` plus the request
//! debug logging of `client.go` (`CreateChatCompletionStream`,
//! `CreateResponseStream`): requests are logged at debug level with
//! attachment payloads, registered application data and reasoning
//! `encrypted_content` redacted. The model still receives the original body.

use ruagent_core::chat::Message;
use ruagent_core::Context;
use ruagent_platform::attachment::{redact_payloads, redact_request, REDACTED};
use serde_json::Value;

/// Go `redactResponse`: a raw stream payload for the debug log, without
/// attachment payloads, registered call arguments or encrypted state.
pub(crate) fn redact_response(raw: &serde_json::Value) -> String {
    let data = serde_json::to_vec(raw).unwrap_or_default();
    redact_encrypted_content(&redact_payloads(&data))
}

/// Go `redactEncryptedContent`: replaces every `encrypted_content` value in a
/// JSON document. Input without the key is returned unchanged.
pub(crate) fn redact_encrypted_content(data: &[u8]) -> String {
    if !data
        .windows(br#""encrypted_content""#.len())
        .any(|w| w == br#""encrypted_content""#)
    {
        return String::from_utf8_lossy(data).into_owned();
    }
    let Ok(mut value) = serde_json::from_slice::<Value>(data) else {
        return "<invalid JSON>".to_owned();
    };
    redact_encrypted_value(&mut value);
    serde_json::to_string(&value).unwrap_or_else(|_| "<invalid JSON>".to_owned())
}

fn redact_encrypted_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, field) in map.iter_mut() {
                if key == "encrypted_content" {
                    *field = Value::String(REDACTED.to_owned());
                } else {
                    redact_encrypted_value(field);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_encrypted_value),
        _ => {}
    }
}

/// Go's `slog.DebugContext(ctx, "OpenAI chat completion request", ...)`.
pub(crate) fn log_chat_request(ctx: &Context, body: &Value, messages: &[Message]) {
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    match serde_json::to_vec(body) {
        Ok(json) => {
            let request =
                String::from_utf8_lossy(&redact_request(ctx, &json, messages)).into_owned();
            tracing::debug!(request = %request, "OpenAI chat completion request");
        }
        Err(error) => tracing::error!(%error, "Failed to marshal OpenAI request to JSON"),
    }
}

/// Go's `slog.DebugContext(ctx, "OpenAI responses request", ...)`.
pub(crate) fn log_responses_request(ctx: &Context, body: &Value, messages: &[Message]) {
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    match serde_json::to_vec(body) {
        Ok(json) => {
            let request = redact_encrypted_content(&redact_request(ctx, &json, messages));
            tracing::debug!(request = %request, "OpenAI responses request");
        }
        Err(error) => tracing::error!(%error, "Failed to marshal OpenAI responses request to JSON"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_encrypted_content_replaces_nested_values() {
        let data = br#"{"input":[{"type":"reasoning","encrypted_content":"secret","summary":[]},{"nested":{"encrypted_content":"other"}}]}"#;
        let got = redact_encrypted_content(data);
        assert!(!got.contains("secret") && !got.contains("other"), "{got}");
        assert_eq!(got.matches(REDACTED).count(), 2, "{got}");
    }

    #[test]
    fn redact_encrypted_content_passes_through_without_key_or_on_invalid_json() {
        assert_eq!(redact_encrypted_content(br#"{"a":1}"#), r#"{"a":1}"#);
        assert_eq!(
            redact_encrypted_content(br#"{"encrypted_content": "#),
            "<invalid JSON>"
        );
    }
}
