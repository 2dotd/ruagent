//! Port of `builtins/redact_secrets.go`: scrubs secrets from tool arguments
//! (tool_input_transform / pre_tool_use), outgoing chat (before_llm_call)
//! and tool output (tool_response_transform).

use ruagent_core::chat::{Message, MessagePartType};
use ruagent_core::context::Context;
use ruagent_core::tools::DocumentContent;
use serde_json::{Map, Value};

use super::BuiltinResult;
use crate::portcullis;
use crate::types::{EventType, HookSpecificOutput, Input, Output};

pub const REDACT_SECRETS: &str = "redact_secrets";

/// Dispatches on the event; other events log and no-op so a typo never
/// fails a fail-closed event.
pub(crate) fn redact_secrets(_: &Context, input: &Input, _: &[String]) -> BuiltinResult {
    let e = &input.hook_event_name;
    if *e == EventType::TOOL_INPUT_TRANSFORM || *e == EventType::PRE_TOOL_USE {
        return Ok(redact_tool_args(input));
    }
    if *e == EventType::BEFORE_LLM_CALL {
        return Ok(redact_outgoing_messages(input));
    }
    if *e == EventType::TOOL_RESPONSE_TRANSFORM {
        return Ok(redact_tool_output(input));
    }
    tracing::warn!(event = %e, "redact_secrets builtin invoked under unsupported event; no-op");
    Ok(None)
}

/// Only changed top-level keys go into updated_input; the pipeline keeps the rest.
fn redact_tool_args(input: &Input) -> Option<Output> {
    if input.tool_input.is_empty() {
        return None;
    }
    let updated = redact_tool_input(&input.tool_input)?;
    Some(Output {
        system_message: format!(
            "redact_secrets: redacted secret material from arguments of tool {:?}",
            input.tool_name
        ),
        hook_specific_output: Some(HookSpecificOutput {
            hook_event_name: input.hook_event_name.clone(),
            updated_input: Some(updated),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// Returns the full rewritten slice (the runtime swaps in all of it).
fn redact_outgoing_messages(input: &Input) -> Option<Output> {
    if input.messages.is_empty() {
        return None;
    }
    let out: Vec<Message> = input.messages.iter().map(redact_message).collect();
    if out == input.messages {
        return None;
    }
    Some(Output {
        hook_specific_output: Some(HookSpecificOutput {
            hook_event_name: EventType::BEFORE_LLM_CALL,
            updated_messages: Some(out),
            ..Default::default()
        }),
        ..Default::default()
    })
}

fn redact_tool_output(input: &Input) -> Option<Output> {
    let mut out = HookSpecificOutput {
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        ..Default::default()
    };
    if let Some(Value::String(original)) = &input.tool_response {
        let scrubbed = portcullis::redact(original);
        if scrubbed != *original {
            out.updated_tool_response = Some(scrubbed);
        }
    }
    if let Some(meta) = &input.tool_result_meta {
        if let Some(r) = redact_json(meta) {
            out.updated_tool_result_meta = Some(r);
        }
    }
    out.updated_tool_documents = redact_tool_documents(&input.tool_documents);
    if out.updated_tool_response.is_none()
        && out.updated_tool_result_meta.is_none()
        && out.updated_tool_documents.is_none()
    {
        return None;
    }
    Some(Output {
        hook_specific_output: Some(out),
        ..Default::default()
    })
}

/// Scrubs every string field of inline attachments; binary data is opaque.
fn redact_tool_documents(docs: &[DocumentContent]) -> Option<Vec<DocumentContent>> {
    let out: Vec<DocumentContent> = docs
        .iter()
        .map(|d| DocumentContent {
            name: portcullis::redact(&d.name),
            uri: portcullis::redact(&d.uri),
            mime_type: portcullis::redact(&d.mime_type),
            data: d.data.clone(),
            text: portcullis::redact(&d.text),
        })
        .collect();
    (out.as_slice() != docs).then_some(out)
}

fn redact_tool_input(m: &Map<String, Value>) -> Option<Map<String, Value>> {
    let changed: Map<String, Value> = m
        .iter()
        .filter_map(|(k, v)| redact_any(v).map(|nv| (k.clone(), nv)))
        .collect();
    (!changed.is_empty()).then_some(changed)
}

/// Recursively scrubs strings in `v`; `None` when nothing changed.
fn redact_any(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => {
            let r = portcullis::redact(s);
            (r != *s).then_some(Value::String(r))
        }
        Value::Object(o) => {
            let mut changed = false;
            let out = o
                .iter()
                .map(|(k, item)| {
                    let nv = redact_any(item);
                    changed |= nv.is_some();
                    (k.clone(), nv.unwrap_or_else(|| item.clone()))
                })
                .collect();
            changed.then_some(Value::Object(out))
        }
        Value::Array(a) => {
            let mut changed = false;
            let out = a
                .iter()
                .map(|item| {
                    let nv = redact_any(item);
                    changed |= nv.is_some();
                    nv.unwrap_or_else(|| item.clone())
                })
                .collect();
            changed.then_some(Value::Array(out))
        }
        _ => None,
    }
}

/// Go `RedactJSON`: scrubs strings in JSON without rounding numbers;
/// `None` when unchanged.
pub fn redact_json(v: &Value) -> Option<Value> {
    redact_any(v)
}

/// Scrubs every text-bearing field that round-trips to a provider.
fn redact_message(m: &Message) -> Message {
    let mut m = m.clone();
    m.content = portcullis::redact(&m.content);
    m.reasoning_content = portcullis::redact(&m.reasoning_content);
    for part in &mut m.multi_content {
        if part.kind == Some(MessagePartType::Text) {
            part.text = portcullis::redact(&part.text);
        }
        if part.kind == Some(MessagePartType::Document) {
            if let Some(doc) = &mut part.document {
                doc.name = portcullis::redact(&doc.name);
                doc.mime_type = portcullis::redact(&doc.mime_type);
                let text = portcullis::redact(&doc.source.inline_text);
                if text != doc.source.inline_text {
                    doc.size = text.len() as i64;
                    doc.source.inline_text = text;
                }
            }
        }
    }
    if let Some(fc) = &mut m.function_call {
        fc.arguments = portcullis::redact(&fc.arguments);
    }
    for tc in &mut m.tool_calls {
        tc.function.arguments = portcullis::redact(&tc.function.arguments);
    }
    if let Some(r) = m.tool_result_meta.as_ref().and_then(redact_json) {
        m.tool_result_meta = Some(r);
    }
    // Anthropic replays recorded request texts verbatim from these logs.
    // Content/Block are signed payloads guarded by visible-content checks.
    if let Some(state) = &mut m.provider_state {
        if let Some(r) = state.request_context.as_ref().and_then(redact_json) {
            state.request_context = Some(r);
        }
    }
    if let Some(c) = &mut m.compaction {
        if let Some(r) = c.request_context.as_ref().and_then(redact_json) {
            c.request_context = Some(r);
        }
    }
    m
}
