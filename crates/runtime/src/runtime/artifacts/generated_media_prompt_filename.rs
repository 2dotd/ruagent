//! Port of docker-agent `pkg/runtime/artifacts/generated_media_prompt_filename.go`.
//!
//! Deterministic user-prompt filename fallback: when a turn returns exactly
//! one media blob and no `[media-file:]` marker named it, the triggering
//! user message (never model text or history) is scanned for a single
//! unambiguous explicit output filename ("Generate an image as
//! sunshine.jpg", "save it as `pics/cat.png`", "filename: x.webp", ...).
//! Naming precedence: marker → user-prompt explicit filename → provider
//! display name → generic generated-N. An extracted path is untrusted
//! exactly like a marker path: it only fills `MediaDelta::requested_path`
//! and flows through the same workspacemedia pipeline. This is a strict
//! grammar, not NLP: zero or multiple candidates mean no extraction.
//!
//! Deviation: Rust's regex `\b`, `\s` and `(?i)` are Unicode-aware where
//! Go's RE2 is ASCII-only; the grammar's cue words and extensions are ASCII,
//! so only exotic case folds (e.g. the Kelvin sign) could differ.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use ruagent_core::chat::MediaDelta;

/// Go `maxExplicitOutputFilenameBytes`: longer names are not candidates.
pub(super) const MAX_EXPLICIT_OUTPUT_FILENAME_BYTES: usize = 256;

const MEDIA_NOUNS: &str =
    "(?:image|picture|photo|banner|logo|icon|graphic|drawing|illustration|thumbnail|sticker|avatar|gif)";
const FILENAME_FORMS: &str =
    r#"(?:"([^"]+)"|'([^']+)'|`([^`]+)`|([^\s"'`]+\.(?:png|jpe?g|webp|gif))\b)"#;

/// Go `explicitOutputFilenameRE`: an explicit output-naming cue followed by
/// a quoted, backticked, or unquoted filename. Bare "to" and "called" are
/// deliberately not cues (they usually reference input files); bare "as"
/// only counts right after a generation verb plus an optionally-articled
/// media noun, since RE2 has no lookbehind to exclude the comparative form.
static EXPLICIT_OUTPUT_FILENAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)\b(?:(?:save\s+it\s+as|save\s+as|save\s+to|write\s+to|output\s+to|name\s+it|call\s+it)\s+|filename\s*[:=]\s*|(?:re)?(?:generate|create|make|draw|render|produce)\s+(?:an?\s+|the\s+)?{MEDIA_NOUNS}\s+as\s+){FILENAME_FORMS}"
    ))
    .unwrap()
});

/// Go `explicitOutputFilenameOfPhraseRE`: the imperative form with an
/// "of <subject>" description before the bare "as" cue. The subject cannot
/// cross quotes, clause punctuation, or CR/LF, and is captured so
/// extraction can reject comparative phrasings inside it.
static EXPLICIT_OUTPUT_FILENAME_OF_PHRASE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)\b(?:re)?(?:generate|create|make|draw|render|produce)\s+(?:an?\s+|the\s+)?{MEDIA_NOUNS}\s+(of\s+[^"'`.,;:!?\r\n]+?)\s+as\s+{FILENAME_FORMS}"#
    ))
    .unwrap()
});

/// Go `comparativeCueRE`: flags an of-phrase subject whose trailing "as"
/// compares against an existing file. Conservatively rejects any subject
/// containing "as", "with", or "in": a false reject only costs the generic
/// name, a false capture can redirect a merely referenced file.
static COMPARATIVE_CUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:same|style|similar|like|such|as|with|in|exact|identical|matching|equivalent)\b",
    )
    .unwrap()
});

/// Go `ExtractExplicitOutputFilename`: the single unambiguous explicit
/// output filename in the triggering user prompt, if there is exactly one.
/// Candidates failing validation are ignored rather than counted. The two
/// grammars overlap, so candidates are keyed by the filename capture's
/// position: one occurrence matched by both counts once, while distinct
/// occurrences (even of the same name) stay ambiguous.
pub fn extract_explicit_output_filename(prompt: &str) -> Option<String> {
    let mut candidates: BTreeMap<usize, &str> = BTreeMap::new();
    for caps in EXPLICIT_OUTPUT_FILENAME_RE.captures_iter(prompt) {
        if let Some((offset, name)) = first_matched_group(&caps, 1) {
            if is_explicit_image_filename(name) {
                candidates.insert(offset, name);
            }
        }
    }
    for caps in EXPLICIT_OUTPUT_FILENAME_OF_PHRASE_RE.captures_iter(prompt) {
        if caps
            .get(1)
            .is_some_and(|subject| COMPARATIVE_CUE_RE.is_match(subject.as_str()))
        {
            continue;
        }
        if let Some((offset, name)) = first_matched_group(&caps, 2) {
            if is_explicit_image_filename(name) {
                candidates.insert(offset, name);
            }
        }
    }
    if candidates.len() != 1 {
        return None;
    }
    candidates.into_values().next().map(str::to_string)
}

/// Go `firstMatchedGroup`: start offset and text of the one capture group
/// the quoting alternation filled, scanning from `first_group` on.
fn first_matched_group<'h>(caps: &Captures<'h>, first_group: usize) -> Option<(usize, &'h str)> {
    (first_group..caps.len())
        .find_map(|g| caps.get(g))
        .map(|m| (m.start(), m.as_str()))
}

/// Go `isExplicitImageFilename`: the marker grammar's field constraints (no
/// control characters, no edge whitespace, bounded) plus a known image
/// extension and a non-empty stem. Traversing or absolute paths are valid
/// on purpose: the untrusted-path pipeline owns containment.
fn is_explicit_image_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_EXPLICIT_OUTPUT_FILENAME_BYTES {
        return false;
    }
    if name.trim() != name {
        return false;
    }
    if name.chars().any(|r| (r as u32) < 0x20 || r == '\x7f') {
        return false;
    }
    let ext = path_ext(name);
    if !matches!(
        ext.to_lowercase().as_str(),
        ".png" | ".jpg" | ".jpeg" | ".webp" | ".gif"
    ) {
        return false;
    }
    path_base(name).len() > ext.len()
}

/// Go `path.Ext`.
fn path_ext(p: &str) -> &str {
    let last = &p[p.rfind('/').map_or(0, |i| i + 1)..];
    last.rfind('.').map_or("", |i| &last[i..])
}

/// Go `path.Base` (for names that already passed the extension check, so
/// never empty or slash-terminated).
fn path_base(p: &str) -> &str {
    let trimmed = p.trim_end_matches('/');
    &trimmed[trimmed.rfind('/').map_or(0, |i| i + 1)..]
}

/// Go `ApplyUserPromptRequestedPath`: fills `requested_path` from the
/// triggering prompt for a turn that returned exactly ONE media blob that
/// marker pairing left unnamed. Markers keep precedence and multi-blob
/// turns are skipped entirely.
pub fn apply_user_prompt_requested_path(media: &mut [MediaDelta], prompt: &str) {
    if media.len() != 1 || !media[0].requested_path.is_empty() {
        return;
    }
    if let Some(name) = extract_explicit_output_filename(prompt) {
        media[0].requested_path = name;
    }
}
