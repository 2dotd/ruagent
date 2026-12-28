//! Port of docker-agent `pkg/chat/display_name.go`: the canonical
//! provider-supplied display-name sanitizer and its UTF-8-safe byte-bound
//! helper.

/// Go `chat.MaxSanitizedFieldBytes` (display_name.go:14): the canonical
/// UTF-8-safe upper bound applied to every sanitized display-name and
/// MIME-type field, independent of the separate, larger bound applied to a
/// fully formatted placeholder or warning line. It exists so a single
/// overlong provider-supplied field cannot itself balloon persisted
/// metadata, session history, or prompts.
pub const MAX_SANITIZED_FIELD_BYTES: usize = 128;

/// Go `chat.TruncateUTF8Bytes` (display_name.go:21): returns the longest
/// prefix of `s` that is at most `max_bytes` and still valid UTF-8 — it
/// never splits a multi-byte rune (Go's `utf8.RuneStart` check == "not a
/// continuation byte", i.e. `b & 0xC0 != 0x80`), so the result is always
/// safe to display or re-encode.
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && s.as_bytes()[end] & 0xC0 == 0x80 {
        end -= 1;
    }
    &s[..end]
}

/// Go `chat.SanitizeDisplayName` (display_name.go:49): neutralizes a
/// provider-supplied display name before it is stored in a `Document` or any
/// other session-visible metadata. The name is untrusted input (e.g.
/// Gemini's `InlineData.DisplayName`): it is never used verbatim to build a
/// filesystem path (path-bearing consumers validate the requested name
/// themselves), but it does end up in UI, warnings, placeholder text, and
/// interpolated harness/prompt text, so it must not carry control
/// characters, path separators, traversal-like sequences, or angle brackets
/// that could confuse a terminal, log line, forge a fake XML/tag boundary,
/// or trick a human copy-pasting it into a shell.
///
/// Control characters, path separators, and '<'/'>' are rewritten to '_';
/// any residual ".." sequence (which could still read as a traversal hint
/// even without separators, e.g. "..name") is rewritten too. The result is
/// capped at [`MAX_SANITIZED_FIELD_BYTES`] (UTF-8-safe) and trimmed of
/// surrounding whitespace. An empty or all-whitespace input returns "" —
/// callers are responsible for substituting their own fallback name.
pub fn sanitize_display_name(name: &str) -> String {
    let name = name.trim();
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '/' | '\\' | '<' | '>' => out.push('_'),
            c if c < '\u{20}' || c == '\u{7f}' => out.push('_'),
            c => out.push(c),
        }
    }
    let mut sanitized = out;
    // str::replace replaces every non-overlapping occurrence, matching
    // Go's strings.ReplaceAll; the loop reaches the same fixed point.
    while sanitized.contains("..") {
        sanitized = sanitized.replace("..", "_");
    }
    let sanitized = truncate_utf8_bytes(sanitized.trim(), MAX_SANITIZED_FIELD_BYTES);
    sanitized.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestSanitizeDisplayName` (display_name_test.go:11).
    #[test]
    fn sanitize_display_name_table() {
        let cases = [
            ("unchanged for a plain name", "cat.png", "cat.png"),
            ("path separators rewritten", "a/b\\c.png", "a_b_c.png"),
            (
                "control chars rewritten",
                "cat\x00\x01name.png",
                "cat__name.png",
            ),
            ("DEL rewritten", "cat\x7fname.png", "cat_name.png"),
            (
                "traversal sequence neutralized",
                "../../etc/passwd",
                "____etc_passwd",
            ),
            (
                "traversal without separators neutralized",
                "..name",
                "_name",
            ),
            (
                "leading/trailing whitespace trimmed",
                "  cat.png  ",
                "cat.png",
            ),
            ("empty input yields empty output", "", ""),
            ("whitespace-only input yields empty output", "   \t\n  ", ""),
            (
                "control chars only collapse to empty after trim",
                " \x00\x01 ",
                "__",
            ),
            ("unicode name preserved", "猫.png", "猫.png"),
            (
                "angle brackets rewritten",
                "</system><script>.png",
                "__system__script_.png",
            ),
        ];
        for (name, input, want) in cases {
            let got = sanitize_display_name(input);
            assert_eq!(got, want, "{name}");
            assert!(
                !got.contains(".."),
                "sanitized name must never contain a traversal sequence"
            );
            assert!(
                !got.contains('/'),
                "sanitized name must never contain a path separator"
            );
            assert!(
                !got.contains('\\'),
                "sanitized name must never contain a path separator"
            );
            assert!(
                !got.contains('<'),
                "sanitized name must never contain an angle bracket"
            );
            assert!(
                !got.contains('>'),
                "sanitized name must never contain an angle bracket"
            );
        }
    }

    /// Go `TestSanitizeDisplayName_BoundsOverlongInput`
    /// (display_name_test.go:52): the 128-byte UTF-8-safe field bound
    /// regression — an overlong provider-supplied name must never reach
    /// persisted metadata, placeholders, or warnings unbounded.
    #[test]
    fn sanitize_display_name_bounds_overlong_input() {
        let got = sanitize_display_name(&"a".repeat(10_000));
        assert!(got.len() <= MAX_SANITIZED_FIELD_BYTES);

        // A multi-byte-rune name must still be truncated at a valid rune
        // boundary rather than corrupted mid-rune.
        let got_unicode = sanitize_display_name(&"猫".repeat(10_000));
        assert!(got_unicode.len() <= MAX_SANITIZED_FIELD_BYTES);
        // Rust `String` is always valid UTF-8 by construction; the byte
        // bound is the observable half of the Go assertion.
    }

    /// Go `TestTruncateUTF8Bytes` (display_name_test.go:66).
    #[test]
    fn truncate_utf8_bytes_table() {
        assert_eq!(
            truncate_utf8_bytes("abc", 10),
            "abc",
            "input shorter than the bound is returned unchanged"
        );
        assert_eq!(truncate_utf8_bytes("abc", 2), "ab");

        // "猫" is 3 bytes in UTF-8; a 4-byte budget can fit exactly one
        // full rune, and the cut must land before the second one starts.
        let cats = "猫".repeat(3);
        let got = truncate_utf8_bytes(&cats, 4);
        assert!(got.len() <= 4);
        assert_eq!(got, "猫");
    }

    /// Edges traced from the Go sources beyond the tables: ".." collapse
    /// fixed point, multibyte truncation at a rune boundary, and the
    /// post-truncation re-trim (ported from the acp local copy's edge
    /// tests, docs/port ledger).
    #[test]
    fn sanitize_display_name_edges() {
        assert_eq!(sanitize_display_name(""), "");
        assert_eq!(sanitize_display_name("   \t\n "), "");
        assert_eq!(sanitize_display_name("  spaced  "), "spaced");
        // ".." collapse (ReplaceAll loop until absent)
        assert_eq!(sanitize_display_name("a..b"), "a_b");
        assert_eq!(sanitize_display_name(".."), "_");
        assert_eq!(sanitize_display_name("...."), "__");
        assert_eq!(sanitize_display_name("x...y"), "x_.y");
        assert_eq!(sanitize_display_name("../.."), "___");
        // multibyte truncation at a rune boundary: 100×2-byte é + 7 bytes
        // → the first 64 é (128 bytes exactly).
        let long = "é".repeat(100) + "\nforged";
        let got = sanitize_display_name(&long);
        assert_eq!(got, "é".repeat(64));
        assert!(got.len() <= MAX_SANITIZED_FIELD_BYTES);
        // never splits a rune: 127 'a' + é + tail cuts before the é.
        let got = sanitize_display_name(&("a".repeat(127) + "é" + "tail"));
        assert_eq!(got, "a".repeat(127));
        // whitespace is trimmed again after truncation.
        let got = sanitize_display_name(&format!("{} ", "a".repeat(200)));
        assert_eq!(got, "a".repeat(128));
    }
}
