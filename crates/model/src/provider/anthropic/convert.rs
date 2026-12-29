//! Message, tool and system-block conversion for the Messages API
//! (`client.go` `convertMessagesWithDeferred`, `beta_converter.go`,
//! `cache_control.go`, `ConvertParametersToSchema`). Both APIs share the
//! wire shape, so one converter serves both; the differences are kept
//! behind `beta` (see the per-branch comments).

use std::collections::HashMap;

use ruagent_core::chat::{Message, MessagePart, MessagePartType, MessageRole};
use ruagent_core::tools::Tool;
use ruagent_core::{Error, Result};
use serde_json::{json, Map, Value};

use super::replay::{recorded_thinking, recovered_params, replay_content, tool_use_input};
use super::{Client, PROVIDER_STATE_NAME};
use crate::provider::provider_state::{active_tool_loop_start, has_own_raw_content};

/// Go `maxSystemCacheBreakpoints`: of Anthropic's 4 breakpoints, up to 2 go
/// to system blocks, 0 or 1 to the tool list, the rest to the message tail.
pub const MAX_SYSTEM_CACHE_BREAKPOINTS: usize = 2;

pub fn ephemeral() -> Value {
    json!({"type": "ephemeral"})
}

pub fn text_block(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

/// Go `messageCacheBreakpoints`.
pub fn message_cache_breakpoints(tools: &[Tool]) -> usize {
    if contains_deferred_tool(tools) {
        1
    } else {
        2
    }
}

/// Go `extractSystemBlocks`: trimmed text blocks; upstream cache marks are
/// honoured up to the system budget.
pub fn extract_system_blocks(messages: &[Message]) -> Vec<Value> {
    let mut blocks: Vec<Value> = Vec::new();
    let mut marked = 0;
    for msg in messages.iter().filter(|m| m.role == MessageRole::System) {
        if !msg.multi_content.is_empty() {
            for part in &msg.multi_content {
                if part.kind == Some(MessagePartType::Text) {
                    let t = part.text.trim();
                    if !t.is_empty() {
                        blocks.push(text_block(t));
                    }
                }
            }
        } else {
            // YAML literal blocks (instruction: |) always end in a newline.
            let t = msg.content.trim();
            if !t.is_empty() {
                blocks.push(text_block(t));
            }
        }
        if msg.cache_control {
            if let Some(last) = blocks.last_mut().and_then(Value::as_object_mut) {
                if last.contains_key("cache_control") {
                    continue;
                }
                if marked >= MAX_SYSTEM_CACHE_BREAKPOINTS {
                    tracing::debug!(
                        max = MAX_SYSTEM_CACHE_BREAKPOINTS,
                        "Dropping over-budget system cache breakpoint mark"
                    );
                    continue;
                }
                last.insert("cache_control".into(), ephemeral());
                marked += 1;
            }
        }
    }
    blocks
}

/// SDK `GetCacheControl` is nil for thinking blocks (and fallback markers).
fn accepts_cache_control(block: &Value) -> bool {
    !matches!(
        block.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking" | "fallback")
    )
}

/// Go `applyMessageCacheControl`: marks the last block of the last
/// `breakpoints` messages.
pub fn apply_message_cache_control(messages: &mut [Value], breakpoints: usize) {
    let n = messages.len();
    for m in messages.iter_mut().skip(n.saturating_sub(breakpoints)) {
        let Some(last) = m
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .and_then(|c| c.last_mut())
        else {
            continue;
        };
        if accepts_cache_control(last) {
            if let Some(o) = last.as_object_mut() {
                o.insert("cache_control".into(), ephemeral());
            }
        }
    }
}

fn message(role: &str, content: Vec<Value>) -> Value {
    json!({"role": role, "content": content})
}

/// Go `toolResultText`.
pub fn tool_result_text(text: &str) -> &str {
    if text.trim().is_empty() {
        "(no output)"
    } else {
        text
    }
}

/// Go `extractMediaType`.
fn extract_media_type(prefix: &str) -> &'static str {
    for t in ["image/jpeg", "image/png", "image/gif", "image/webp"] {
        if prefix.contains(t) {
            return t;
        }
    }
    "image/jpeg"
}

/// Go `parseImageDataURL`.
pub fn parse_image_data_url(url: &str) -> Option<(&str, &'static str)> {
    if !url.starts_with("data:") {
        return None;
    }
    let (prefix, data) = url.split_once(',')?;
    Some((data, extract_media_type(prefix)))
}

fn base64_image(data: &str, media_type: &str) -> Value {
    json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}})
}

fn tool_result_image(part: &MessagePart) -> Option<Value> {
    let (data, mt) = parse_image_data_url(&part.image_url.as_ref()?.url)?;
    Some(base64_image(data, mt))
}

/// Go `hasRichToolResultMultiContent`.
fn has_rich_tool_result(parts: &[MessagePart]) -> bool {
    parts.iter().any(|p| match p.kind {
        Some(MessagePartType::ImageUrl) => p.image_url.is_some(),
        Some(MessagePartType::Document) => p.document.is_some(),
        _ => false,
    })
}

/// Deferred tool loads become `tool_reference` content (tool search).
fn tool_reference_result(msg: &Message, names: &[String]) -> Value {
    let content: Vec<Value> = names
        .iter()
        .map(|n| json!({"type": "tool_reference", "tool_name": n}))
        .collect();
    json!({"type": "tool_result", "tool_use_id": msg.tool_call_id, "is_error": msg.is_error, "content": content})
}

/// Go `deferredToolNamesByCallID`.
fn deferred_tool_names_by_call_id(tools: &[Tool]) -> HashMap<&str, Vec<String>> {
    let mut out: HashMap<&str, Vec<String>> = HashMap::new();
    for t in tools
        .iter()
        .filter(|t| t.deferred && !t.deferred_at_tool_call_id.is_empty())
    {
        out.entry(t.deferred_at_tool_call_id.as_str())
            .or_default()
            .push(t.name.clone());
    }
    out
}

impl Client {
    /// Go `convertToolResultBlock`: images and documents ride inside the
    /// tool_result.
    pub(crate) fn tool_result_block(&self, msg: &Message) -> Value {
        if !has_rich_tool_result(&msg.multi_content) {
            return json!({
                "type": "tool_result",
                "tool_use_id": msg.tool_call_id,
                "content": [text_block(tool_result_text(&msg.content))],
                "is_error": msg.is_error,
            });
        }
        let mut content = Vec::new();
        for part in &msg.multi_content {
            match part.kind {
                Some(MessagePartType::Text) if !part.text.trim().is_empty() => {
                    content.push(text_block(&part.text))
                }
                Some(MessagePartType::ImageUrl) => content.extend(tool_result_image(part)),
                Some(MessagePartType::Document) => {
                    if let Some(doc) = &part.document {
                        content.extend(self.convert_doc(doc));
                    }
                }
                _ => {}
            }
        }
        if content.is_empty() {
            content.push(text_block(tool_result_text(&msg.content)));
        }
        json!({"type": "tool_result", "tool_use_id": msg.tool_call_id, "content": content, "is_error": msg.is_error})
    }

    /// Go `convertUserMultiContent` / `convertBetaUserMultiContent`.
    pub(crate) fn user_multi_content(&self, parts: &[MessagePart], beta: bool) -> Vec<Value> {
        let mut blocks = Vec::with_capacity(parts.len());
        for part in parts {
            match part.kind {
                Some(MessagePartType::Text) => blocks.push(text_block(&part.text)),
                Some(MessagePartType::ImageUrl) => {
                    let Some(img) = &part.image_url else { continue };
                    if img.url.starts_with("data:") {
                        if let Some((data, mt)) = parse_image_data_url(&img.url) {
                            blocks.push(base64_image(data, mt));
                        }
                    } else if img.url.starts_with("http://") || img.url.starts_with("https://") {
                        blocks.push(
                            json!({"type": "image", "source": {"type": "url", "url": img.url}}),
                        );
                    }
                }
                Some(MessagePartType::File) => {
                    if let (Some(f), false) = (&part.file, beta) {
                        tracing::warn!(path = %f.path, "anthropic: dropping legacy file attachment; use document attachments instead");
                    }
                }
                Some(MessagePartType::Document) => {
                    if let Some(doc) = &part.document {
                        blocks.extend(self.convert_doc(doc));
                    }
                }
                None => {}
            }
        }
        blocks
    }

    /// Go `requiresRecordedThinking`: the active tool loop of a thinking request.
    pub(crate) fn requires_recorded_thinking(&self, i: usize, loop_start: usize) -> bool {
        i >= loop_start && self.request_thinks()
    }

    /// Go `flattenedThinking`.
    pub(crate) fn flattened_thinking(
        &self,
        i: usize,
        loop_start: usize,
        msg: &Message,
    ) -> Result<bool> {
        if !has_own_raw_content(msg, PROVIDER_STATE_NAME) {
            return Ok(!msg.thinking_signature.is_empty());
        }
        if !recorded_thinking(msg) {
            return Ok(false);
        }
        if self.requires_recorded_thinking(i, loop_start) {
            return Err(Error::Provider(format!(
                "{}: an assistant turn in the current tool loop changed after it was recorded and its thinking cannot be replayed; start a new user turn to continue",
                self.cfg.model_config.model
            )));
        }
        tracing::warn!(
            index = i,
            "Anthropic: omitting thinking that changed after it was recorded"
        );
        Ok(false)
    }

    fn assistant_blocks(
        &self,
        i: usize,
        loop_start: usize,
        msg: &Message,
        beta: bool,
    ) -> Result<Vec<Value>> {
        if let Some(blocks) = replay_content(msg, beta)? {
            return Ok(blocks);
        }
        if let Some(blocks) =
            recovered_params(msg, self.requires_recorded_thinking(i, loop_start), beta)
        {
            return Ok(blocks);
        }
        let mut blocks = Vec::new();
        if self.flattened_thinking(i, loop_start, msg)? {
            blocks.push(json!({"type": "thinking", "signature": msg.thinking_signature, "thinking": msg.reasoning_content}));
        }
        if !msg.content.is_empty() {
            blocks.push(text_block(&msg.content));
        }
        for tc in &msg.tool_calls {
            blocks.push(json!({
                "type": "tool_use",
                "id": tc.id,
                "name": tc.function.name,
                "input": tool_use_input(&tc.function.arguments),
            }));
        }
        Ok(blocks)
    }

    /// Go `convertMessagesWithDeferred` (`beta == false`) and
    /// `convertBetaMessagesWithDeferred` (`beta == true`).
    pub(crate) fn convert_messages(
        &self,
        messages: &[Message],
        tools: &[Tool],
        beta: bool,
    ) -> Result<Vec<Value>> {
        let deferred = deferred_tool_names_by_call_id(tools);
        let loop_start = active_tool_loop_start(messages);
        let mut out: Vec<Value> = Vec::new();
        // The standard path only keeps tool results that directly follow an
        // assistant tool_use, which the API requires; the Beta path keeps all.
        let mut pending_tool_use = false;
        let mut compaction_first = false;
        let mut i = 0;
        while i < messages.len() {
            let msg = &messages[i];
            // Go: only the Beta converter replays signed compaction blocks.
            if beta {
                if let Some(compact) = self.compaction_message(msg)? {
                    if !out.is_empty() {
                        return Err(Error::Provider(
                            "anthropic: signed compaction must precede conversation messages"
                                .into(),
                        ));
                    }
                    out.push(compact);
                    compaction_first = true;
                    i += 1;
                    continue;
                }
            }
            match msg.role {
                MessageRole::System => {}
                MessageRole::User => {
                    if !msg.multi_content.is_empty() {
                        let blocks = self.user_multi_content(&msg.multi_content, beta);
                        if !blocks.is_empty() {
                            out.push(message("user", blocks));
                        }
                    } else {
                        out.push(message("user", vec![text_block(&msg.content)]));
                    }
                }
                MessageRole::Assistant => {
                    let blocks = self.assistant_blocks(i, loop_start, msg, beta)?;
                    if !blocks.is_empty() {
                        out.push(message("assistant", blocks));
                    }
                    pending_tool_use = !msg.tool_calls.is_empty();
                }
                MessageRole::Tool => {
                    let mut blocks = Vec::new();
                    let mut j = i;
                    while j < messages.len() && messages[j].role == MessageRole::Tool {
                        let m = &messages[j];
                        blocks.push(match deferred.get(m.tool_call_id.as_str()) {
                            Some(names) if !names.is_empty() => tool_reference_result(m, names),
                            _ => self.tool_result_block(m),
                        });
                        j += 1;
                    }
                    if beta || pending_tool_use {
                        out.push(message("user", blocks));
                    }
                    pending_tool_use = false;
                    i = j;
                    continue;
                }
            }
            i += 1;
        }
        apply_message_cache_control(&mut out, message_cache_breakpoints(tools));
        if compaction_first {
            // Go sends the block as a `param.Override`, which has no cache
            // control to set: the breakpoint is spent without a mark.
            if let Some(block) = out[0]
                .pointer_mut("/content/0")
                .and_then(Value::as_object_mut)
            {
                block.remove("cache_control");
            }
        }
        Ok(out)
    }
}

fn contains_deferred_tool(tools: &[Tool]) -> bool {
    tools.iter().any(|t| t.deferred)
}

/// Go `orderToolsForDeferredLoading`: immediate tools first; when every
/// tool is deferred, none is.
fn order_tools_for_deferred_loading(tools: &[Tool]) -> (Vec<Tool>, usize) {
    let mut ordered: Vec<Tool> = tools.iter().filter(|t| !t.deferred).cloned().collect();
    let immediate = ordered.len();
    if immediate == 0 {
        let mut all = tools.to_vec();
        for t in &mut all {
            t.deferred = false;
        }
        let n = all.len();
        return (all, n);
    }
    ordered.extend(tools.iter().filter(|t| t.deferred).cloned());
    (ordered, immediate)
}

/// Go `ConvertParametersToSchema`: the SDK input schema keeps `type`,
/// `properties` (declaration order), `required` and the `$defs` /
/// `definitions` extras; every other top-level key (e.g.
/// `additionalProperties`) lands in the SDK type's `ExtraFields` and is
/// re-emitted on marshal, so carry those over too.
pub fn convert_parameters_to_schema(params: &Value) -> Result<Value> {
    let mut m = ruagent_core::schema::schema_to_map(params)?;
    ruagent_core::schema::ordered_schema_properties(&mut m);
    let mut schema = Map::new();
    schema.insert("type".into(), json!("object"));
    schema.insert(
        "properties".into(),
        m.get("properties").cloned().unwrap_or(Value::Null),
    );
    if let Some(Value::Array(req)) = m.get("required") {
        if !req.is_empty() {
            schema.insert("required".into(), Value::Array(req.clone()));
        }
    }
    for key in ["$defs", "definitions"] {
        if let Some(defs) = m.get(key) {
            schema.insert(key.into(), defs.clone());
        }
    }
    for (key, value) in m {
        if !matches!(
            key.as_str(),
            "type" | "properties" | "required" | "$defs" | "definitions"
        ) {
            schema.insert(key, value);
        }
    }
    Ok(Value::Object(schema))
}

/// Go `convertTools` / `convertBetaTools`: the last immediate tool carries the
/// cache breakpoint when deferred tools follow it.
pub fn convert_tools(tools: &[Tool]) -> Result<Vec<Value>> {
    let has_deferred = contains_deferred_tool(tools);
    let (ordered, immediate) = order_tools_for_deferred_loading(tools);
    let mut out = Vec::with_capacity(ordered.len());
    for (i, tool) in ordered.iter().enumerate() {
        let mut t = json!({
            "name": tool.name,
            "description": tool.description,
            "input_schema": convert_parameters_to_schema(&tool.parameters)?,
        });
        if tool.deferred {
            t["defer_loading"] = json!(true);
        }
        if has_deferred && i + 1 == immediate {
            t["cache_control"] = ephemeral();
        }
        out.push(t);
    }
    Ok(out)
}

/// Go `withoutDeferral`.
pub fn without_deferral(tools: &[Tool], undefer: impl Fn(&Tool) -> bool) -> Vec<Tool> {
    tools
        .iter()
        .map(|t| {
            let mut t = t.clone();
            if undefer(&t) {
                t.deferred = false;
                t.deferred_at_tool_call_id.clear();
            }
            t
        })
        .collect()
}

/// Go `errorToolResultIDs`.
pub fn error_tool_result_ids(messages: &[Message]) -> Vec<&str> {
    messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool && m.is_error && !m.tool_call_id.is_empty())
        .map(|m| m.tool_call_id.as_str())
        .collect()
}

#[cfg(test)]
mod tests;
