//! Port of `pkg/leantui/ui/text.go`: width-aware string helpers.
//!
//! `ansi.StringWidth` / `ansi.Truncate` come from `ruagent_tui::ansi`;
//! `ansi.Hardwrap` is not ported there yet, so [`wrap_ansi`] uses the
//! private shim ([`crate::shims::ansi::hardwrap`]) until `x/ansi` lands in
//! `ruagent-tui`.

use ruagent_tui::ansi;

/// `DisplayWidth`: the rendered cell width of `s`, ignoring ANSI escape
/// sequences.
pub fn display_width(s: &str) -> usize {
    ansi::string_width(s)
}

/// `RuneWidth`: the cell width of one rune. Tabs count as 1; control
/// characters (runewidth returns -1) count as 0.
pub fn rune_width(r: char) -> usize {
    if r == '\t' {
        return 1;
    }
    unicode_width::UnicodeWidthChar::width(r).unwrap_or(0)
}

/// `Truncate`: shortens `s` to at most `w` cells, appending an ellipsis
/// when it had to cut anything.
pub fn truncate(s: &str, w: usize) -> String {
    if w == 0 {
        return String::new();
    }
    if display_width(s) <= w {
        return s.to_string();
    }
    ansi::truncate(s, w, "…")
}

/// `PadRight`: pads `s` with spaces up to `w` cells. It never truncates.
pub fn pad_right(s: &str, w: usize) -> String {
    let gap = w.saturating_sub(display_width(s));
    if gap == 0 {
        return s.to_string();
    }
    format!("{s}{}", " ".repeat(gap))
}

/// `WrapANSI`: hard-wraps `s` to width `w`, keeping ANSI styling intact
/// and returning one string per physical row. Existing newlines in `s`
/// start new rows.
pub fn wrap_ansi(s: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let s = s.replace('\t', "    ");
    let wrapped = crate::shims::ansi::hardwrap(&s, w, false);
    wrapped.split('\n').map(str::to_string).collect()
}
