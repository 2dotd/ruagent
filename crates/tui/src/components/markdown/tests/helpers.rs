//! Shared helpers (Go `stripANSI`, `ansiRegex`, width checks).

use crate::ansi;
use crate::components::markdown::FastRenderer;

/// Renders with the default theme (tests applying other themes hold the lock).
pub fn render(width: usize, input: &str) -> String {
    let _g = crate::styles::test_lock();
    FastRenderer::new(width).render(input)
}

pub fn plain(s: &str) -> String {
    ansi::strip(s)
}

pub fn width_of(line: &str) -> usize {
    ansi::string_width(&plain(line))
}

/// Per-rune width like Go's `runewidth.RuneWidth` loop.
pub fn rune_width_of(line: &str) -> usize {
    plain(line).chars().map(crate::components::markdown::rune_width).sum()
}

pub fn assert_all_lines_width(out: &str, width: usize) {
    for (i, line) in out.split('\n').enumerate() {
        assert_eq!(width_of(line), width, "line {i} has width {}: {:?}", width_of(line), plain(line));
    }
}

/// `\x1b\[[0-9;]*m` matches.
pub fn sgr_sequences(s: &str) -> Vec<String> {
    regex::Regex::new(r"\x1b\[[0-9;]*m")
        .unwrap()
        .find_iter(s)
        .map(|m| m.as_str().to_string())
        .collect()
}
