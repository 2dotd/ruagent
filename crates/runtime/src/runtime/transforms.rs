//! Port of docker-agent `pkg/runtime/transforms.go`,
//! `strip_modalities.go` and `strip_generated_media.go`: the in-process
//! `before_llm_call` message-transform chain applied to every model attempt.
//!
//! Deviations:
//! - Go hands transforms a `*hooks.Input`; Rust transforms get
//!   [`TransformInput`], the fields Go sets for this event (session, agent,
//!   model, resolved capabilities, compaction flag, cwd).
//! - Capabilities come from the models.dev store the runtime was given
//!   ([`super::local::LocalRuntimeBuilder::with_models_dev_store`]), else the
//!   embedded snapshot (Go's store falls back to the same snapshot). Go's
//!   per-model `capabilities:` config override and the `dmr` provider-opts
//!   fallback read `provider.BaseConfig()`, which the core `Provider` trait
//!   does not expose; those models resolve through the catalog and the
//!   Anthropic/Claude fallback only.
//! - The harness path and provider-native compaction (`prepareMessagesForCompaction`)
//!   are not ported, so `compaction` is always false today.

use std::sync::{Arc, OnceLock};

use ruagent_core::chat::{Message, MessagePart, MessagePartType, MessageRole};
use ruagent_core::provider::ModelId;
use ruagent_core::{Context, Result};
use ruagent_platform::modelinfo::{self, ModelCapabilities};
use ruagent_platform::modelsdev;

use super::artifacts::{
    FALLBACK_DISPLAY_NAME, FALLBACK_MIME_TYPE, MAX_WARNING_BYTES, sanitize_mime_type,
};

/// Go `BuiltinStripGeneratedMedia`.
pub const BUILTIN_STRIP_GENERATED_MEDIA: &str = "strip_generated_media";
/// Go `BuiltinStripUnsupportedModalities`.
pub const BUILTIN_STRIP_UNSUPPORTED_MODALITIES: &str = "strip_unsupported_modalities";

const GENERATED_MEDIA_PLACEHOLDER_PREFIX: &str = "[Generated media omitted from history";

/// What a transform learns about the call (Go `hooks.Input` for
/// `before_llm_call` transforms).
#[derive(Debug, Clone, Default)]
pub struct TransformInput {
    pub session_id: String,
    pub agent_name: String,
    /// The model this attempt calls (primary or fallback).
    pub model_id: String,
    /// `None` when the caller had nothing to resolve against; capability-gated
    /// transforms then leave the messages alone.
    pub model_capabilities: Option<ModelCapabilities>,
    pub compaction: bool,
    pub cwd: String,
}

/// Go `MessageTransform`: rewrites the outgoing messages. An error is logged
/// and the chain continues with the previous messages.
pub type MessageTransform =
    Arc<dyn Fn(&Context, &TransformInput, Vec<Message>) -> Result<Vec<Message>> + Send + Sync>;

/// Go `registeredTransform`.
#[derive(Clone)]
pub struct RegisteredTransform {
    pub name: String,
    pub transform: MessageTransform,
}

/// The runtime's transform chain plus what it needs to resolve capabilities
/// (Go `LocalRuntime.transforms` + `modelsStore` + `workingDir`).
pub struct MessagePreparer {
    transforms: Vec<RegisteredTransform>,
    models: Option<Arc<modelsdev::Store>>,
    working_dir: String,
}

impl MessagePreparer {
    /// The builtins run first (generated media before the modality strip,
    /// Go runtime.go:823), then embedder transforms in registration order.
    pub fn new(
        extra: Vec<RegisteredTransform>,
        models: Option<Arc<modelsdev::Store>>,
        working_dir: String,
    ) -> Self {
        let mut transforms = vec![
            RegisteredTransform {
                name: BUILTIN_STRIP_GENERATED_MEDIA.into(),
                transform: Arc::new(|ctx, input, msgs| Ok(strip_generated_media(ctx, input, msgs))),
            },
            RegisteredTransform {
                name: BUILTIN_STRIP_UNSUPPORTED_MODALITIES.into(),
                transform: Arc::new(|ctx, input, msgs| {
                    Ok(strip_unsupported_modalities(ctx, input, msgs))
                }),
            },
        ];
        transforms.extend(extra);
        Self {
            transforms,
            models,
            working_dir,
        }
    }

    fn store(&self) -> &modelsdev::Store {
        static SNAPSHOT: OnceLock<modelsdev::Store> = OnceLock::new();
        match &self.models {
            Some(s) => s,
            None => SNAPSHOT.get_or_init(|| modelsdev::embedded::snapshot().to_store()),
        }
    }

    /// Go `prepareMessagesForModel`: resolve the model's attachment
    /// capabilities, then run the chain.
    pub fn prepare_for_model(
        &self,
        ctx: &Context,
        session_id: &str,
        agent_name: &str,
        model: &ModelId,
        msgs: &[Message],
    ) -> Vec<Message> {
        let caps = self.resolve_caps(model);
        self.apply(
            ctx,
            session_id,
            agent_name,
            &model.to_string(),
            Some(caps),
            false,
            msgs.to_vec(),
        )
    }

    /// Go's catalog → alias → provider-fallback resolution in
    /// `prepareMessages`.
    fn resolve_caps(&self, model: &ModelId) -> ModelCapabilities {
        let store = self.store();
        if let Ok(m) = store.get_model(model) {
            return modelinfo::resolve_caps_from_model(Some(&m), None);
        }
        if let Some(aliased) = modelinfo::aliased_catalog_caps(Some(store), model) {
            return aliased;
        }
        provider_fallback_caps(model)
    }

    /// Go `applyBeforeLLMCallTransforms`. The tool-result size bound always
    /// runs last, transforms or not.
    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &self,
        ctx: &Context,
        session_id: &str,
        agent_name: &str,
        model_id: &str,
        caps: Option<ModelCapabilities>,
        compaction: bool,
        mut msgs: Vec<Message>,
    ) -> Vec<Message> {
        let input = TransformInput {
            session_id: session_id.into(),
            agent_name: agent_name.into(),
            model_id: model_id.into(),
            model_capabilities: caps,
            compaction,
            cwd: self.working_dir.clone(),
        };
        for t in &self.transforms {
            match (t.transform)(ctx, &input, msgs.clone()) {
                Ok(out) => msgs = out,
                Err(e) => {
                    tracing::warn!(transform = %t.name, agent = agent_name, error = %e, "Message transform failed; continuing with previous messages");
                }
            }
        }
        bound_tool_messages(msgs)
    }
}

/// Go `builtins.BoundToolMessages`.
pub fn bound_tool_messages(msgs: Vec<Message>) -> Vec<Message> {
    ruagent_hooks::builtins::bound_tool_messages(&msgs).unwrap_or(msgs)
}

/// Go `providerFallbackCaps` without the `dmr` provider-opts branch (see the
/// module docs).
fn provider_fallback_caps(id: &ModelId) -> ModelCapabilities {
    if id.provider == "anthropic" || modelinfo::is_claude(id) {
        return modelinfo::caps_with(true, true, false, false);
    }
    ModelCapabilities::default()
}

/// Go `isGeneratedMediaPart`: a runtime-materialized, model-generated
/// artifact.
fn is_generated_media_part(part: &MessagePart) -> bool {
    part.kind == Some(MessagePartType::Document)
        && part
            .document
            .as_ref()
            .is_some_and(|d| !d.source.artifact_path.is_empty())
}

/// Go `stripGeneratedMediaTransform`: replaces generated artifacts in
/// assistant history with text placeholders; the media itself is never
/// re-sent to a model.
pub fn strip_generated_media(
    _ctx: &Context,
    _input: &TransformInput,
    msgs: Vec<Message>,
) -> Vec<Message> {
    msgs.into_iter()
        .map(|mut msg| {
            if msg.role != MessageRole::Assistant || msg.multi_content.is_empty() {
                return msg;
            }
            let (stripped, mut kept): (Vec<_>, Vec<_>) = std::mem::take(&mut msg.multi_content)
                .into_iter()
                .partition(is_generated_media_part);
            if stripped.is_empty() {
                msg.multi_content = kept;
                return msg;
            }
            let texts = generated_media_placeholder_texts(&stripped);
            kept.extend(texts.iter().map(|t| MessagePart {
                kind: Some(MessagePartType::Text),
                text: t.clone(),
                image_url: None,
                file: None,
                document: None,
            }));
            msg.multi_content = kept;
            msg.content = merge_with_placeholder(&msg.content, &texts);
            msg
        })
        .collect()
}

/// Go `generatedMediaPlaceholderTexts`.
fn generated_media_placeholder_texts(stripped: &[MessagePart]) -> Vec<String> {
    let total = stripped.len();
    stripped
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let mut name = FALLBACK_DISPLAY_NAME.to_string();
            let mut mime = FALLBACK_MIME_TYPE.to_string();
            if let Some(d) = &part.document {
                let safe = ruagent_core::chat::sanitize_display_name(&d.name);
                if !safe.is_empty() {
                    name = safe;
                }
                mime = sanitize_mime_type(&d.mime_type);
            }
            let text = format!(
                "{GENERATED_MEDIA_PLACEHOLDER_PREFIX} {}/{total}: {name} ({mime})]",
                i + 1
            );
            ruagent_core::chat::truncate_utf8_bytes(&text, MAX_WARNING_BYTES).to_string()
        })
        .collect()
}

/// Go `mergeWithPlaceholder`.
fn merge_with_placeholder(original: &str, texts: &[String]) -> String {
    let joined = texts.join("\n");
    let trimmed = original.trim();
    if trimmed.is_empty() {
        joined
    } else {
        format!("{trimmed}\n{joined}")
    }
}

/// Go `stripUnsupportedModalitiesTransform`: drops image, audio and video
/// parts the attempt's model cannot take. Unknown capabilities pass through.
pub fn strip_unsupported_modalities(
    _ctx: &Context,
    input: &TransformInput,
    msgs: Vec<Message>,
) -> Vec<Message> {
    let Some(mc) = input.model_capabilities else {
        tracing::debug!(
            "strip_unsupported_modalities: skipping, no resolved capabilities on input"
        );
        return msgs;
    };
    if mc.supports_image() && mc.supports_audio() && mc.supports_video() {
        return msgs;
    }
    strip_unsupported_media_content(msgs, &mc)
}

/// Go `stripUnsupportedMediaContent`: drops media parts `mc` cannot take,
/// keeping generated artifacts for `strip_generated_media`.
fn strip_unsupported_media_content(msgs: Vec<Message>, mc: &ModelCapabilities) -> Vec<Message> {
    msgs.into_iter()
        .map(|mut msg| {
            if msg.multi_content.is_empty() {
                return msg;
            }
            let before = msg.multi_content.len();
            msg.multi_content.retain(|part| {
                // Generated artifacts are strip_generated_media's to replace,
                // independent of chain order.
                if is_generated_media_part(part) {
                    return true;
                }
                match part_media_kind(part) {
                    Some(kind) if !supports_media_kind(mc, kind) => {
                        tracing::debug!(kind, role = ?msg.role, "strip_unsupported_modalities: stripped media part");
                        false
                    }
                    _ => true,
                }
            });
            if msg.multi_content.len() != before {
                tracing::debug!(role = ?msg.role, original_parts = before, remaining_parts = msg.multi_content.len(), "Stripped media content from message");
            }
            msg
        })
        .collect()
}

/// Go `partMediaKind`: image/audio/video, or `None` for text, PDFs and other
/// binaries (PDF gating stays at provider conversion).
fn part_media_kind(part: &MessagePart) -> Option<&'static str> {
    match part.kind {
        Some(MessagePartType::ImageUrl) => Some("image"),
        Some(MessagePartType::File) => part
            .file
            .as_ref()
            .and_then(|f| mime_media_kind(&f.mime_type)),
        Some(MessagePartType::Document) => part.document.as_ref().and_then(|d| {
            if d.source.inline_data.is_empty() && !d.source.inline_text.is_empty() {
                return None;
            }
            mime_media_kind(&d.mime_type)
        }),
        _ => None,
    }
}

/// Go `mimeMediaKind`.
fn mime_media_kind(mime: &str) -> Option<&'static str> {
    let mt = mime.to_lowercase();
    if mt.starts_with("image/") {
        Some("image")
    } else if mt.starts_with("audio/") {
        Some("audio")
    } else if mt.starts_with("video/") {
        Some("video")
    } else {
        None
    }
}

/// Go `supportsMediaKind`.
fn supports_media_kind(mc: &ModelCapabilities, kind: &str) -> bool {
    match kind {
        "image" => mc.supports_image(),
        "audio" => mc.supports_audio(),
        "video" => mc.supports_video(),
        _ => true,
    }
}

#[cfg(test)]
#[path = "transforms_tests.rs"]
mod transforms_tests;
