//! Port of docker-agent `pkg/runtime/image_generation_intent.go`: warns when
//! a request that plainly asks for an image gets a text-only answer.

use std::sync::LazyLock;

use regex::Regex;

/// Go `missingGeneratedImageWarning`.
pub const MISSING_GENERATED_IMAGE_WARNING: &str = "The model returned text but no image for this image-generation request. Try rephrasing the request.";

static IMAGE_GENERATION_INTENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:re)?(?:generate|create|make|draw|render|produce)\s+(?:an?\s+|the\s+)?",
        r"(?:image|picture|photo|banner|logo|icon|graphic|drawing|illustration|thumbnail|sticker|avatar|gif)\b",
    ))
    .expect("valid image intent pattern")
});

/// Go `hasExplicitImageGenerationIntent`: a phrase heuristic; it does not
/// resolve negation or conversational context.
pub fn has_explicit_image_generation_intent(prompt: &str) -> bool {
    IMAGE_GENERATION_INTENT_RE.is_match(prompt)
}
