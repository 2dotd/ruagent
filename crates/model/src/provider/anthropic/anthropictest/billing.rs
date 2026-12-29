//! Port of `anthropictest/billing.go`.

use serde_json::{json, Map, Value};

use super::server::{body, event, message_start};

/// Go `BillingHop`: one model's server-tool iterations and refusal evidence.
/// Each iteration is `[input, output, cache read, cache creation]`; a `Null`
/// category is an explicit JSON null unless `missing_category` is set.
#[derive(Debug, Clone, Default)]
pub struct BillingHop {
    pub model: String,
    /// Overrides the marker source to model the request alias echo.
    pub from: String,
    pub iterations: Vec<[i64; 4]>,
    pub category: Value,
    pub missing_category: bool,
}

/// Go `FallbackBillingReply`: usage for a fallback chain, with a terminal
/// refusal when `exhausted`. A single hop scripts sticky routing.
pub fn fallback_billing_reply(id: &str, exhausted: bool, hops: &[BillingHop]) -> String {
    let mut events = vec![message_start(id, &hops[0].model, 0)];
    let mut iterations = Vec::new();
    let mut last = [0i64; 4];
    for (i, hop) in hops.iter().enumerate() {
        let kind = if i > 0 || hops.len() == 1 {
            "fallback_message"
        } else {
            "message"
        };
        for (j, tokens) in hop.iterations.iter().enumerate() {
            let row_kind = if j + 1 < hop.iterations.len() {
                "message"
            } else {
                kind
            };
            iterations.push(json!({
                "type": row_kind, "model": hop.model, "input_tokens": tokens[0], "output_tokens": tokens[1],
                "cache_read_input_tokens": tokens[2], "cache_creation_input_tokens": tokens[3],
            }));
            last = *tokens;
        }
        if i + 1 < hops.len() {
            let from = if hop.from.is_empty() {
                &hop.model
            } else {
                &hop.from
            };
            let mut trigger = Map::new();
            trigger.insert("type".into(), json!("refusal"));
            if !hop.missing_category {
                trigger.insert("category".into(), hop.category.clone());
            }
            events.push(event(
                "content_block_start",
                json!({"index": i, "content_block": {
                    "type": "fallback", "from": {"model": from}, "to": {"model": hops[i + 1].model}, "trigger": trigger,
                }}),
            ));
            events.push(event("content_block_stop", json!({"index": i})));
        }
    }
    let mut delta = Map::new();
    delta.insert("stop_reason".into(), json!("end_turn"));
    if exhausted {
        delta.insert("stop_reason".into(), json!("refusal"));
        let last_hop = &hops[hops.len() - 1];
        let mut details = Map::new();
        details.insert("type".into(), json!("refusal"));
        if !last_hop.missing_category {
            details.insert("category".into(), last_hop.category.clone());
        }
        delta.insert("stop_details".into(), Value::Object(details));
    }
    events.push(event(
        "message_delta",
        json!({"delta": delta, "usage": {
            "input_tokens": last[0], "output_tokens": last[1], "cache_read_input_tokens": last[2],
            "cache_creation_input_tokens": last[3], "iterations": iterations,
        }}),
    ));
    events.push(event("message_stop", Value::Null));
    body(&events)
}
