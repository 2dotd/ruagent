//! Port of `gemini/service_tier.go`.

use std::collections::BTreeMap;

use serde_json::Value;

/// Go `serviceTier`: leave tier validation to the API so new tiers pass
/// through unchanged.
pub fn service_tier(opts: &BTreeMap<String, Value>) -> String {
    match opts.get("service_tier") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => {
            tracing::debug!(value = %v, "Gemini provider_opts: service_tier must be a string, ignoring");
            String::new()
        }
    }
}
