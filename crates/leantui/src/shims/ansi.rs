//! Subset of `github.com/charmbracelet/x/ansi` v0.12 that the ported
//! renderer needs but `ruagent_tui::ansi` does not export yet: cursor and
//! erase movement sequences, kitty keyboard push/pop, the OSC 52 clipboard
//! and window-title sequences, and `Hardwrap`.
//!
//! Replaced by the full `x/ansi` port when it lands in `ruagent-tui`
//! (tracked in `docs/port/tui.md`). Sequences mirror
//! `x/ansi@v0.12.0` `cursor.go`, `screen.go`, `kitty.go`, `clipboard.go`,
//! `title.go` and `wrap.go` byte for byte.

use base64::Engine;

/// `ansi.CursorDown`: `CSI n B`, the count omitted for 0 or 1.
pub fn cursor_down(n: usize) -> String {
    if n > 1 {
        format!("\x1b[{}B", n)
    } else {
        "\x1b[B".to_string()
    }
}

/// `ansi.CursorUp`: `CSI n A`, the count omitted for 0 or 1.
pub fn cursor_up(n: usize) -> String {
    if n > 1 {
        format!("\x1b[{}A", n)
    } else {
        "\x1b[A".to_string()
    }
}

/// `ansi.CursorForward`: `CSI n C`, the count omitted for 0 or 1.
pub fn cursor_forward(n: usize) -> String {
    if n > 1 {
        format!("\x1b[{}C", n)
    } else {
        "\x1b[C".to_string()
    }
}

/// `ansi.EraseDisplay`: `CSI n J`, the count omitted for 0.
pub fn erase_display(n: usize) -> String {
    if n > 0 {
        format!("\x1b[{}J", n)
    } else {
        "\x1b[J".to_string()
    }
}

/// `ansi.KittyDisambiguateEscapeCodes`.
pub const KITTY_DISAMBIGUATE_ESCAPE_CODES: usize = 1;

/// `ansi.PushKittyKeyboard`: `CSI > flags u`, flags omitted for 0.
pub fn push_kitty_keyboard(flags: usize) -> String {
    if flags > 0 {
        format!("\x1b[>{}u", flags)
    } else {
        "\x1b[>u".to_string()
    }
}

/// `ansi.PopKittyKeyboard`: `CSI < n u`, n omitted for 0.
pub fn pop_kitty_keyboard(n: usize) -> String {
    if n > 0 {
        format!("\x1b[<{}u", n)
    } else {
        "\x1b[<u".to_string()
    }
}

/// `ansi.SetSystemClipboard`: `OSC 52 ; c ; base64(data) BEL`. Empty data
/// resets the clipboard.
pub fn set_system_clipboard(data: &str) -> String {
    let encoded = if data.is_empty() {
        String::new()
    } else {
        base64::engine::general_purpose::STANDARD.encode(data)
    };
    format!("\x1b]52;c;{}\x07", encoded)
}

/// `ansi.SetWindowTitle`: `OSC 2 ; title BEL`.
pub fn set_window_title(title: &str) -> String {
    format!("\x1b]2;{}\x07", title)
}

/// `unicode.IsSpace` as Go's `x/ansi` hardwrap uses it (the Go unicode
/// table, not Rust's broader `char::is_whitespace`).
fn is_space_go(r: char) -> bool {
    matches!(
        r,
        ' ' | '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}' | '\u{00A0}'
    )
}

/// Length in bytes of the escape sequence starting at `b[i]` (which must be
/// `0x1b`), or `None` when `b[i]` is not an escape. Unterminated sequences
/// consume the rest of the input.
///
/// Deviation: `x/ansi` runs a full VT parser state machine
/// (`parser.Table.Transition`); this scanner recognises the sequence forms
/// that occur in rendered terminal text (CSI, OSC, DCS/APC/PM/SOS string
/// sequences, charset designators, two-byte escapes) and is equivalent for
/// every input the ported renderers produce.
fn skip_escape(b: &[u8], i: usize) -> Option<usize> {
    debug_assert_eq!(b.get(i), Some(&0x1b));
    let Some(&kind) = b.get(i + 1) else {
        return Some(1); // lone ESC
    };
    match kind {
        b'[' => {
            // CSI: parameter/intermediate bytes, then a final byte 0x40-0x7e.
            let mut j = i + 2;
            while j < b.len() && !(0x40..=0x7e).contains(&b[j]) {
                j += 1;
            }
            Some(if j >= b.len() { b.len() - i } else { j + 1 - i })
        }
        b']' => {
            // OSC: terminated by BEL or ST (ESC \).
            let mut j = i + 2;
            while j < b.len() {
                if b[j] == 0x07 {
                    return Some(j + 1 - i);
                }
                if b[j] == 0x1b && b.get(j + 1) == Some(&b'\\') {
                    return Some(j + 2 - i);
                }
                j += 1;
            }
            Some(b.len() - i)
        }
        b'P' | b'X' | b'^' | b'_' => {
            // DCS/SOS/PM/APC: terminated by ST (ESC \).
            let mut j = i + 2;
            while j + 1 < b.len() {
                if b[j] == 0x1b && b[j + 1] == b'\\' {
                    return Some(j + 2 - i);
                }
                j += 1;
            }
            Some(b.len() - i)
        }
        // Charset designators and other intermediate-byte escapes take one
        // following byte.
        0x20..=0x2f => {
            if i + 2 < b.len() {
                Some(3)
            } else {
                Some(b.len() - i)
            }
        }
        _ => Some(2),
    }
}

/// `ansi.Hardwrap(s, limit, preserveSpace)`: wraps to `limit` cells breaking
/// word boundaries, preserving ANSI escape codes and wide characters.
///
/// Port of `x/ansi@v0.12.0` `wrap.go` `hardwrap` with `GraphemeWidth`; the
/// VT-parser states are replaced by [`skip_escape`] (see deviation note
/// there). Newlines in the input start new rows (`preserve_space` false
/// skips line-leading spaces, matching `text.go`'s call site).
pub fn hardwrap(s: &str, limit: usize, preserve_space: bool) -> String {
    if limit < 1 {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut cur_width = 0usize;
    let mut force_newline = false;
    let mut i = 0;
    while i < b.len() {
        if b[i] == 0x1b {
            // Escape sequences pass through without consuming width.
            let n = skip_escape(b, i).unwrap_or(1);
            out.push_str(&s[i..i + n]);
            i += n;
            continue;
        }
        if b[i] >= 0x80 {
            let (cluster, width) = ruagent_tui::ansi::first_grapheme_cluster(&s[i..]);
            if cur_width + width > limit {
                out.push('\n');
                cur_width = 0;
            }
            if !preserve_space && cur_width == 0 && cluster.len() <= 4 {
                if let Some(r) = cluster.chars().next() {
                    if is_space_go(r) {
                        i += cluster.len();
                        continue;
                    }
                }
            }
            out.push_str(cluster);
            cur_width += width;
            i += cluster.len();
            continue;
        }
        // ASCII control and print bytes.
        if b[i] == b'\n' {
            out.push('\n');
            cur_width = 0;
            force_newline = false;
            i += 1;
            continue;
        }
        if cur_width + 1 > limit {
            out.push('\n');
            cur_width = 0;
            force_newline = true;
        }
        // Skip spaces at the beginning of a line.
        if cur_width == 0 {
            if !preserve_space && force_newline && is_space_go(b[i] as char) {
                i += 1;
                continue;
            }
            force_newline = false;
        }
        out.push(b[i] as char);
        if (0x20..0x7f).contains(&b[i]) {
            cur_width += 1;
        }
        i += 1;
    }
    out
}