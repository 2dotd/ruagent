//! Port of `pkg/evaluation/structured_output.go`.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::types::Event;

/// Go `structuredoutput.ToolName`. Deviation: `ruagent-tools` has no
/// `builtin/structuredoutput` module yet, so the constant is mirrored here.
pub const STRUCTURED_OUTPUT_TOOL_NAME: &str = "__structured_output__";

fn str_field<'a>(m: &'a serde_json::Map<String, Value>, key: &str) -> &'a str {
    m.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Go `acceptedStructuredOutputs`: event index → JSON response of each
/// successful, correlated internal output call. Rejected calls and arbitrary
/// tool JSON are never treated as final answers.
pub(crate) fn accepted_structured_outputs(events: &[Event]) -> HashMap<usize, String> {
    let mut calls: HashSet<(String, String)> = HashSet::new();
    let mut outputs = HashMap::new();
    for (index, event) in events.iter().enumerate() {
        let kind = event.get("type").and_then(Value::as_str);
        if kind == Some("tool_call") {
            let empty = serde_json::Map::new();
            let call = event
                .get("tool_call")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            let function = call
                .get("function")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            let id = str_field(call, "id");
            if function.get("name").and_then(Value::as_str) == Some(STRUCTURED_OUTPUT_TOOL_NAME)
                && !id.is_empty()
            {
                calls.insert((id.to_string(), str_field(event, "agent_name").to_string()));
            }
            continue;
        }
        if kind != Some("tool_call_response") {
            continue;
        }
        let key = (
            str_field(event, "tool_call_id").to_string(),
            str_field(event, "agent_name").to_string(),
        );
        if !calls.contains(&key) {
            continue;
        }
        let name = event
            .get("tool_definition")
            .and_then(Value::as_object)
            .and_then(|d| d.get("name"))
            .and_then(Value::as_str);
        let Some(result) = event.get("result").and_then(Value::as_object) else {
            continue;
        };
        if name != Some(STRUCTURED_OUTPUT_TOOL_NAME) {
            continue;
        }
        calls.remove(&key);
        if result.get("isError") == Some(&Value::Bool(true)) {
            continue;
        }
        let response = str_field(event, "response");
        if serde_json::from_str::<serde::de::IgnoredAny>(response).is_ok() {
            outputs.insert(index, response.to_string());
        }
    }
    outputs
}
