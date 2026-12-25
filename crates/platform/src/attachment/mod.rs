//! Port of docker-agent `pkg/attachment`: MIME-aware routing for document
//! attachments (Go `attachment.go`) plus diagnostics redaction (Go
//! `redact.go`, in [`redact`], re-exported here so the namespace stays flat
//! like the Go package).
//!
//! It defines how a [`Document`] is sent to a model: dropped (unsupported),
//! wrapped in a plain-text envelope ([`txt_envelope`], StrategyTxt), or
//! encoded as inline base64 (StrategyB64).

mod redact;
#[cfg(test)]
mod tests;

pub use redact::{
    redact_payloads, redact_request, register_redaction, with_plain_text, Redaction, REDACTED,
};

use std::sync::OnceLock;

use ruagent_core::chat::Document;

use crate::modelinfo::ModelCapabilities;

/// Describes how an attachment is handled before sending it to the provider.
/// Go `attachment.Strategy` (iota: Drop, TXT, B64).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Strategy {
    /// The attachment is not supported by the model or has no inline content
    /// and should be silently skipped (with a log warning).
    Drop,
    /// The attachment is wrapped in a TXTEnvelope and sent as plain text;
    /// used for text/* MIME types whose content is already in
    /// `Source.InlineText`.
    Txt,
    /// The attachment content (`Source.InlineData`) is base64-encoded and
    /// sent as a native provider image/document block.
    B64,
}

/// Port of Go `Decide`: returns the routing [`Strategy`] for a document
/// given the current model's capabilities. Explicit inline text is sent as
/// text regardless of its resource MIME type.
///
/// The second element is the reason for a [`Strategy::Drop`]; empty when the
/// strategy was decided positively (Go returns `""` there).
pub fn decide(doc: &Document, mc: &ModelCapabilities) -> (Strategy, String) {
    // Go: `len(doc.Source.InlineData) == 0 && doc.Source.InlineText != ""`.
    if doc.source.inline_data.is_empty() && !doc.source.inline_text.is_empty() {
        return (Strategy::Txt, String::new());
    }
    if !mc.supports(&doc.mime_type) {
        return (
            Strategy::Drop,
            format!("model does not support MIME type {:?}", doc.mime_type),
        );
    }
    if !doc.source.inline_data.is_empty() {
        return (Strategy::B64, String::new());
    }
    (Strategy::Drop, "no inline content".to_string())
}

/// Port of Go `TXTEnvelope`: wraps text content in an XML-like tag derived
/// from the document name and MIME type.
///
/// Example: a document named "report.md" with MIME "text/markdown" produces:
///
/// ```text
/// <document-report-md-text-markdown>
/// …body…
/// </document-report-md-text-markdown>
/// ```
///
/// Delimiter safety: the tag is a deterministic slug of the name and MIME
/// type, so it is NOT a secret — both inputs are routinely attacker-influenced
/// (a downloaded file, a fetched page), which makes the tag predictable to
/// whoever supplied the content. The body is therefore defused: any
/// occurrence of this envelope's own delimiter inside it is replaced, so
/// content cannot close the region early and make injected text appear to
/// come from outside it.
///
/// The tag is deliberately deterministic rather than randomised per call: a
/// per-call nonce would change the prompt prefix on every request and defeat
/// provider prompt caching for the attachment.
pub fn txt_envelope(name: &str, mime_type: &str, body: &str) -> String {
    let slug = slugify(&format!("{name}-{mime_type}"));
    let tag = format!("document-{slug}");
    format!("<{tag}>\n{}\n</{tag}>", defuse_delimiters(body, &tag))
}

/// Port of Go `delimiterPlaceholder`: replaces an envelope delimiter found
/// inside a body. Visible on purpose — silently dropping the text would hide
/// the attempt, and an invisible substitution (a zero-width character) would
/// be worse: it would look like a working delimiter to a human reading the
/// transcript.
///
/// The character set is load-bearing, not cosmetic: the defuse loop returns
/// whatever it has once the pass bound is exhausted, silently and with no
/// error, so a placeholder that gained an angle bracket (say `<removed>`)
/// could let a live delimiter through inside the envelope. Kept byte-identical
/// to Go's, including the "docker-agent" wording.
const DELIMITER_PLACEHOLDER: &str = "[docker-agent: envelope delimiter removed]";

/// Port of Go `maxDefusePasses`: bounds the replace-until-stable loop.
/// Termination rests on one property of the replacement text:
/// [`DELIMITER_PLACEHOLDER`] contains no `<`, so a replacement can never
/// introduce a delimiter start, while every match consumes at least one `<`.
/// Each pass that changes the body strictly reduces the body's `<` count, a
/// non-negative integer, so the loop cannot run forever. Length alone proves
/// nothing (the placeholder is longer than a short delimiter), and in
/// practice the first pass suffices — the bound is a backstop.
const MAX_DEFUSE_PASSES: usize = 8;

/// Port of Go `envelopeTagRe`: matches anything shaped like an envelope
/// delimiter — any leading mix of slashes and whitespace, an envelope-style
/// tag name, then arbitrary junk up to the closing bracket.
///
/// Deliberately loose about what follows the tag name: requiring only
/// whitespace or a slash there let `</document-x foo="1">` and
/// `</document-x!>` through, and an HTML parser (like a model reading the
/// transcript) ignores trailing attributes on an end tag, so those closed the
/// region just as effectively as the exact byte sequence.
///
/// The tag name is captured rather than baked in so the pattern compiles once
/// instead of per attachment; [`defuse_delimiters`] decides whether a given
/// match belongs to the envelope being built.
fn envelope_tag_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)<[\s/]*(document-[a-z0-9-]+)\b[^>]*>")
            .expect("static envelope pattern")
    })
}

/// Port of Go `defuseDelimiters`: replaces every occurrence of this
/// envelope's own delimiter inside `body`, in any spelling: closing or
/// opening, upper or lower case, whitespace-padded, self-closing, or carrying
/// trailing attributes.
///
/// Neutralisation stays scoped to this envelope's tag, so unrelated markup in
/// an HTML or Markdown attachment (`</div>`, `</script>`, another document's
/// tag) is preserved verbatim. A tag that merely extends this one
/// (`</document-x-extra>` inside the `document-x` envelope) is defused too:
/// it cannot be a delimiter this envelope opened, but the cost of
/// neutralising it is a placeholder in someone else's markup, while the cost
/// of missing it is a break-out — so the check errs toward defusing.
///
/// The loop repeats until the output is stable. One pass is in fact always
/// enough — the regex runs to the first `>`, so `</TAG</TAG>>` is a single
/// match that collapses immediately, and any match nested inside another is
/// consumed with it — but the loop checks for stability rather than assuming
/// it.
fn defuse_delimiters(body: &str, tag: &str) -> String {
    if body.is_empty() {
        return String::new();
    }

    let lower_tag = tag.to_lowercase();
    let mut body = body.to_string();
    for _ in 0..MAX_DEFUSE_PASSES {
        let defused = envelope_tag_re().replace_all(&body, |caps: &regex::Captures| {
            let group = caps.get(1).map_or("", |m| m.as_str());
            if !group.is_empty() && group.to_lowercase().starts_with(&lower_tag) {
                DELIMITER_PLACEHOLDER.to_string()
            } else {
                caps[0].to_string()
            }
        });
        if defused == body {
            return body;
        }
        body = defused.into_owned();
    }
    body
}

/// Port of Go `slugify`: converts `s` to a lowercase, alphanumeric-and-hyphens-
/// only string. Non-alphanumeric runes are replaced with hyphens; consecutive
/// hyphens collapse to one; leading and trailing hyphens are trimmed. If the
/// result is empty, "doc" is returned as a safe fallback.
///
/// Go `unicode.IsLetter`/`IsDigit` map to Rust `is_alphabetic`/`is_numeric`;
/// `is_numeric` is slightly wider (Nl/No besides Go's Nd), which only differs
/// for exotic numerals in file names.
fn slugify(s: &str) -> String {
    let mut b = String::new();
    let mut prev_hyphen = false;
    for r in s.to_lowercase().chars() {
        if r.is_alphabetic() || r.is_numeric() {
            b.push(r);
            prev_hyphen = false;
        } else if !prev_hyphen {
            b.push('-');
            prev_hyphen = true;
        }
    }
    let result = b.trim_matches('-');
    if result.is_empty() {
        "doc".to_string()
    } else {
        result.to_string()
    }
}
