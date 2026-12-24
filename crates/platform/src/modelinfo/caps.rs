//! Port of the attachment-capability half of `pkg/modelinfo/modelinfo.go`
//! (`ModelCapabilities`, `CapsWith`, `ResolveCaps`, `LoadCaps`, …) and
//! `catalog_caps.go`.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::modelsdev::{id_string, new_id, Id, Model, Store};

/// MIME families a model accepts as document attachments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModelCapabilities {
    supports_image: bool,
    supports_pdf: bool,
    supports_audio: bool,
    supports_video: bool,
}

impl ModelCapabilities {
    pub fn supports_image(&self) -> bool {
        self.supports_image
    }
    pub fn supports_pdf(&self) -> bool {
        self.supports_pdf
    }
    pub fn supports_audio(&self) -> bool {
        self.supports_audio
    }
    pub fn supports_video(&self) -> bool {
        self.supports_video
    }

    /// Only image/*, application/pdf, audio/*, video/* (gated) and text/* (always) are recognised.
    pub fn supports(&self, mime_type: &str) -> bool {
        let mt = mime_type.to_lowercase();
        if mt.starts_with("image/") {
            self.supports_image
        } else if mt == "application/pdf" {
            self.supports_pdf
        } else if mt.starts_with("audio/") {
            self.supports_audio
        } else if mt.starts_with("video/") {
            self.supports_video
        } else {
            mt.starts_with("text/")
        }
    }
}

/// Go `CapsWith(image, pdf, audio, video)`; Go's variadic tail is explicit here.
pub fn caps_with(image: bool, pdf: bool, audio: bool, video: bool) -> ModelCapabilities {
    ModelCapabilities {
        supports_image: image,
        supports_pdf: pdf,
        supports_audio: audio,
        supports_video: video,
    }
}

/// User-declared capabilities that win over models.dev.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CapsOverride {
    pub image: bool,
    pub pdf: bool,
    pub audio: bool,
    pub video: bool,
}

fn caps_from_modalities(input: &[String]) -> ModelCapabilities {
    let mut mc = ModelCapabilities::default();
    for m in input {
        match m.to_lowercase().as_str() {
            "image" => mc.supports_image = true,
            "pdf" => mc.supports_pdf = true,
            "audio" => mc.supports_audio = true,
            "video" => mc.supports_video = true,
            _ => {}
        }
    }
    mc
}

pub fn resolve_caps(
    store: Option<&Store>,
    id: &Id,
    over: Option<&CapsOverride>,
) -> ModelCapabilities {
    match over {
        Some(o) => caps_with(o.image, o.pdf, o.audio, o.video),
        None => load_caps(store, id),
    }
}

pub fn resolve_caps_from_model(
    model: Option<&Model>,
    over: Option<&CapsOverride>,
) -> ModelCapabilities {
    match (over, model) {
        (Some(o), _) => caps_with(o.image, o.pdf, o.audio, o.video),
        (None, Some(m)) => caps_from_modalities(&m.modalities.input),
        (None, None) => ModelCapabilities::default(),
    }
}

/// Warns once per model id so a miss doesn't spam every turn.
fn warn_caps_lookup_miss(id: &Id, cause: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let key = id_string(id);
    if !SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone())
    {
        return;
    }
    tracing::warn!(
        model = %key,
        cause,
        "modelinfo: model not found in models.dev; assuming text-only, so image and PDF attachments will be dropped. \
         If this model does accept attachments, declare them in the agent config \
         (models.<name>.capabilities: {{image: true, pdf: true}}) to override capability detection."
    );
}

/// Go `LoadCaps`. The Rust store is in-memory, so Go's 10s lookup timeout has nothing to bound.
pub fn load_caps(store: Option<&Store>, id: &Id) -> ModelCapabilities {
    let Some(store) = store else {
        return ModelCapabilities::default();
    };
    match store.get_model(id) {
        Ok(m) => caps_from_modalities(&m.modalities.input),
        Err(err) => aliased_catalog_caps(Some(store), id).unwrap_or_else(|| {
            warn_caps_lookup_miss(id, &err);
            ModelCapabilities::default()
        }),
    }
}

/// `chatgpt/*` reuses the `openai/*` entry but only for images: the Codex backend rejects PDFs.
pub fn aliased_catalog_caps(store: Option<&Store>, id: &Id) -> Option<ModelCapabilities> {
    let store = store?;
    if id.provider != "chatgpt" || id.model.is_empty() {
        return None;
    }
    let m = store.get_model(&new_id("openai", &id.model)).ok()?;
    Some(caps_with(
        caps_from_modalities(&m.modalities.input).supports_image,
        false,
        false,
        false,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallSupport {
    Unknown,
    Unsupported,
    Supported,
}

pub fn resolve_tool_call_support(store: Option<&Store>, id: &Id) -> ToolCallSupport {
    let Some(store) = store else {
        return ToolCallSupport::Unknown;
    };
    match store.get_model(id) {
        Ok(m) if m.tool_call => ToolCallSupport::Supported,
        Ok(_) => ToolCallSupport::Unsupported,
        Err(e) => {
            warn_caps_lookup_miss(id, &e);
            ToolCallSupport::Unknown
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningSupport {
    Unknown,
    Unsupported,
    Supported,
}

pub fn resolve_reasoning_support(store: Option<&Store>, id: &Id) -> ReasoningSupport {
    let Some(store) = store else {
        return ReasoningSupport::Unknown;
    };
    match store.get_model(id) {
        Ok(m) if m.reasoning => ReasoningSupport::Supported,
        Ok(_) => ReasoningSupport::Unsupported,
        Err(e) => {
            warn_caps_lookup_miss(id, &e);
            ReasoningSupport::Unknown
        }
    }
}

/// Unknown models fall back to a name heuristic: image/tts/live variants don't think.
pub fn resolve_gemini_thinking_support(store: Option<&Store>, id: &Id, model_id: &str) -> bool {
    match resolve_reasoning_support(store, id) {
        ReasoningSupport::Unsupported => false,
        ReasoningSupport::Supported => true,
        ReasoningSupport::Unknown => {
            let m = model_id.to_lowercase();
            !m.contains("-image") && !m.contains("-tts") && !m.contains("-live")
        }
    }
}

pub fn resolve_output_image(store: Option<&Store>, id: &Id, over: Option<bool>) -> bool {
    if let Some(v) = over {
        return v;
    }
    let Some(store) = store else { return false };
    match store.get_model(id) {
        Ok(m) => m
            .modalities
            .output
            .iter()
            .any(|o| o.eq_ignore_ascii_case("image")),
        Err(e) => {
            warn_caps_lookup_miss(id, &e);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modelsdev::Modalities;

    fn model(input: &[&str], output: &[&str]) -> Model {
        Model {
            modalities: Modalities {
                input: input.iter().map(|s| s.to_string()).collect(),
                output: output.iter().map(|s| s.to_string()).collect(),
            },
            ..Default::default()
        }
    }

    #[test]
    fn supports_by_mime_family() {
        let c = caps_with(true, false, true, false);
        for (mime, want) in [
            ("image/png", true),
            ("IMAGE/JPEG", true),
            ("application/pdf", false),
            ("audio/wav", true),
            ("video/mp4", false),
            ("text/plain", true),
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                false,
            ),
        ] {
            assert_eq!(c.supports(mime), want, "{mime}");
        }
        assert!(ModelCapabilities::default().supports("text/markdown"));
    }

    #[test]
    fn load_caps_from_store_and_overrides() {
        let store = Store::new().with_model(
            new_id("openai", "gpt-5"),
            model(&["text", "Image", "pdf"], &["text"]),
        );
        let c = load_caps(Some(&store), &new_id("openai", "gpt-5"));
        assert!(c.supports_image() && c.supports_pdf() && !c.supports_audio());
        assert_eq!(
            load_caps(None, &new_id("openai", "gpt-5")),
            ModelCapabilities::default()
        );
        assert_eq!(
            load_caps(Some(&store), &new_id("openai", "unknown")),
            ModelCapabilities::default()
        );
        let over = CapsOverride {
            video: true,
            ..Default::default()
        };
        assert_eq!(
            resolve_caps(Some(&store), &new_id("openai", "gpt-5"), Some(&over)),
            caps_with(false, false, false, true)
        );
        assert_eq!(
            resolve_caps_from_model(None, None),
            ModelCapabilities::default()
        );
    }

    #[test]
    fn chatgpt_aliases_openai_images_only() {
        let store =
            Store::new().with_model(new_id("openai", "gpt-5"), model(&["image", "pdf"], &[]));
        assert_eq!(
            load_caps(Some(&store), &new_id("chatgpt", "gpt-5")),
            caps_with(true, false, false, false)
        );
        assert_eq!(
            aliased_catalog_caps(Some(&store), &new_id("anthropic", "gpt-5")),
            None
        );
    }

    #[test]
    fn support_resolution() {
        let mut m = model(&[], &["IMAGE"]);
        m.reasoning = true;
        let store = Store::new().with_model(new_id("google", "g"), m);
        let id = new_id("google", "g");
        assert_eq!(
            resolve_reasoning_support(Some(&store), &id),
            ReasoningSupport::Supported
        );
        assert_eq!(
            resolve_tool_call_support(Some(&store), &id),
            ToolCallSupport::Unsupported
        );
        assert_eq!(
            resolve_tool_call_support(None, &id),
            ToolCallSupport::Unknown
        );
        assert!(resolve_output_image(Some(&store), &id, None));
        assert!(!resolve_output_image(Some(&store), &id, Some(false)));
        let unknown = new_id("google", "x");
        assert!(resolve_gemini_thinking_support(
            Some(&store),
            &unknown,
            "gemini-2.5-flash"
        ));
        assert!(!resolve_gemini_thinking_support(
            Some(&store),
            &unknown,
            "gemini-2.5-flash-image"
        ));
    }
}
