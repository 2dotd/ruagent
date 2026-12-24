//! Port of `provider/openai/prompt_cache.go`: explicit prompt-cache
//! breakpoints (gpt-5.6+). `Message.cache_control` markers become
//! `prompt_cache_breakpoint: {"mode":"explicit"}` on the last supported
//! content block converted from that message. No request-level
//! `prompt_cache_options` is sent (implicit mode stays the default).

use serde_json::{json, Value};

use crate::config::ModelConfig;
use crate::modelinfo;
use crate::provider::catalog;
use crate::provider::oaistream::types::{ChatMessage, Content, ContentPart};

/// Go `sendsExplicitCacheBreakpoints`: gpt-5.6+ on a genuine OpenAI vendor
/// endpoint; the openai provider on a custom base_url never qualifies.
pub fn sends_explicit_cache_breakpoints(cfg: &ModelConfig, openai_vendor: bool) -> bool {
    if !modelinfo::openai_supports_explicit_prompt_cache(&cfg.model) {
        return false;
    }
    if cfg.provider == "openai" && !catalog::is_default_endpoint(&cfg.provider, &cfg.base_url) {
        return false;
    }
    modelinfo::is_openai_vendor(&cfg.provider, &cfg.model) || openai_vendor
}

fn to_parts(content: &mut Content) -> &mut Vec<ContentPart> {
    if let Content::Text(s) = content {
        *content = Content::Parts(vec![ContentPart::text(std::mem::take(s))]);
    }
    match content {
        Content::Parts(p) => p,
        Content::Text(_) => unreachable!("converted above"),
    }
}

/// Go `markChatCacheBreakpoint`: scans the messages backwards.
pub fn mark_chat_cache_breakpoint(msgs: &mut [ChatMessage]) -> bool {
    msgs.iter_mut().rev().any(mark_chat_message)
}

fn mark_chat_message(msg: &mut ChatMessage) -> bool {
    match msg {
        ChatMessage::System { content } | ChatMessage::Tool { content, .. } => {
            match to_parts(content).last_mut() {
                Some(p) => {
                    p.mark_breakpoint();
                    true
                }
                None => false,
            }
        }
        ChatMessage::User { content } => match to_parts(content).last_mut() {
            Some(p) => {
                p.mark_breakpoint();
                true
            }
            None => false,
        },
        ChatMessage::Assistant(a) => {
            // A tool-call-only assistant message has no block to carry it.
            let Some(content) = a.content.as_mut() else {
                return false;
            };
            match to_parts(content)
                .iter_mut()
                .rev()
                .find(|p| matches!(p, ContentPart::Text { .. }))
            {
                Some(p) => {
                    p.mark_breakpoint();
                    true
                }
                None => false,
            }
        }
    }
}

const MARKABLE: [&str; 3] = ["input_text", "input_image", "input_file"];

fn mark_last_part(parts: &mut [Value]) -> bool {
    match parts
        .iter_mut()
        .rev()
        .find(|p| p["type"].as_str().is_some_and(|t| MARKABLE.contains(&t)))
    {
        Some(p) => {
            p["prompt_cache_breakpoint"] = json!({"mode": "explicit"});
            true
        }
        None => false,
    }
}

/// String content/output becomes a one-element `input_text` list first.
fn markable_list(slot: &mut Value) -> Option<&mut Vec<Value>> {
    if let Some(s) = slot.as_str() {
        *slot = json!([{"type": "input_text", "text": s}]);
    }
    slot.as_array_mut()
}

/// Go `markResponseCacheBreakpoint`: function_call items cannot carry a
/// breakpoint and are skipped.
pub fn mark_response_cache_breakpoint(items: &mut [Value]) -> bool {
    items.iter_mut().rev().any(mark_response_item)
}

fn mark_response_item(item: &mut Value) -> bool {
    if item.get("role").is_some() && item.get("type").is_none() {
        // Assistant content is output_text, which cannot carry a breakpoint.
        if item["role"] == "assistant" {
            return false;
        }
        return markable_list(&mut item["content"]).is_some_and(|p| mark_last_part(p));
    }
    if item["type"] == "function_call_output" {
        return markable_list(&mut item["output"]).is_some_and(|p| mark_last_part(p));
    }
    false
}

#[cfg(test)]
mod tests;
