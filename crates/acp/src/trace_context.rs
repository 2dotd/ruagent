//! Port of docker-agent `pkg/acp/tracing.go` (module renamed: `tracing`
//! would shadow the `tracing` crate): W3C trace-context
//! propagation across the ACP boundary. Inbound requests import only
//! `traceparent`/`tracestate` from `_meta` (never baggage or other keys);
//! outbound client requests and notifications carry the request's trace
//! context in their `_meta`.
//!
//! Deviation: there is no OpenTelemetry SDK in this crate. Each inbound
//! request with a valid parent gets a fresh child span ID (what Go's SDK
//! tracer does) and a `tracing` span named `acp.<method>`; a request
//! without a parent propagates nothing (Go's default no-op tracer).

use std::collections::HashMap;

use ruagent_core::Context;
use serde_json::Value;

/// Go's 512-byte cap on imported carrier values.
const MAX_CARRIER_VALUE: usize = 512;

/// The request's span context (Go `trace.SpanContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceContext {
    pub trace_id: String,
    pub span_id: String,
    pub flags: String,
    pub trace_state: String,
}

impl TraceContext {
    pub fn traceparent(&self) -> String {
        format!("00-{}-{}-{}", self.trace_id, self.span_id, self.flags)
    }
}

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Parse a version-00 `traceparent`; all-zero IDs are invalid (W3C).
fn parse_traceparent(value: &str) -> Option<(String, String)> {
    let mut parts = value.split('-');
    let (version, trace_id, span_id, flags) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some()
        || version != "00"
        || !is_lower_hex(trace_id, 32)
        || !is_lower_hex(span_id, 16)
        || !is_lower_hex(flags, 2)
        || trace_id.bytes().all(|b| b == b'0')
        || span_id.bytes().all(|b| b == b'0')
    {
        return None;
    }
    Some((trace_id.to_string(), flags.to_string()))
}

fn new_span_id() -> String {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    bytes[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Go `startACPRequest` (tracing.go:16-29): the request context with the
/// imported parent (if any) replaced by this request's span.
pub fn start_acp_request(
    ctx: &Context,
    method: &str,
    meta: Option<&HashMap<String, Value>>,
) -> Context {
    let carrier = |key: &str| {
        meta.and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .filter(|v| v.len() <= MAX_CARRIER_VALUE)
    };
    tracing::debug!(rpc.method = method, "acp.{method}");
    let Some((trace_id, flags)) = carrier("traceparent").and_then(parse_traceparent) else {
        return ctx.clone();
    };
    ctx.with_value(TraceContext {
        trace_id,
        span_id: new_span_id(),
        flags,
        trace_state: carrier("tracestate").unwrap_or_default().to_string(),
    })
}

/// Go `traceMeta` (tracing.go:31-49): `meta` without stale trace keys,
/// plus the context's trace headers; `None` when empty.
pub fn trace_meta(
    ctx: &Context,
    meta: Option<&HashMap<String, Value>>,
) -> Option<HashMap<String, Value>> {
    let mut result = meta.cloned().unwrap_or_default();
    for key in ["traceparent", "tracestate", "baggage"] {
        result.remove(key);
    }
    if let Some(tc) = ctx.value::<TraceContext>() {
        result.insert("traceparent".into(), Value::String(tc.traceparent()));
        if !tc.trace_state.is_empty() {
            result.insert("tracestate".into(), Value::String(tc.trace_state.clone()));
        }
    }
    (!result.is_empty()).then_some(result)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const PARENT: &str = "00-11111111111111111111111111111111-2222222222222222-01";

    /// Go `TestACPTraceMetadata` (tracing_test.go:51): only trace keys are
    /// imported, baggage is never forwarded, other meta passes through,
    /// the input map is untouched, and the outbound parent is a new span
    /// of the same trace.
    #[test]
    fn trace_metadata_imports_only_trace_context() {
        let meta: HashMap<String, Value> = [
            ("traceparent", json!(PARENT)),
            ("tracestate", json!("vendor=value")),
            ("baggage", json!("private=client-secret")),
            ("arbitrary", json!("untouched")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let ctx = start_acp_request(&Context::background(), "session/prompt", Some(&meta));
        let tc = ctx.value::<TraceContext>().unwrap();
        assert_eq!(tc.trace_id, "11111111111111111111111111111111");
        assert_eq!(tc.trace_state, "vendor=value");
        let out = trace_meta(&ctx, Some(&meta)).unwrap();
        assert!(!out.contains_key("baggage"));
        assert_eq!(out["arbitrary"], "untouched");
        assert_eq!(out["tracestate"], "vendor=value");
        let outbound = out["traceparent"].as_str().unwrap();
        assert_ne!(outbound, PARENT);
        assert!(outbound.starts_with("00-11111111111111111111111111111111-"));
        assert!(outbound.ends_with("-01"));
        assert_eq!(meta["traceparent"], PARENT);
        assert!(meta.contains_key("baggage"));
    }

    /// Edge: malformed or oversized parents are ignored; empty meta maps
    /// to `None`.
    #[test]
    fn invalid_parents_are_ignored() {
        for bad in [
            "garbage",
            "01-11111111111111111111111111111111-2222222222222222-01",
            "00-00000000000000000000000000000000-2222222222222222-01",
            "00-11111111111111111111111111111111-0000000000000000-01",
            "00-1111111111111111111111111111111G-2222222222222222-01",
        ] {
            let meta: HashMap<String, Value> = [("traceparent".to_string(), json!(bad))].into();
            let ctx = start_acp_request(&Context::background(), "m", Some(&meta));
            assert!(ctx.value::<TraceContext>().is_none(), "{bad}");
            assert_eq!(trace_meta(&ctx, Some(&meta)), None, "{bad}");
        }
        let long: HashMap<String, Value> = [(
            "traceparent".to_string(),
            json!(format!("{PARENT}{}", " ".repeat(600))),
        )]
        .into();
        let ctx = start_acp_request(&Context::background(), "m", Some(&long));
        assert!(ctx.value::<TraceContext>().is_none());
    }
}
