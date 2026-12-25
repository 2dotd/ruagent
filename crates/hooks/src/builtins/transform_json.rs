//! Port of `builtins/transform_json.go`.

use std::collections::BTreeMap;

use anyhow::anyhow;
use ruagent_core::context::Context;
use serde_json::Value;

use super::BuiltinResult;
use crate::types::{EventType, HookSpecificOutput, Input, Output};

pub const TRANSFORM_JSON: &str = "transform_json";

/// Keeps the top-level fields named in `args` of a JSON object response.
pub(crate) fn transform_json(_: &Context, input: &Input, args: &[String]) -> BuiltinResult {
    if input.hook_event_name != EventType::TOOL_RESPONSE_TRANSFORM || input.tool_error || args.is_empty() {
        return Ok(None);
    }
    let Some(Value::String(raw)) = &input.tool_response else {
        return Err(anyhow!("transform_json: expected JSON text"));
    };
    let fields: Option<BTreeMap<String, Value>> =
        serde_json::from_str(raw).map_err(|e| anyhow!("transform_json: decode response: {e}"))?;
    let Some(fields) = fields else {
        return Err(anyhow!("transform_json: expected a JSON object"));
    };
    // BTreeMap sorts keys like Go's map encoder.
    let selected: BTreeMap<&String, &Value> = args
        .iter()
        .filter_map(|k| fields.get_key_value(k))
        .collect();
    let updated = serde_json::to_string(&selected).map_err(|e| anyhow!("transform_json: encode response: {e}"))?;
    Ok(Some(Output {
        hook_specific_output: Some(HookSpecificOutput {
            hook_event_name: input.hook_event_name.clone(),
            updated_tool_response: Some(updated),
            ..Default::default()
        }),
        ..Default::default()
    }))
}
