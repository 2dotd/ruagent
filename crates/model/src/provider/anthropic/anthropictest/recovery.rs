//! Port of `anthropictest/recovery.go`.

use serde_json::{json, Value};

use super::server::{body, event, message_delta, message_start, text_block};

/// Go `RecoveryToolReply`: interleaves text, signed thinking and a malformed
/// tool name. With `fallback`, a declined tool call and thinking precede the
/// marker.
pub fn recovery_tool_reply(id: &str, fallback: bool) -> String {
    let mut events = vec![message_start(id, "claude-opus-4-8", 10)];
    let mut index = 0;
    if fallback {
        events.push(event(
            "content_block_start",
            json!({"index": index, "content_block": {"type": "thinking", "thinking": "declined plan", "signature": "sig-declined"}}),
        ));
        events.push(event("content_block_stop", json!({"index": index})));
        index += 1;
        events.push(event(
            "content_block_start",
            json!({"index": index, "content_block": {"type": "tool_use", "id": "t-declined", "name": "record", "input": {}}}),
        ));
        events.push(event("content_block_stop", json!({"index": index})));
        index += 1;
    }
    events.extend(text_block(index, "before "));
    index += 1;
    if fallback {
        events.push(event(
            "content_block_start",
            json!({"index": index, "content_block": {
                "type": "fallback", "from": {"model": "claude-opus-4-8"}, "to": {"model": "claude-sonnet-4-6"},
                "trigger": {"type": "refusal", "category": "cyber"},
            }}),
        ));
        events.push(event("content_block_stop", json!({"index": index})));
        index += 1;
    }
    events.push(event(
        "content_block_start",
        json!({"index": index, "content_block": {"type": "thinking", "thinking": "plan", "signature": "sig-intact"}}),
    ));
    events.push(event("content_block_stop", json!({"index": index})));
    index += 1;
    events.extend(text_block(index, "middle"));
    index += 1;
    events.push(event(
        "content_block_start",
        json!({"index": index, "content_block": {"type": "tool_use", "id": "t-kept", "name": "record\" path=\"x", "input": {}}}),
    ));
    events.push(event(
        "content_block_delta",
        json!({"index": index, "delta": {"type": "input_json_delta", "partial_json": "{}"}}),
    ));
    events.push(event("content_block_stop", json!({"index": index})));
    index += 1;
    events.extend(text_block(index, " after"));
    events.push(message_delta("tool_use", json!({"output_tokens": 7})));
    events.push(event("message_stop", Value::Null));
    body(&events)
}
