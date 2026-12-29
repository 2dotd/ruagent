//! Port of `anthropic/compaction.go`: provider-native conversation
//! compaction (`compact-2026-09-04`) and replay of the signed block.

use futures::StreamExt;
use ruagent_core::chat::{CompactionResult, Message, Usage, SUMMARY_MESSAGE_PREFIX};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use serde_json::{json, Map, Value};

use super::adapter::Accumulator;
use super::conversation_updates::{apply_conversation_updates, cache_preserving_updates_enabled};
use super::convert::{convert_tools, extract_system_blocks};
use super::thinking::apply_speed;
use super::wrap::{wrap_anthropic_error, ApiError};
use super::{Client, PROVIDER_STATE_NAME};
use crate::config::ProviderOpts;
use crate::provider::{oaistream, providerutil};

/// Go `nativeCompactionBeta`.
pub const BETA_NATIVE_COMPACTION: &str = "compact-2026-09-04";

/// Go `CompactConversation` output cap.
const COMPACTION_MAX_TOKENS: i64 = 16000;

/// Go `nativeCompactionEnabled`: whether this client may send compaction
/// blocks. Vertex rejects the option, so it sends the summary text instead.
pub fn native_compaction_enabled(opts: &ProviderOpts) -> bool {
    providerutil::get_provider_opt_bool(opts, "native_compaction").unwrap_or(false)
}

/// Go `Message.ReplayableCompaction`: the provider's signed block, unless
/// the summary message was rewritten since (an edit must not resurrect it).
pub fn replayable_compaction<'a>(msg: &'a Message, provider: &str) -> Option<&'a CompactionResult> {
    let c = msg.compaction.as_ref()?;
    if c.provider != provider || matches!(c.block, None | Some(Value::Null)) {
        return None;
    }
    let summary = format!("{SUMMARY_MESSAGE_PREFIX}{}", c.summary);
    if !msg.multi_content.is_empty() || msg.content != summary {
        return None;
    }
    Some(c)
}

/// A string field of the SDK `BetaCompactionBlock`: `null`/absent decode to
/// `""`, any other type fails the decode.
fn block_str(block: &Map<String, Value>, key: &str) -> Option<String> {
    match block.get(key) {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

fn int(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

impl Client {
    /// Go `hasNativeCompaction`.
    pub(crate) fn has_native_compaction(&self, messages: &[Message]) -> bool {
        native_compaction_enabled(&self.cfg.model_config.provider_opts)
            && messages
                .iter()
                .any(|m| replayable_compaction(m, PROVIDER_STATE_NAME).is_some())
    }

    /// Go `compactionMessage`: the signed block as a user message.
    pub(crate) fn compaction_message(&self, msg: &Message) -> Result<Option<Value>> {
        if !native_compaction_enabled(&self.cfg.model_config.provider_opts) {
            return Ok(None);
        }
        let Some(compact) = replayable_compaction(msg, PROVIDER_STATE_NAME) else {
            return Ok(None);
        };
        let raw = compact.block.clone().unwrap_or(Value::Null);
        // Go decodes raw bytes; a `Value` is always JSON, so only a shape
        // mismatch can make it invalid here.
        let fields = raw.as_object().and_then(|b| {
            Some((
                block_str(b, "type")?,
                block_str(b, "content")?,
                block_str(b, "signature")?,
            ))
        });
        let Some((kind, content, signature)) = fields else {
            return Err(Error::Provider(
                "anthropic: invalid compaction block: not a compaction block object".into(),
            ));
        };
        if kind != "compaction" || content.trim().is_empty() || signature.is_empty() {
            return Err(Error::Provider(
                "anthropic: compaction block requires content and signature".into(),
            ));
        }
        // The beta accepts either role; user also permits a summary-only prompt.
        Ok(Some(json!({"role": "user", "content": [raw]})))
    }

    /// Go `CompactConversation`: summarizes the whole conversation into a
    /// signed block. `None` means nothing was compacted (nothing to send, or
    /// the model returned an empty summary). The runtime persists the block
    /// before replacing history.
    pub async fn compact_conversation(
        &self,
        ctx: &Context,
        messages: &[Message],
        tools: &[Tool],
        instructions: &str,
    ) -> Result<Option<CompactionResult>> {
        let c = &self.cfg.model_config;
        if c.provider != "anthropic" {
            return Err(Error::Provider(
                "anthropic: native compaction requires the Claude API".into(),
            ));
        }
        let tools = self.tools_with_supported_deferral(tools, messages);
        let mut all_tools = convert_tools(&tools)?;
        if let Some(sel) = super::strict_tools::strict_tools_opt(&c.provider_opts) {
            sel.apply(&mut all_tools, None).map_err(Error::Provider)?;
        }
        let converted = self.convert_messages(messages, &tools, true)?;
        if converted.is_empty() {
            return Ok(None);
        }
        let mut compaction = json!({"type": "summarize"});
        if !instructions.trim().is_empty() {
            compaction["instructions"] = json!(instructions);
        }
        let max_tokens = self.adjust_max_tokens_for_thinking(COMPACTION_MAX_TOKENS)?;
        let mut body = Map::new();
        body.insert("model".into(), json!(c.model));
        body.insert("max_tokens".into(), json!(max_tokens));
        body.insert("messages".into(), Value::Array(converted));
        let system = extract_system_blocks(messages);
        if !system.is_empty() {
            body.insert("system".into(), Value::Array(system));
        }
        body.insert("tools".into(), Value::Array(all_tools));
        body.insert("compaction".into(), compaction);
        body.insert("stream".into(), json!(true));
        let mut betas = vec![BETA_NATIVE_COMPACTION.to_owned()];
        self.apply_thinking_config(&mut body, &mut betas, max_tokens, true);
        self.apply_thinking_binding(&mut body, &mut betas);
        apply_speed(&mut body, &mut betas, &c.provider_opts);
        let mut request_context = None;
        if cache_preserving_updates_enabled(&c.provider_opts) {
            request_context =
                apply_conversation_updates(&c.model, &mut body, &mut betas, messages, Vec::new())?
                    .compaction_context;
        }

        let req = self.post("v1/messages", &Value::Object(body), &betas, true)?;
        let url = req.url().to_string();
        let resp = match self.send(ctx, req).await? {
            Ok(resp) => resp,
            Err((err, retry_after)) => {
                return Err(wrap_anthropic_error(err, retry_after.as_deref()))
            }
        };
        let response = accumulate_compaction(oaistream::events_from_response(resp), &url).await?;
        if response.stop_reason != "compaction" {
            return Err(Error::Provider(format!(
                "anthropic: unexpected compaction stop reason {:?}",
                response.stop_reason
            )));
        }
        let [block] = response.content.as_slice() else {
            return Err(Error::Provider(
                "anthropic: expected one compaction block".into(),
            ));
        };
        if block.get("type").and_then(Value::as_str) != Some("compaction") {
            return Err(Error::Provider(
                "anthropic: expected one compaction block".into(),
            ));
        }
        let text = |k: &str| {
            block
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let summary = text("content");
        if summary.trim().is_empty() {
            return Ok(None);
        }
        if text("signature").is_empty() {
            return Err(Error::Provider(
                "anthropic: unsigned compaction block".into(),
            ));
        }
        let mut usage = Usage::default();
        let mut iterations = Vec::new();
        if self.cfg.track_usage_enabled() {
            // On-demand compaction bills iterations, not the zero top-level totals.
            let tier = response.usage.to_usage().service_tier;
            for it in &response.iterations {
                let u = Usage {
                    input_tokens: int(it, "input_tokens"),
                    output_tokens: int(it, "output_tokens"),
                    cache_write_tokens: int(it, "cache_creation_input_tokens"),
                    cached_input_tokens: int(it, "cache_read_input_tokens"),
                    service_tier: tier.clone(),
                    ..Default::default()
                };
                usage.add(Some(&u));
                iterations.push(u);
            }
        }
        Ok(Some(CompactionResult {
            summary,
            block: Some(block.clone()),
            request_context,
            provider: PROVIDER_STATE_NAME.into(),
            model: response.model,
            usage,
            iterations,
        }))
    }
}

/// The SDK's `Accumulate` loop over a compaction stream; it must reach
/// `message_stop`.
async fn accumulate_compaction(events: oaistream::EventStream, url: &str) -> Result<Accumulator> {
    let (response, complete) = accumulate_stream(events, url, "compaction").await?;
    if !complete {
        return Err(Error::Provider(
            "anthropic: incomplete compaction response".into(),
        ));
    }
    Ok(response)
}

/// Drains a Messages API stream into the accumulated message (SDK
/// `Accumulate`); the flag reports whether the last event was `message_stop`.
pub(crate) async fn accumulate_stream(
    mut events: oaistream::EventStream,
    url: &str,
    what: &str,
) -> Result<(Accumulator, bool)> {
    let mut response = Accumulator::default();
    let mut complete = false;
    while let Some(event) = events.next().await {
        let event = event?;
        let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
            if event.event == "ping" || event.data.is_empty() {
                continue;
            }
            return Err(Error::Provider(format!(
                "anthropic: accumulate {what}: invalid event data: {}",
                event.data
            )));
        };
        let kind = if event.event.is_empty() {
            value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        } else {
            event.event.clone()
        };
        if kind == "error" {
            let request_id = value
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let err = ApiError::new("POST", url, 200, request_id, &event.data);
            return Err(wrap_anthropic_error(err, None));
        }
        response
            .accumulate(&kind, &value)
            .map_err(|e| Error::Provider(format!("anthropic: accumulate {what}: {e}")))?;
        complete = kind == "message_stop";
    }
    Ok((response, complete))
}

#[cfg(test)]
mod tests;
