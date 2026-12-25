//! Port of `sanitize.go`. Rust strings are always valid UTF-8, so raw 8-bit
//! C1 bytes and invalid sequences (handled by Go's `normalizeC1`) cannot
//! occur; UTF-8 encoded C1 controls (U+0080-U+009F) are still normalized.

use super::scan_ansi_sequence;
use super::sgr::sgr_params;

/// Removes escape sequences and control characters other than newline and
/// tab. SGR styling is kept only when `allow_sgr`.
pub(crate) fn sanitize_for_terminal(s: &str, allow_sgr: bool) -> String {
    if s.is_empty() {
        return String::new();
    }
    let normalized;
    let s = if has_encoded_c1(s) {
        normalized = normalize_c1(s);
        normalized.as_str()
    } else {
        s
    };
    // Escapes go first: BEL can terminate an OSC sequence.
    strip_control_chars(&strip_escapes(s, allow_sgr))
}

/// Removes escape sequences and control characters other than newline and tab.
pub fn strip_terminal_controls(s: &str) -> String {
    sanitize_for_terminal(s, false)
}

pub(crate) fn strip_escapes(s: &str, allow_sgr: bool) -> String {
    if !s.contains('\x1b') {
        return s.to_string();
    }
    let mut b = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let Some(j) = s[i..].find('\x1b') else {
            b.push_str(&s[i..]);
            break;
        };
        b.push_str(&s[i..i + j]);
        i += j;
        let end = escape_end(s, i);
        if allow_sgr && sgr_params(&s[i..end]).is_some() {
            b.push_str(&s[i..end]);
        }
        i = end;
    }
    b
}

/// End of the escape sequence at `s[i]`; unterminated control strings run
/// to the end. Always lands on a char boundary.
fn escape_end(s: &str, i: usize) -> usize {
    let b = s.as_bytes();
    if i + 1 >= b.len() {
        return b.len();
    }
    match b[i + 1] {
        b'[' | b']' => scan_ansi_sequence(s, i).0,
        b'P' | b'X' | b'^' | b'_' => match s[i + 2..].find("\x1b\\") {
            Some(j) => i + 2 + j + 2,
            None => b.len(),
        },
        _ => {
            let mut j = i + 1;
            while j < b.len() && (0x20..=0x2f).contains(&b[j]) {
                j += 1;
            }
            if j < b.len() && (0x30..=0x7e).contains(&b[j]) {
                j += 1;
            }
            j
        }
    }
}

/// Rewrites UTF-8 encoded C1 controls as their 7-bit ESC equivalents.
fn normalize_c1(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let v = c as u32;
            if (0x80..=0x9f).contains(&v) {
                vec!['\x1b', char::from((v - 0x40) as u8)]
            } else {
                vec![c]
            }
        })
        .collect()
}

/// Reports UTF-8 encoded C1 controls, U+0080-U+009F.
pub(crate) fn has_encoded_c1(s: &str) -> bool {
    s.chars().any(|c| ('\u{80}'..='\u{9f}').contains(&c))
}

/// C0 controls other than newline, tab and ESC, plus DEL.
pub(crate) fn is_control_byte(b: u8) -> bool {
    (b < 0x20 && b != b'\n' && b != b'\t' && b != 0x1b) || b == 0x7f
}

fn strip_control_chars(s: &str) -> String {
    if !s.bytes().any(is_control_byte) {
        return s.to_string();
    }
    s.chars().filter(|&c| !(c.is_ascii() && is_control_byte(c as u8))).collect()
}
