//! Port of `pkg/hooks/protocol.go`: decoding and validating hook stdout.

use std::fmt;

use ruagent_config::hook_events::{Contract, Rewrite};
use serde::de::{Deserializer, MapAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::Value;

use crate::config::event_contract;
use crate::types::{Decision, EventType, Output, Transition, DECISION_BLOCK_VALUE, TRANSITION_ACTION_ROUTE};

const OUTPUT_FIELDS: &[&str] = &[
    "continue",
    "stop_reason",
    "suppress_output",
    "system_message",
    "decision",
    "reason",
    "hook_specific_output",
];
const HSO_FIELDS: &[&str] = &[
    "hook_event_name",
    "permission_decision",
    "permission_decision_reason",
    "updated_input",
    "additional_context",
    "instruction_context",
    "summary",
    "updated_messages",
    "updated_tool_response",
    "updated_tool_result_meta",
    "updated_tool_documents",
    "transition",
    "metadata",
];
const TRANSITION_FIELDS: &[&str] = &["action", "agent"];
const INSTRUCTION_FIELDS: &[&str] = &[
    "path",
    "key",
    "group",
    "label",
    "content",
    "changed_content",
    "removed_content",
    "removed",
    "unavailable",
    "complete_group",
    "set_marker",
];
const DOCUMENT_FIELDS: &[&str] = &["name", "uri", "mimeType", "data", "text"];

/// Go `json.Decoder.DisallowUnknownFields` over the protocol structs.
/// Chat messages inside updated_messages are not checked.
fn check_unknown(v: &Value) -> Result<(), String> {
    fn check(obj: &Value, allowed: &[&str]) -> Result<(), String> {
        if let Value::Object(m) = obj {
            if let Some(k) = m.keys().find(|k| !allowed.contains(&k.as_str())) {
                return Err(format!("invalid hook output: json: unknown field {k:?}"));
            }
        }
        Ok(())
    }
    check(v, OUTPUT_FIELDS)?;
    if let Some(hso) = v.get("hook_specific_output") {
        check(hso, HSO_FIELDS)?;
        if let Some(t) = hso.get("transition") {
            check(t, TRANSITION_FIELDS)?;
        }
        for (field, allowed) in [
            ("instruction_context", INSTRUCTION_FIELDS),
            ("updated_tool_documents", DOCUMENT_FIELDS),
        ] {
            if let Some(Value::Array(items)) = hso.get(field) {
                for item in items {
                    check(item, allowed)?;
                }
            }
        }
    }
    Ok(())
}

/// Go `parseStdoutJSON`: `Ok(None)` for empty or (non-strict) non-JSON stdout.
pub(crate) fn parse_stdout_json(stdout: &str, strict: bool) -> Result<Option<Output>, String> {
    let s = stdout.trim();
    if s.is_empty() {
        return Ok(None);
    }
    if !s.starts_with('{') {
        if strict {
            return Err("strict_output requires a JSON object or empty stdout".into());
        }
        return Ok(None);
    }
    let mut stream = serde_json::Deserializer::from_str(s).into_iter::<Value>();
    let value = match stream.next() {
        Some(Ok(v)) => v,
        Some(Err(e)) => return Err(format!("invalid hook output: {e}")),
        None => return Ok(None),
    };
    if stream.next().is_some() {
        return Err("hook output must contain a single JSON object".into());
    }
    if strict {
        check_unknown(&value)?;
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|e| format!("invalid hook output: {e}"))
}

/// Go `validateOutput`: verdicts for every hook, capabilities when strict.
pub(crate) fn validate_output(event: &EventType, out: &Output, strict: bool) -> Result<(), String> {
    let c = event_contract(event);
    if strict && out.suppress_output {
        return Err("suppress_output is not supported; use stderr for diagnostics".into());
    }
    if !out.decision.is_empty() && out.decision != DECISION_BLOCK_VALUE {
        return Err(format!("invalid decision {:?}: expected block", out.decision));
    }
    if strict && !c.can_block && (!out.should_continue() || out.is_blocked()) {
        return Err(format!("{} does not support blocking output", c.name));
    }
    let Some(hso) = &out.hook_specific_output else {
        return Ok(());
    };
    if strict && !hso.hook_event_name.is_empty() && hso.hook_event_name != c.name {
        return Err(format!(
            "output hook_event_name {:?} does not match {}",
            hso.hook_event_name.as_str(),
            c.name
        ));
    }
    let d = &hso.permission_decision;
    if !(d.is_empty() || *d == Decision::ALLOW || *d == Decision::ASK || *d == Decision::DENY) {
        return Err(format!(
            "invalid permission_decision {:?}: expected allow, ask, or deny",
            d.as_str()
        ));
    }
    validate_transition(&c, hso.transition.as_ref())?;
    if !strict {
        return Ok(());
    }
    let fields = [
        (
            "permission_decision",
            !d.is_empty() || !hso.permission_decision_reason.is_empty(),
            c.permission(),
        ),
        ("updated_input", hso.updated_input.is_some(), c.rewrite == Rewrite::ToolInput),
        ("updated_messages", hso.updated_messages.is_some(), c.rewrite == Rewrite::Messages),
        (
            "updated_tool_response",
            hso.updated_tool_response.is_some(),
            c.rewrite == Rewrite::ToolResponse,
        ),
        (
            "updated_tool_result_meta",
            hso.updated_tool_result_meta.is_some(),
            c.rewrite == Rewrite::ToolResponse,
        ),
        (
            "updated_tool_documents",
            hso.updated_tool_documents.is_some(),
            c.rewrite == Rewrite::ToolResponse,
        ),
        ("metadata", hso.metadata.is_some(), c.metadata),
        ("additional_context", !hso.additional_context.is_empty(), c.context),
        ("instruction_context", !hso.instruction_context.is_empty(), c.instructions),
        ("summary", !hso.summary.is_empty(), c.summary),
    ];
    for (name, present, supported) in fields {
        if present && !supported {
            return Err(format!("{} does not support {name}", c.name));
        }
    }
    Ok(())
}

/// Go `validateTransition`: only control events may route, and only well-formed.
pub(crate) fn validate_transition(c: &Contract, t: Option<&Transition>) -> Result<(), String> {
    let Some(t) = t else { return Ok(()) };
    if !c.control {
        return Err(format!("{} does not support transition", c.name));
    }
    if t.action != TRANSITION_ACTION_ROUTE {
        return Err(format!(
            "invalid transition action {:?}: expected {TRANSITION_ACTION_ROUTE}",
            t.action
        ));
    }
    if t.agent.trim().is_empty() {
        return Err("route transition requires an agent".into());
    }
    Ok(())
}

/// Top-level object members in source order, duplicates included.
pub(crate) struct RawFields(pub Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for RawFields {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawFields;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<RawFields, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = m.next_entry::<String, Box<RawValue>>()? {
                    out.push((k, v));
                }
                Ok(RawFields(out))
            }
        }
        d.deserialize_map(V)
    }
}

pub(crate) enum FieldsError {
    NotObject,
    Trailing,
}

/// Decodes exactly one JSON object into its raw members.
pub(crate) fn raw_fields(raw: &str) -> Result<RawFields, FieldsError> {
    let mut stream = serde_json::Deserializer::from_str(raw).into_iter::<RawFields>();
    let fields = match stream.next() {
        Some(Ok(f)) => f,
        _ => return Err(FieldsError::NotObject),
    };
    if stream.next().is_some() {
        return Err(FieldsError::Trailing);
    }
    Ok(fields)
}

fn content_guard_fields(raw: &str, allowed: &[&str]) -> Result<Vec<(String, Box<RawValue>)>, String> {
    let fields = raw_fields(raw).map_err(|e| match e {
        FieldsError::NotObject => "content guard requires a JSON object".to_string(),
        FieldsError::Trailing => "content guard requires a single JSON object".to_string(),
    })?;
    let mut seen: Vec<&str> = Vec::new();
    for (k, _) in &fields.0 {
        if !allowed.contains(&k.as_str()) {
            return Err("unknown content guard field".into());
        }
        if seen.contains(&k.as_str()) {
            return Err("duplicate content guard field".into());
        }
        seen.push(k);
    }
    Ok(fields.0)
}

/// Go `parseContentGuardOutput`: rejects ambiguous JSON before decoding.
pub(crate) fn parse_content_guard_output(stdout: &str) -> Result<Option<Output>, String> {
    let fields = content_guard_fields(stdout, OUTPUT_FIELDS)?;
    if let Some((_, nested)) = fields.iter().find(|(k, _)| k == "hook_specific_output") {
        if nested.get() != "null" {
            content_guard_fields(nested.get(), &["hook_event_name"])?;
        }
    }
    parse_stdout_json(stdout, true)
}
