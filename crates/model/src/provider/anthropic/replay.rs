//! Port of `anthropic/response_content.go`: replaying recorded Anthropic
//! content blocks (thinking signatures, redacted thinking, interleaving)
//! instead of the flattened message fields.

use ruagent_core::chat::{Message, PROVIDER_STATE_VERSION};
use ruagent_core::{Error, Result};
use serde_json::{Map, Value};

use super::PROVIDER_STATE_NAME;
use crate::provider::provider_state::{has_own_raw_content, replayable_provider_state};

/// Response block types the SDK models (and so can send back); the Beta
/// API adds the server-fallback and compaction blocks.
const KNOWN_BLOCKS: &[&str] = &[
    "text",
    "thinking",
    "redacted_thinking",
    "tool_use",
    "server_tool_use",
    "web_search_tool_result",
    "web_fetch_tool_result",
    "code_execution_tool_result",
    "bash_code_execution_tool_result",
    "text_editor_code_execution_tool_result",
    "tool_search_tool_result",
    "container_upload",
];
const BETA_ONLY_BLOCKS: &[&str] = &["fallback", "compaction", "mcp_tool_use", "mcp_tool_result"];

fn str_of<'a>(b: &'a Value, key: &str) -> &'a str {
    b.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Go `rawBlock.skip`: empty text and unsigned (truncated) thinking.
fn skip(b: &Value) -> bool {
    match str_of(b, "type") {
        "text" => str_of(b, "text").is_empty(),
        "thinking" => str_of(b, "signature").is_empty(),
        _ => false,
    }
}

/// SDK `ContentBlockUnion.ToParam` on raw JSON: response-only nulls dropped.
fn to_param(b: &Value, beta: bool) -> Option<Value> {
    let kind = str_of(b, "type");
    if !(KNOWN_BLOCKS.contains(&kind) || beta && BETA_ONLY_BLOCKS.contains(&kind)) {
        return None;
    }
    let obj: Map<String, Value> = b
        .as_object()?
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Some(Value::Object(obj))
}

fn to_params(blocks: &[Value], beta: bool) -> Result<Vec<Value>> {
    let mut params = Vec::with_capacity(blocks.len());
    for b in blocks.iter().filter(|b| !skip(b)) {
        match to_param(b, beta) {
            Some(p) => params.push(p),
            None => {
                return Err(Error::Provider(format!(
                    "anthropic: unsupported content block type {:?}",
                    str_of(b, "type")
                )))
            }
        }
    }
    Ok(params)
}

/// Go `toolInput`: invalid or empty JSON becomes an empty object.
pub fn tool_input(raw: &str) -> Value {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Null) | Err(_) => Value::Object(Map::new()),
        Ok(v) => v,
    }
}

/// Go `toolUseInput`: the arguments object, or `{}` when not an object.
pub fn tool_use_input(raw: &str) -> Value {
    match tool_input(raw) {
        v @ Value::Object(_) => v,
        _ => Value::Object(Map::new()),
    }
}

fn tool_use_matches(msg: &Message, call: usize, b: &Value) -> bool {
    let tc = &msg.tool_calls[call];
    let input = b.get("input").map(Value::to_string).unwrap_or_default();
    tc.id == str_of(b, "id")
        && tc.function.name == str_of(b, "name")
        && tool_input(&tc.function.arguments) == tool_input(&input)
}

/// Go `describes`: the raw blocks still concatenate to the flattened fields.
fn describes(msg: &Message, blocks: &[Value]) -> bool {
    let (mut text, mut thinking) = (String::new(), String::new());
    let mut calls = 0;
    for b in blocks {
        match str_of(b, "type") {
            "text" => text.push_str(str_of(b, "text")),
            "thinking" => thinking.push_str(str_of(b, "thinking")),
            "tool_use" => {
                if calls >= msg.tool_calls.len() || !tool_use_matches(msg, calls, b) {
                    return false;
                }
                calls += 1;
            }
            _ => {}
        }
    }
    calls == msg.tool_calls.len() && text == msg.content && thinking == msg.reasoning_content
}

fn as_blocks(content: &Value) -> Option<Vec<Value>> {
    content.as_array().cloned()
}

/// Go `replayContent` / `betaReplayContent`. `Ok(None)` means fall back to
/// the flattened fields; an error means the state is ours but malformed.
pub fn replay_content(msg: &Message, beta: bool) -> Result<Option<Vec<Value>>> {
    let Some(state) = replayable_provider_state(msg, PROVIDER_STATE_NAME) else {
        return Ok(None);
    };
    let Some(blocks) = as_blocks(&project_server_fallback(&state.content, beta)) else {
        return Err(Error::Provider(
            "anthropic: decoding raw response content: not an array".into(),
        ));
    };
    if !describes(msg, &blocks) {
        return Ok(None);
    }
    let params = to_params(&blocks, beta)?;
    Ok((!params.is_empty()).then_some(params))
}

/// Go `recoveredContent`: rebuilds the recorded response in its original
/// order with text, tool names and arguments taken from `msg`.
pub fn recovered_content(
    msg: &Message,
    keep_markers: bool,
    keep_thinking: bool,
) -> Option<Vec<Value>> {
    let state = msg.provider_state.as_ref()?;
    if !has_own_raw_content(msg, PROVIDER_STATE_NAME) || state.version > PROVIDER_STATE_VERSION {
        return None;
    }
    let mut blocks = as_blocks(&project_server_fallback(&state.content, keep_markers))?;
    let (mut thinking, mut visible) = (String::new(), String::new());
    let mut text = Vec::new();
    let (mut last_thinking, mut first_tool) = (-1i64, blocks.len() as i64);
    let mut call = 0;
    for (i, b) in blocks.iter_mut().enumerate() {
        match str_of(b, "type") {
            "thinking" => {
                thinking.push_str(str_of(b, "thinking"));
                last_thinking = i as i64;
            }
            "redacted_thinking" => last_thinking = i as i64,
            "text" => {
                visible.push_str(str_of(b, "text"));
                text.push(i);
            }
            "tool_use" => {
                if call == 0 {
                    first_tool = i as i64;
                }
                if call >= msg.tool_calls.len() || str_of(b, "id") != msg.tool_calls[call].id {
                    return None;
                }
                let tc = &msg.tool_calls[call];
                let obj = b.as_object_mut()?;
                obj.insert("name".into(), Value::String(tc.function.name.clone()));
                obj.insert("input".into(), tool_input(&tc.function.arguments));
                call += 1;
            }
            _ => {}
        }
    }
    if call != msg.tool_calls.len() || (!keep_thinking && thinking != msg.reasoning_content) {
        return None;
    }
    if visible == msg.content {
        return Some(blocks);
    }
    // Edits cannot be split across several original text blocks without
    // moving text across thinking, tools or fallback markers.
    match text.as_slice() {
        [_, _, ..] => None,
        [only] => {
            if last_thinking > *only as i64 {
                return None;
            }
            blocks[*only]
                .as_object_mut()?
                .insert("text".into(), Value::String(msg.content.clone()));
            Some(blocks)
        }
        [] => {
            if last_thinking >= first_tool {
                return None;
            }
            let mut t = Map::new();
            t.insert("type".into(), "text".into());
            t.insert("text".into(), Value::String(msg.content.clone()));
            blocks.insert(first_tool as usize, Value::Object(t));
            Some(blocks)
        }
    }
}

/// Go `recoveredParams` / `betaRecoveredParams`.
pub fn recovered_params(msg: &Message, keep_thinking: bool, beta: bool) -> Option<Vec<Value>> {
    let blocks = recovered_content(msg, beta, keep_thinking)?;
    let params = to_params(&blocks, beta).ok()?;
    (!params.is_empty()).then_some(params)
}

/// Go `recordedThinking`: unreadable or newer states are assumed to think.
pub fn recorded_thinking(msg: &Message) -> bool {
    let Some(state) = msg.provider_state.as_ref() else {
        return false;
    };
    if state.version > PROVIDER_STATE_VERSION {
        return true;
    }
    let Some(blocks) = as_blocks(&project_server_fallback(&state.content, false)) else {
        return true;
    };
    blocks.iter().any(|b| {
        let t = str_of(b, "type");
        (t == "thinking" && !str_of(b, "signature").is_empty()) || t == "redacted_thinking"
    })
}

/// Go `projectServerFallback`: after a server fallback the markers, text
/// and everything after the final marker stay; thinking, connector text
/// and client tool use before it go, as does an unanswered server tool use.
pub fn project_server_fallback(content: &Value, keep_markers: bool) -> Value {
    let Some(blocks) = content.as_array() else {
        return content.clone();
    };
    let Some(final_marker) = blocks.iter().rposition(|b| str_of(b, "type") == "fallback") else {
        return content.clone();
    };
    let results: Vec<&str> = blocks
        .iter()
        .map(|b| str_of(b, "tool_use_id"))
        .filter(|id| !id.is_empty())
        .collect();
    let kept = blocks
        .iter()
        .enumerate()
        .filter(|(i, b)| {
            let t = str_of(b, "type");
            if t == "fallback" {
                return keep_markers;
            }
            if *i < final_marker {
                match t {
                    "thinking" | "redacted_thinking" | "connector_text" | "tool_use" => {
                        return false
                    }
                    "server_tool_use" => return results.contains(&str_of(b, "id")),
                    _ => {}
                }
            }
            true
        })
        .map(|(_, b)| b.clone())
        .collect();
    Value::Array(kept)
}

#[cfg(test)]
mod tests;
