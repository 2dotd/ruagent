//! Port of `pkg/model/provider/bedrock/convert.go`: Converse message and
//! tool conversion.
//!
//! Handles Bedrock's Converse API constraints: tool results must immediately
//! follow the assistant message with tool_use, and multiple consecutive tool
//! results are grouped into a single user message.

use ruagent_core::chat::{
    active_tool_loop_start, has_own_raw_content, Message, MessagePartType, MessageRole,
};
use ruagent_core::tools::Tool;
use serde_json::{json, Map, Value};

use ruagent_platform::modelinfo::CapsOverride;
use ruagent_platform::modelsdev::{Id, Store};

use super::attachments::convert_document;
use super::native_blocks::{recorded_reasoning, recovered_native_blocks, replay_native_blocks};
use super::types::{
    ContentBlock, ConversationRole, ConverseMessage, ImageFormat, SystemBlock, ToolResultBlock,
    ToolResultContentBlock,
};

/// Go `convertMessages`. `thinks` makes the API require the recorded
/// reasoning of the active tool loop.
pub fn convert_messages(
    messages: &[Message],
    id: &Id,
    store: Option<&Store>,
    override_caps: Option<&CapsOverride>,
    enable_caching: bool,
    thinks: bool,
) -> (Vec<ConverseMessage>, Vec<SystemBlock>) {
    let mut bedrock_messages: Vec<ConverseMessage> = Vec::new();
    let mut system_blocks: Vec<SystemBlock> = Vec::new();
    let loop_start = active_tool_loop_start(messages);

    let mut i = 0;
    while i < messages.len() {
        let msg = &messages[i];

        match msg.role {
            MessageRole::System => {
                // Extract system messages into separate system blocks.
                if !msg.multi_content.is_empty() {
                    for part in &msg.multi_content {
                        if part.kind == Some(MessagePartType::Text) {
                            system_blocks.push(SystemBlock::Text(part.text.clone()));
                        }
                    }
                } else {
                    system_blocks.push(SystemBlock::Text(msg.content.clone()));
                }
            }

            MessageRole::User => {
                let content_blocks = convert_user_content(msg, id, store, override_caps);
                if !content_blocks.is_empty() {
                    bedrock_messages.push(ConverseMessage {
                        role: ConversationRole::User,
                        content: content_blocks,
                    });
                }
            }

            MessageRole::Assistant => {
                let content_blocks = convert_assistant_content(msg, thinks && i >= loop_start);
                if !content_blocks.is_empty() {
                    bedrock_messages.push(ConverseMessage {
                        role: ConversationRole::Assistant,
                        content: content_blocks,
                    });
                }
            }

            MessageRole::Tool => {
                // Group consecutive tool results into a single user message:
                // tool results must immediately follow the assistant message
                // with tool_use blocks.
                let mut tool_result_blocks = Vec::new();
                let mut j = i;
                while j < messages.len() && messages[j].role == MessageRole::Tool {
                    if !messages[j].tool_call_id.is_empty() {
                        tool_result_blocks.push(ContentBlock::ToolResult(ToolResultBlock {
                            tool_use_id: messages[j].tool_call_id.clone(),
                            content: convert_tool_result_content(
                                &messages[j],
                                id,
                                store,
                                override_caps,
                            ),
                        }));
                    }
                    j += 1;
                }
                if !tool_result_blocks.is_empty() {
                    bedrock_messages.push(ConverseMessage {
                        role: ConversationRole::User,
                        content: tool_result_blocks,
                    });
                }
                // Skip the messages we already processed.
                i = j - 1;
            }
        }
        i += 1;
    }

    // Cache points after system and on the last 2 messages optimize multi-turn
    // conversations: the stable prefix (system + tools + older context) gets
    // cached while recent messages change.
    if enable_caching {
        if !system_blocks.is_empty() {
            system_blocks.push(SystemBlock::CachePoint);
        }
        apply_cache_points_to_messages(&mut bedrock_messages);
    }

    (bedrock_messages, system_blocks)
}

/// Go `applyCachePointsToMessages`: cache points on the last 2 messages (or
/// all if fewer exist), skipping empty ones.
fn apply_cache_points_to_messages(messages: &mut [ConverseMessage]) {
    let start = messages.len().saturating_sub(2);
    for msg in messages.iter_mut().skip(start) {
        if msg.content.is_empty() {
            continue;
        }
        msg.content.push(ContentBlock::CachePoint);
    }
}

/// Go `convertUserContent`.
fn convert_user_content(
    msg: &Message,
    id: &Id,
    store: Option<&Store>,
    override_caps: Option<&CapsOverride>,
) -> Vec<ContentBlock> {
    let mut blocks: Vec<ContentBlock> = Vec::new();

    if !msg.multi_content.is_empty() {
        for part in &msg.multi_content {
            match part.kind {
                Some(MessagePartType::Text) => {
                    blocks.push(ContentBlock::Text(part.text.clone()));
                }
                // Note: superseded by MessagePartTypeDocument.
                Some(MessagePartType::ImageUrl) => {
                    if let Some(image_url) = &part.image_url {
                        if let Some(image_block) = convert_image_url(image_url) {
                            blocks.push(image_block);
                        }
                    }
                }
                Some(MessagePartType::Document) => {
                    if let Some(doc) = &part.document {
                        match convert_document(doc, id, store, override_caps) {
                            Ok(doc_blocks) => blocks.extend(doc_blocks),
                            Err(err) => {
                                tracing::warn!(
                                    error = %err,
                                    doc = %doc.name,
                                    "failed to convert document attachment"
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    } else {
        blocks.push(ContentBlock::Text(msg.content.clone()));
    }

    blocks
}

/// Go `convertToolResultContent`.
fn convert_tool_result_content(
    msg: &Message,
    id: &Id,
    store: Option<&Store>,
    override_caps: Option<&CapsOverride>,
) -> Vec<ToolResultContentBlock> {
    if msg.multi_content.is_empty() {
        return vec![ToolResultContentBlock::Text(msg.content.clone())];
    }

    let mut blocks: Vec<ToolResultContentBlock> = Vec::new();
    for part in &msg.multi_content {
        match part.kind {
            Some(MessagePartType::Text) => {
                blocks.push(ToolResultContentBlock::Text(part.text.clone()));
            }
            Some(MessagePartType::ImageUrl) => {
                if let Some(image_url) = &part.image_url {
                    if let Some(ContentBlock::Image { format, bytes }) =
                        convert_image_url(image_url)
                    {
                        blocks.push(ToolResultContentBlock::Image { format, bytes });
                    }
                }
            }
            Some(MessagePartType::Document) => {
                let Some(doc) = &part.document else { continue };
                match convert_document(doc, id, store, override_caps) {
                    Ok(doc_blocks) => {
                        blocks.extend(content_blocks_to_tool_result_blocks(&doc_blocks));
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            doc = %doc.name,
                            "failed to convert tool result document attachment"
                        );
                    }
                }
            }
            _ => {}
        }
    }
    if blocks.is_empty() {
        blocks.push(ToolResultContentBlock::Text(msg.content.clone()));
    }
    blocks
}

/// Go `contentBlocksToToolResultBlocks`: only text/image/document survive;
/// other block kinds are dropped.
fn content_blocks_to_tool_result_blocks(blocks: &[ContentBlock]) -> Vec<ToolResultContentBlock> {
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            ContentBlock::Text(t) => out.push(ToolResultContentBlock::Text(t.clone())),
            ContentBlock::Image { format, bytes } => out.push(ToolResultContentBlock::Image {
                format: *format,
                bytes: bytes.clone(),
            }),
            ContentBlock::Document {
                name,
                format,
                bytes,
            } => out.push(ToolResultContentBlock::Document {
                name: name.clone(),
                format: *format,
                bytes: bytes.clone(),
            }),
            _ => {}
        }
    }
    out
}

/// Go `convertImageURL`: only `data:` URLs convert; anything else (or an
/// undecodable payload) is dropped.
pub(crate) fn convert_image_url(
    image_url: &ruagent_core::chat::MessageImageUrl,
) -> Option<ContentBlock> {
    let url = &image_url.url;
    if !url.starts_with("data:") {
        return None;
    }
    let (media, data) = url.split_once(',')?;

    // Go: base64.StdEncoding.DecodeString — strict standard alphabet.
    let image_data =
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).ok()?;

    let format = if media.contains("image/jpeg") {
        ImageFormat::Jpeg
    } else if media.contains("image/png") {
        ImageFormat::Png
    } else if media.contains("image/gif") {
        ImageFormat::Gif
    } else if media.contains("image/webp") {
        ImageFormat::Webp
    } else {
        ImageFormat::Jpeg
    };

    Some(ContentBlock::Image {
        format,
        bytes: image_data,
    })
}

/// Go `convertAssistantContent`. `keep_reasoning` replays recorded reasoning
/// even when the flattened copy changed; see [`recovered_native_blocks`].
pub fn convert_assistant_content(msg: &Message, keep_reasoning: bool) -> Vec<ContentBlock> {
    if let Some(blocks) = replay_native_blocks(msg) {
        return blocks;
    }

    let mut blocks: Vec<ContentBlock> = Vec::new();

    // Flattened fallback (order: thinking, text, tool_use). A signature
    // without text is signed thinking whose display was omitted, not redacted
    // content. A turn whose reasoning changed since it was recorded loses it.
    if let Some(recovered) = recovered_native_blocks(msg, keep_reasoning) {
        return recovered;
    }
    let recorded = has_own_raw_content(msg, super::PROVIDER_STATE_NAME);
    if recorded && recorded_reasoning(msg) {
        tracing::warn!("Bedrock: omitting thinking that changed after it was recorded");
    }
    if !msg.thinking_signature.is_empty() && !recorded {
        blocks.push(ContentBlock::ReasoningText {
            text: msg.reasoning_content.clone(),
            signature: msg.thinking_signature.clone(),
        });
    }

    // Add text content if present.
    if !msg.content.is_empty() {
        blocks.push(ContentBlock::Text(msg.content.clone()));
    }

    // Add tool use blocks for tool calls.
    for tc in &msg.tool_calls {
        // Go: json.Unmarshal into map; invalid or non-object input becomes {}.
        let input = if tc.function.arguments.is_empty() {
            Value::Object(Map::new())
        } else {
            serde_json::from_str::<Value>(&tc.function.arguments)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| Value::Object(Map::new()))
        };

        blocks.push(ContentBlock::ToolUse {
            id: tc.id.clone(),
            name: tc.function.name.clone(),
            input,
        });
    }

    blocks
}

/// Go `convertToolConfig`: `None` when there are no tools.
pub fn convert_tool_config(request_tools: &[Tool], enable_caching: bool) -> Option<Value> {
    if request_tools.is_empty() {
        return None;
    }

    let mut tool_specs: Vec<Value> = Vec::with_capacity(request_tools.len() + 1);
    for tool in request_tools {
        tool_specs.push(json!({
            "toolSpec": {
                "name": tool.name,
                "description": tool.description,
                "inputSchema": {"json": convert_tool_schema(&tool.parameters)},
            },
        }));
    }

    // Cache point after tools: tool definitions remain stable across turns.
    if enable_caching {
        tool_specs.push(json!({"cachePoint": {"type": "default"}}));
    }

    Some(json!({
        "tools": tool_specs,
        "toolChoice": {"auto": {}},
    }))
}

/// Go `convertToolSchema`. Deviation: Go wraps the schema in `orderedToolSchema`
/// so Smithy's encoder honours declaration order; serde_json here runs with
/// `preserve_order`, so [`ordered_schema_properties`] alone suffices.
fn convert_tool_schema(params: &Value) -> Value {
    let mut schema = match ruagent_core::schema::schema_to_map(params) {
        Ok(m) => Value::Object(m),
        Err(err) => {
            tracing::debug!(error = %err, "Bedrock tool schema conversion failed, using empty schema");
            json!({"type": "object", "properties": {}})
        }
    };
    if let Some(m) = schema.as_object_mut() {
        ruagent_core::schema::ordered_schema_properties(m);
    }
    schema
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::schema::SCHEMA_PROPERTY_ORDER;

    // Go TestToolSchemaPreservesDeclarationOrder. Deviation: Go builds the
    // input with `tools.MustSchemaFor[args]()` reflection; Rust has no
    // reflection, so the equivalent schema for
    // `args{Zulu string; Alpha []child{Zulu string; Alpha string}}` is
    // hand-written in declaration order (same precedent as
    // anthropic/convert/tests.rs).
    #[test]
    fn tool_schema_preserves_declaration_order() {
        let params = json!({
            "type": "object",
            "properties": {
                "zulu": {"type": "string"},
                "alpha": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {"zulu": {"type": "string"}, "alpha": {"type": "string"}},
                        "required": ["alpha"]
                    }
                }
            },
            "required": ["alpha"]
        });
        let schema = convert_tool_schema(&params);
        let text = serde_json::to_string(&schema).unwrap();
        assert!(!text.contains(SCHEMA_PROPERTY_ORDER));
        assert!(text.contains("\"properties\":{\"zulu\":"), "{text}");

        let keys: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["zulu", "alpha"]);
        let child: Vec<&String> = schema["properties"]["alpha"]["items"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(child, ["zulu", "alpha"], "nested order kept too");
    }

    // Go-peer inputs carry the order side key; the port applies it and
    // strips it (schema.rs: honoured on input, stripped on output).
    #[test]
    fn tool_schema_applies_and_strips_order_side_key() {
        let mut params = json!({
            "type": "object",
            "properties": {
                "alpha": {"type": "string"},
                "zulu": {"type": "string"}
            }
        });
        params[SCHEMA_PROPERTY_ORDER] = json!(["zulu", "alpha"]);
        let schema = convert_tool_schema(&params);
        let text = serde_json::to_string(&schema).unwrap();
        assert!(!text.contains(SCHEMA_PROPERTY_ORDER));
        let keys: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["zulu", "alpha"]);
    }
}
