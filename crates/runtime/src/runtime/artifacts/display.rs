//! Port of docker-agent `pkg/runtime/artifacts/display.go`.

use std::sync::LazyLock;

use regex::Regex;
use ruagent_core::chat::{truncate_utf8_bytes, MAX_SANITIZED_FIELD_BYTES};

/// Go `FallbackDisplayName`: the canonical substitute whenever a provider
/// supplies an empty, unnamed, or invalid display name. Every caller that
/// surfaces this metadata must use exactly this value.
pub const FALLBACK_DISPLAY_NAME: &str = "generated media";

/// Go `FallbackMimeType`: the canonical substitute for an empty or invalid
/// MIME type.
pub const FALLBACK_MIME_TYPE: &str = "application/octet-stream";

/// Go `MaxWarningBytes`: bounds every fully formatted placeholder or
/// warning line after interpolation, a defense-in-depth backstop against
/// amplification through combined/duplicated fields on top of the
/// per-field [`MAX_SANITIZED_FIELD_BYTES`] bound.
pub const MAX_WARNING_BYTES: usize = 512;

/// Go `mimeTypePattern`: a bare type/subtype pair (no parameters, which
/// generated-media MIME types never carry) built only from RFC 6838 token
/// characters, so nothing that could read as a delimiter, whitespace, or
/// markup survives sanitization.
static MIME_TYPE_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]*/[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]*$").unwrap()
});

/// Go `SanitizeMimeType`: control characters and newlines are neutralized,
/// the result is capped at [`MAX_SANITIZED_FIELD_BYTES`], and it must then
/// match the conservative type/subtype syntax or the entire value is
/// discarded for [`FALLBACK_MIME_TYPE`]. Stricter than
/// `sanitize_display_name`: a MIME type has no legitimate free text, so
/// anything failing the syntax check is untrustworthy as a whole.
pub fn sanitize_mime_type(mime_type: &str) -> String {
    let neutralized: String = mime_type
        .chars()
        .map(|r| {
            if (r as u32) < 0x20 || r == '\x7f' {
                '_'
            } else {
                r
            }
        })
        .collect();
    let sanitized = truncate_utf8_bytes(neutralized.trim(), MAX_SANITIZED_FIELD_BYTES);
    if !MIME_TYPE_PATTERN.is_match(sanitized) {
        return FALLBACK_MIME_TYPE.to_string();
    }
    sanitized.to_string()
}
