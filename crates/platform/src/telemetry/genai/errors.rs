//! Port of `pkg/telemetry/genai/errors.go`: low-cardinality `error.type`
//! values for spans and metrics.

use std::error::Error as StdError;

/// Go `ErrorTypeOther`.
pub const ERROR_TYPE_OTHER: &str = "_OTHER";

fn status_class(status: u16) -> Option<&'static str> {
    match status {
        401 => Some("auth"),
        403 => Some("forbidden"),
        429 => Some("rate_limit"),
        _ => None,
    }
}

/// Go `ClassifyError`: cancellation, then the HTTP status, then message
/// heuristics, then the network layer; `_OTHER` otherwise.
pub fn classify_error(err: &(dyn StdError + 'static)) -> String {
    let mut chain: Vec<&(dyn StdError + 'static)> = vec![err];
    let mut cur = err.source();
    while let Some(next) = cur {
        chain.push(next);
        cur = next.source();
    }
    for e in &chain {
        if let Some(core) = e.downcast_ref::<ruagent_core::Error>() {
            match core {
                ruagent_core::Error::Cancelled => return "context_canceled".into(),
                ruagent_core::Error::CallTimeout(_) => return "deadline_exceeded".into(),
                _ => {}
            }
        }
    }
    for e in &chain {
        let status = e
            .downcast_ref::<ruagent_core::Error>()
            .and_then(|c| match c {
                ruagent_core::Error::Status { status, .. } => Some(*status),
                _ => None,
            })
            .or_else(|| {
                e.downcast_ref::<reqwest::Error>()
                    .and_then(|r| r.status())
                    .map(|s| s.as_u16())
            });
        if let Some(class) = status.and_then(status_class) {
            return class.into();
        }
    }

    let msg = err.to_string().to_lowercase();
    let has = |s: &str| msg.contains(s);
    if has("context length") || has("context_length") {
        return "context_length_exceeded".into();
    }
    if has("rate limit") || has("429") {
        return "rate_limit".into();
    }
    if has("401") || has("unauthorized") || has("authentication") {
        return "auth".into();
    }
    if has("403") || has("forbidden") || has("permission") {
        return "forbidden".into();
    }
    if has("content policy") || has("content filter") || has("safety") {
        return "content_policy".into();
    }

    for e in &chain {
        if let Some(r) = e.downcast_ref::<reqwest::Error>() {
            if r.is_timeout() {
                return "network_timeout".into();
            }
            if r.is_connect() || r.is_request() {
                return "network".into();
            }
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            return if io.kind() == std::io::ErrorKind::TimedOut {
                "network_timeout".into()
            } else {
                "network".into()
            };
        }
    }
    ERROR_TYPE_OTHER.into()
}

/// Go `KeyValue` of the optional `StreamAttributer`; Go's `any` value is
/// limited to the types `applyExtraAttribute` converts.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamKeyValue {
    pub key: String,
    pub value: StreamValue,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamValue {
    String(String),
    Bool(bool),
    Int(i64),
    Float(f64),
    StringSlice(Vec<String>),
}

/// Go `applyExtraAttribute`: empty keys are dropped.
pub(crate) fn apply_extra_attribute(span: &super::span::ChatSpan, kv: StreamKeyValue) {
    use opentelemetry::{Array, KeyValue, StringValue, Value};
    if kv.key.is_empty() {
        return;
    }
    let value = match kv.value {
        StreamValue::String(v) => Value::from(v),
        StreamValue::Bool(v) => Value::from(v),
        StreamValue::Int(v) => Value::from(v),
        StreamValue::Float(v) => Value::from(v),
        StreamValue::StringSlice(v) => Value::Array(Array::String(
            v.into_iter().map(StringValue::from).collect(),
        )),
    };
    span.set_attributes(vec![KeyValue::new(kv.key, value)]);
}
