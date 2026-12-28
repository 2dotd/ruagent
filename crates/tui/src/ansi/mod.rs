//! Subset of `github.com/charmbracelet/x/ansi` (v0.12) used by the ported
//! renderers: escape-aware width, strip and truncate on grapheme clusters.
//!
//! Width follows `ansi.GraphemeWidth` (clipperhouse/displaywidth): a cluster
//! takes the width of its first code point, VS16 promotes it to 2, and East
//! Asian Ambiguous characters are narrow. `mattn/go-runewidth.StringWidth`
//! agrees with it for the text these renderers handle, so [`string_width`]
//! serves both.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// Length in bytes of the escape sequence starting at `b[i]`, if any.
pub(crate) fn escape_len(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i) != Some(&ESC) {
        return None;
    }
    let Some(&kind) = b.get(i + 1) else {
        return Some(1);
    };
    let mut j = i + 2;
    match kind {
        b'[' => {
            while j < b.len() {
                if (0x40..=0x7e).contains(&b[j]) {
                    return Some(j + 1 - i);
                }
                j += 1;
            }
            Some(b.len() - i)
        }
        b']' | b'P' | b'X' | b'^' | b'_' => {
            while j < b.len() {
                if b[j] == BEL && kind == b']' {
                    return Some(j + 1 - i);
                }
                if b[j] == ESC && b.get(j + 1) == Some(&b'\\') {
                    return Some(j + 2 - i);
                }
                j += 1;
            }
            Some(b.len() - i)
        }
        _ => {
            j = i + 1;
            while j < b.len() && (0x20..=0x2f).contains(&b[j]) {
                j += 1;
            }
            Some((j + 1).min(b.len()) - i)
        }
    }
}

/// `ansi.Strip`: removes escape sequences, keeping text and control bytes.
pub fn strip(s: &str) -> String {
    let b = s.as_bytes();
    if !b.contains(&ESC) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if let Some(n) = escape_len(b, i) {
            out.push_str(&s[start..i]);
            i += n;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[start..]);
    out
}

/// `ansi.GraphemeWidth` for a single grapheme cluster.
pub fn grapheme_width(cluster: &str) -> usize {
    let mut chars = cluster.chars();
    let Some(first) = chars.next() else {
        return 0;
    };
    if (first as u32) < 0x20 || (0x7f..0xa0).contains(&(first as u32)) {
        return 0;
    }
    let width = first.width().unwrap_or(0);
    if width != 2 && chars.next() == Some('\u{FE0F}') {
        return 2;
    }
    // Keycap sequences ("1⃣", "#\u{FE0F}⃣") are emoji presentation.
    if width != 2 && cluster.contains('\u{20E3}') {
        return 2;
    }
    width
}

/// `ansi.FirstGraphemeCluster` with `GraphemeWidth`.
pub fn first_grapheme_cluster(s: &str) -> (&str, usize) {
    match s.graphemes(true).next() {
        Some(g) => (g, grapheme_width(g)),
        None => ("", 0),
    }
}

/// `ansi.StringWidth`: cell width ignoring escape sequences.
pub fn string_width(s: &str) -> usize {
    let b = s.as_bytes();
    let mut width = 0;
    let mut i = 0;
    while i < b.len() {
        if let Some(n) = escape_len(b, i) {
            i += n;
            continue;
        }
        let c = b[i];
        if c < 0x20 || c == 0x7f {
            i += 1;
            continue;
        }
        if c.is_ascii() && b.get(i + 1).map_or(true, |n| n.is_ascii()) {
            width += 1;
            i += 1;
            continue;
        }
        let (cluster, w) = first_grapheme_cluster(&s[i..]);
        width += w;
        i += cluster.len().max(1);
    }
    width
}

/// `ansi.Truncate`: cuts `s` to `length` cells, appending `tail` when cut.
/// Escape sequences are kept even after the cut point.
pub fn truncate(s: &str, length: usize, tail: &str) -> String {
    if string_width(s) <= length {
        return s.to_string();
    }
    let Some(length) = length.checked_sub(string_width(tail)) else {
        return String::new();
    };
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut cur = 0;
    let mut ignoring = false;
    let mut i = 0;
    while i < b.len() {
        if let Some(n) = escape_len(b, i) {
            out.push_str(&s[i..i + n]);
            i += n;
            continue;
        }
        let c = b[i];
        if c.is_ascii() {
            if c >= 0x20 && c != 0x7f {
                if cur >= length && !ignoring {
                    ignoring = true;
                    out.push_str(tail);
                }
                if !ignoring {
                    cur += 1;
                    out.push(c as char);
                }
            } else if !ignoring {
                out.push(c as char);
            }
            i += 1;
            continue;
        }
        let (cluster, w) = first_grapheme_cluster(&s[i..]);
        let len = cluster.len().max(1);
        cur += w;
        if !ignoring {
            if cur > length {
                ignoring = true;
                out.push_str(tail);
            } else {
                out.push_str(cluster);
            }
        }
        i += len;
    }
    out
}

/// `ansi.TruncateLeft`: drops the first `n` cells (escape sequences in the
/// dropped part are kept), prefixing `prefix` when something was cut.
pub fn truncate_left(s: &str, n: usize, prefix: &str) -> String {
    if n == 0 {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut cur = 0;
    let mut i = 0;
    while i < b.len() {
        if let Some(len) = escape_len(b, i) {
            out.push_str(&s[i..i + len]);
            i += len;
            continue;
        }
        let c = b[i];
        if c.is_ascii() {
            if c >= 0x20 && c != 0x7f {
                cur += 1;
                if cur > n {
                    out.push_str(prefix);
                    out.push_str(&s[i..]);
                    return out;
                }
            }
            i += 1;
            continue;
        }
        let (cluster, w) = first_grapheme_cluster(&s[i..]);
        let len = cluster.len().max(1);
        cur += w;
        if cur > n {
            out.push_str(prefix);
            out.push_str(&s[i..]);
            return out;
        }
        i += len;
    }
    out
}

/// `ansi.SetHyperlink`: an OSC 8 opening sequence. Go's variadic `params`
/// are joined with `":"` and empty when none are given.
pub fn set_hyperlink(uri: &str, params: &[&str]) -> String {
    let p = if params.is_empty() {
        String::new()
    } else {
        params.join(":")
    };
    format!("\x1b]8;{p};{uri}\x07")
}

/// `ansi.ResetHyperlink`: equivalent to `SetHyperlink("", params...)`.
pub fn reset_hyperlink(params: &[&str]) -> String {
    set_hyperlink("", params)
}

/// `ansi.Cut`: returns the substring covering display columns `[left, right)`
/// while preserving ANSI escape sequences.
pub fn cut(s: &str, left: usize, right: usize) -> String {
    if left >= right {
        return String::new();
    }
    let trimmed_left = truncate_left(s, left, "");
    truncate(&trimmed_left, right - left, "")
}

#[cfg(test)]
mod tests;
