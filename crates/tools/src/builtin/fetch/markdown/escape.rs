//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2/internal/escape`
//! — the "unescape" predicates that decide, during the post-render pass,
//! whether a placeholder-marked markdown character should keep its
//! backslash escape (`util.go`, `replacer.go`, `elem_*.go`).
//!
//! Each predicate takes the rendered byte buffer and a byte index of the
//! character following a placeholder, and returns either `-1` (do not escape)
//! or the number of bytes to skip.
//!
//! Fidelity notes:
//!
//! - `escape.IsSpace` / `escape.IsDigit` are **byte**-level (they include the
//!   raw bytes `0x85` / `0xA0`), unlike the rune-level Unicode whitespace used
//!   elsewhere; they are reproduced byte-for-byte.
//! - `getNextAsRune` / `getPrevAsRune` decode UTF-8 like Go's
//!   `utf8.DecodeRune` / `DecodeLastRune`, returning `'\0'` when no
//!   non-placeholder rune is found (Go returns rune `0`).
//! - `IsOrderedList`'s `unicode.IsDigit(prev)` is checked with ASCII digits:
//!   the subsequent byte loop only accepts ASCII digits anyway, so the two are
//!   observably identical for every input.

/// `marker.BytesMarkerEscaping[0]` — the bell character.
pub const PLACEHOLDER: u8 = 0x07;

/// `escape.IsSpace` (byte-level).
fn is_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ' | 0x85 | 0xa0)
}

/// `escape.IsDigit` (byte-level, ASCII only).
fn is_digit(b: u8) -> bool {
    b.is_ascii_digit()
}

/// `escape.getNext`
fn get_next(chars: &[u8], index: usize) -> u8 {
    let mut i = index + 1;
    while i < chars.len() {
        if chars[i] == PLACEHOLDER {
            i += 1;
            continue;
        }
        return chars[i];
    }
    0
}

/// `escape.getPrevAsRune`
fn get_prev_as_rune(chars: &[u8], index: usize) -> char {
    let mut i = index;
    while i > 0 {
        i -= 1;
        if chars[i] == PLACEHOLDER {
            continue;
        }
        let (r, _) = decode_last_rune(&chars[..i + 1]);
        return r;
    }
    '\0'
}

/// `escape.getNextAsRune`
fn get_next_as_rune(source: &[u8], index: usize) -> char {
    let mut i = index + 1;
    while i < source.len() {
        if source[i] == PLACEHOLDER {
            i += 1;
            continue;
        }
        let (r, _) = decode_rune(&source[i..]);
        return r;
    }
    '\0'
}

/// `utf8.DecodeRune`
pub(crate) fn decode_rune(s: &[u8]) -> (char, usize) {
    let Some(&b0) = s.first() else {
        return ('\u{FFFD}', 0);
    };
    if b0 < 0x80 {
        return (b0 as char, 1);
    }
    let width = if b0 & 0xe0 == 0xc0 {
        2
    } else if b0 & 0xf0 == 0xe0 {
        3
    } else if b0 & 0xf8 == 0xf0 {
        4
    } else {
        return ('\u{FFFD}', 1);
    };
    if s.len() < width {
        return ('\u{FFFD}', 1);
    }
    for &b in &s[1..width] {
        if b & 0xc0 != 0x80 {
            return ('\u{FFFD}', 1);
        }
    }
    let r = match width {
        2 => ((b0 & 0x1f) as u32) << 6 | (s[1] & 0x3f) as u32,
        3 => ((b0 & 0x0f) as u32) << 12 | ((s[1] & 0x3f) as u32) << 6 | (s[2] & 0x3f) as u32,
        _ => {
            ((b0 & 0x07) as u32) << 18
                | ((s[1] & 0x3f) as u32) << 12
                | ((s[2] & 0x3f) as u32) << 6
                | (s[3] & 0x3f) as u32
        }
    };
    match std::char::from_u32(r) {
        Some(c) => (c, width),
        None => ('\u{FFFD}', 1),
    }
}

/// `utf8.DecodeLastRune`
fn decode_last_rune(s: &[u8]) -> (char, usize) {
    if s.is_empty() {
        return ('\u{FFFD}', 0);
    }
    let mut i = s.len() - 1;
    while i > 0 && (s[i] & 0xc0) == 0x80 {
        i -= 1;
    }
    let (r, _) = decode_rune(&s[i..]);
    (r, s.len() - i)
}

/// `escape.IsItalicOrBold`
pub fn is_italic_or_bold(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'*' && chars[index] != b'_' {
        return -1;
    }
    let next = get_next_as_rune(chars, index);
    if next.is_whitespace() || next == '\0' {
        return -1;
    }
    1
}

/// `escape.IsBlockQuote`
pub fn is_block_quote(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'>' {
        return -1;
    }
    let mut i = index;
    while i > 0 {
        i -= 1;
        if chars[i] == b'\n' {
            break;
        }
        if chars[i] == PLACEHOLDER || chars[i] == b' ' {
            continue;
        }
        return -1;
    }
    1
}

/// `escape.IsAtxHeader`
pub fn is_atx_header(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'#' {
        return -1;
    }
    let mut i = index;
    while i > 0 {
        i -= 1;
        if chars[i] == b'\n' {
            break;
        }
        if chars[i] == PLACEHOLDER || chars[i] == b' ' {
            continue;
        }
        return -1;
    }

    let mut n_pound_signs = 1usize;
    let mut j = index + 1;
    while j < chars.len() {
        if chars[j] == b'#' {
            n_pound_signs += 1;
            if n_pound_signs > 6 {
                return -1;
            }
            j += 1;
            continue;
        }
        if chars[j] == PLACEHOLDER {
            j += 1;
            continue;
        }
        if chars[j] == b' ' || chars[j] == b'\t' || chars[j] == b'\n' || chars[j] == b'\r' {
            return (j - index) as i64;
        }
        return -1;
    }
    1
}

/// `escape.IsSetextHeader`
pub fn is_setext_header(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'=' && chars[index] != b'-' {
        return -1;
    }
    let mut newline_count = 0usize;
    let mut i = index;
    while i > 0 {
        i -= 1;
        if chars[i] == PLACEHOLDER || chars[i] == b' ' {
            continue;
        }
        if chars[i] == b'\n' {
            newline_count += 1;
            continue;
        }
        if newline_count == 0 {
            return -1;
        } else if newline_count == 1 {
            return 1;
        } else {
            return -1;
        }
    }
    -1
}

/// `escape.IsDivider`
pub fn is_divider(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'-' && chars[index] != b'_' && chars[index] != b'*' {
        return -1;
    }
    let mut i = index;
    while i > 0 {
        i -= 1;
        if chars[i] == b'\n' {
            break;
        }
        if chars[i] == PLACEHOLDER || chars[i] == b' ' {
            continue;
        }
        return -1;
    }

    let mut count = 1usize;
    let mut last_char = chars.len();
    let mut j = index + 1;
    while j < chars.len() {
        if chars[j] == PLACEHOLDER || chars[j] == b' ' {
            j += 1;
            continue;
        }
        if chars[j] == chars[index] {
            count += 1;
            j += 1;
            continue;
        }
        if chars[j] == b'\n' {
            last_char = j;
            break;
        }
        return -1;
    }

    if count >= 3 {
        (last_char - index) as i64
    } else {
        -1
    }
}

/// `escape.IsUnorderedList`
pub fn is_unordered_list(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'-' && chars[index] != b'*' && chars[index] != b'+' {
        return -1;
    }
    let mut i = index;
    while i > 0 {
        i -= 1;
        if chars[i] == b'\n' {
            break;
        }
        if chars[i] == b' ' || chars[i] == PLACEHOLDER {
            continue;
        }
        return -1;
    }

    let next = get_next(chars, index);
    if is_space(next) || next == 0 {
        1
    } else {
        -1
    }
}

/// `escape.IsOrderedList`
pub fn is_ordered_list(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'.' && chars[index] != b')' {
        return -1;
    }
    let prev = get_prev_as_rune(chars, index);
    if !prev.is_ascii_digit() {
        return -1;
    }
    let mut i = index;
    while i > 0 {
        i -= 1;
        if chars[i] == b'\n' {
            break;
        }
        if chars[i] == b' ' || chars[i] == PLACEHOLDER || is_digit(chars[i]) {
            continue;
        }
        return -1;
    }

    let next = get_next(chars, index);
    if is_space(next) || next == 0 {
        1
    } else {
        -1
    }
}

/// `escape.IsImageOrLink`
pub fn is_image_or_link(chars: &[u8], index: usize) -> i64 {
    if chars[index] == b'!' {
        return is_image_or_link_start_exclamation(chars, index);
    }
    if chars[index] == b'[' {
        return is_image_or_link_start_bracket(chars, index);
    }
    -1
}

fn is_image_or_link_start_exclamation(chars: &[u8], index: usize) -> i64 {
    let next_index = index + 1;
    if next_index < chars.len() && chars[next_index] == b'[' {
        return 1;
    }
    -1
}

fn is_image_or_link_start_bracket(chars: &[u8], index: usize) -> i64 {
    let mut i = index + 1;
    while i < chars.len() {
        if chars[i] == b'\n' {
            return -1;
        }
        if chars[i] == b']' {
            return 1;
        }
        i += 1;
    }
    -1
}

/// `escape.IsFencedCode`
pub fn is_fenced_code(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'`' && chars[index] != b'~' {
        return -1;
    }
    let mut i = index;
    while i > 0 {
        i -= 1;
        if chars[i] == b' ' || chars[i] == PLACEHOLDER {
            continue;
        }
        if chars[i] == b'\n' {
            break;
        }
        return -1;
    }

    let mut count = 1usize;
    let mut j = index + 1;
    while j < chars.len() {
        if chars[j] == PLACEHOLDER {
            j += 1;
            continue;
        }
        if chars[j] == b'`' || chars[j] == b'~' {
            count += 1;
            j += 1;
            continue;
        }
        break;
    }
    if count < 3 {
        return -1;
    }
    (j - index) as i64
}

/// `escape.IsInlineCode`
pub fn is_inline_code(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'`' {
        return -1;
    }
    1
}

/// `escape.IsBackslash`
pub fn is_backslash(chars: &[u8], index: usize) -> i64 {
    if chars[index] != b'\\' {
        return -1;
    }
    1
}
