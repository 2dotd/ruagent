//! Port of `truncate_test.go`.
//!
//! The `TruncateText` tests live in `common_test.go` (ported in
//! `tests/common.rs`); this file covers `TruncateTextLeft` only.

use crate::ansi;
use crate::components::toolcommon::truncate_text_left;
use crate::lipgloss::{self, Style};

/// `TestTruncateTextLeft`.
#[test]
fn test_truncate_text_left() {
    let tests = [
        ("text within width", "hello", 10, "hello"),
        ("text exactly at width", "hello", 5, "hello"),
        ("keeps the tail", "hello world", 8, "…o world"),
        ("model identifier keeps suffix", "claude-sonnet-4-6", 13, "…e-sonnet-4-6"),
        ("truncate to minimum", "hello", 2, "…o"),
        ("empty string", "", 10, ""),
        ("width of 1 returns ellipsis only", "hello", 1, "…"),
        ("zero width", "hello", 0, ""),
        ("negative width", "hello", -5, ""),
        ("single character fits", "a", 1, "a"),
        ("single character with larger width", "a", 10, "a"),
        ("unicode within width", "héllo", 10, "héllo"),
        ("unicode needs truncation", "héllo wörld", 8, "…o wörld"),
    ];

    for (name, text, max_width, expected) in tests {
        let result = truncate_text_left(text, max_width);
        assert_eq!(expected, result, "{name}");
    }
}

/// `TestTruncateTextLeft_NeverExceedsWidth` guards the wide-character
/// boundary case: cutting on a wide grapheme can momentarily overshoot,
/// so the result must always measure at most `max_width` cells.
#[test]
fn test_truncate_text_left_never_exceeds_width() {
    let inputs = ["你好世界", "hello你好世界", "claude-sonnet-4-6", "résumé wörld"];
    for s in inputs {
        for w in 1..=(lipgloss::width(s) + 2) {
            let out = truncate_text_left(s, w as isize);
            assert!(
                lipgloss::width(&out) <= w,
                "TruncateTextLeft({s:?}, {w}) = {out:?} exceeded width"
            );
        }
    }
}

/// `TestTruncateTextLeft_PreservesANSI` verifies styled input keeps its
/// escape sequences intact and reports the visible (ANSI-stripped) width
/// correctly.
#[test]
fn test_truncate_text_left_preserves_ansi() {
    let styled = Style::default().bold(true).render("claude-sonnet-4-6");
    let out = truncate_text_left(&styled, 8);

    assert!(lipgloss::width(&out) <= 8);
    let stripped = ansi::strip(&out);
    assert!(stripped.contains('…'));
    assert!(stripped.contains("-4-6"), "informative tail should survive");
    assert_ne!(stripped, out, "ANSI styling should be preserved in the output");
}