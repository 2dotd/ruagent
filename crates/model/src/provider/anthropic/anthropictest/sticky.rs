//! Port of `anthropictest/sticky.go`.

use serde_json::{json, Value};

use super::server::{body, event, message_delta, message_start, sticky_reply, text_block};

/// Go `Truncate`: ends `reply` before the first occurrence of the named SSE
/// event (exact event-name match).
pub fn truncate(reply: &str, before_event: &str) -> String {
    match reply.find(&format!("event: {before_event}\n")) {
        Some(i) => reply[..i].to_owned(),
        None => reply.to_owned(),
    }
}

/// Go `StickyTruncatedReply`: ends after the text, before `message_delta`
/// can confirm the serving model.
pub fn sticky_truncated_reply(id: &str, model: &str, text: &str) -> String {
    truncate(&sticky_reply(id, model, text), "message_delta")
}

/// Go `StickyMessageUsageReply`: sticky routing reported with a `message`
/// iteration and no marker.
pub fn sticky_message_usage_reply(id: &str, model: &str, text: &str) -> String {
    let mut events = vec![message_start(id, model, 20)];
    events.extend(text_block(0, text));
    events.push(message_delta(
        "end_turn",
        json!({
            "output_tokens": 6,
            "iterations": [{"type": "message", "model": model, "input_tokens": 20, "output_tokens": 6}],
        }),
    ));
    events.push(event("message_stop", Value::Null));
    body(&events)
}
