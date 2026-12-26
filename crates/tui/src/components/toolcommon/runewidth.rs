//! Port of `pkg/tui/components/toolcommon/runewidth.go`.

use unicode_width::UnicodeWidthChar;

/// Go's `runeWidth`: display width of a rune for terminal rendering.
/// Optimizes for common cases (ASCII, Latin-1) to avoid expensive
/// library calls.
pub(crate) fn rune_width(r: char) -> isize {
    // Fast path: printable ASCII (most common case)
    let c = r as u32;
    if (32..127).contains(&c) {
        return 1;
    }
    rune_width_slow(r)
}

/// Go's `runeWidthSlow`: handles non-ASCII runes. Kept separate so the
/// fast path inlines while this function handles the complex cases
/// (Go's `//go:noinline`).
#[inline(never)]
fn rune_width_slow(r: char) -> isize {
    let c = r as u32;
    // Control characters (C0 and DEL)
    if c < 32 || c == 127 {
        return 0;
    }
    // C1 control characters (0x80-0x9F)
    if (0x80..0xA0).contains(&c) {
        return 0;
    }
    // Latin-1 Supplement printable (0xA0-0xFF) and Latin Extended A/B
    // (0x100-0x24F): all single-width characters (accented letters, etc.)
    if c <= 0x24F {
        return 1;
    }
    // Everything else (CJK, emoji, etc.): the width library. Go measures
    // the grapheme cluster of the single rune with displaywidth; for a
    // lone rune the per-character width is the same value.
    UnicodeWidthChar::width(r).unwrap_or(0) as isize
}