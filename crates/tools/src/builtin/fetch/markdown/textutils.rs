//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2/internal/textutils`
//! — the whitespace / line / fence helpers used by the commonmark renderers
//! (`codefence.go`, `collapse_code.go`, `consecutive_newlines.go`,
//! `delimiter.go`, `escape_multiline.go`, `prefix_lines.go`, `quote.go`,
//! `surrounding_spaces.go`).
//!
//! Fidelity notes:
//!
//! - Go's `bytes.TrimSpace` / `TrimLeftFunc` / `TrimRightFunc` return a nil
//!   slice exactly when the result is empty, so every `== nil` check upstream
//!   becomes an `is_empty()` check here.
//! - Rune-level whitespace trims use `unicode.IsSpace`, which is identical to
//!   Rust's `char::is_whitespace` (the Unicode White_Space property), so the
//!   trims go through `str` methods on the (always valid) UTF-8 buffer.
//! - `bytes.Split` never yields nil elements, so [`split_bytes`] always
//!   returns at least one (possibly empty) part.

/// Byte index just past the leading run of Unicode-whitespace runes.
pub fn trim_left_spaces(s: &[u8]) -> &[u8] {
    let st = match std::str::from_utf8(s) {
        Ok(st) => st,
        Err(_) => return s,
    };
    let trimmed = st.trim_start();
    let removed = st.len() - trimmed.len();
    &s[removed..]
}

/// Byte index up to the trailing run of Unicode-whitespace runes.
pub fn trim_right_spaces(s: &[u8]) -> &[u8] {
    let st = match std::str::from_utf8(s) {
        Ok(st) => st,
        Err(_) => return s,
    };
    let trimmed = st.trim_end();
    let removed = st.len() - trimmed.len();
    &s[..s.len() - removed]
}

/// Go `bytes.TrimSpace`.
pub fn trim_space(s: &[u8]) -> &[u8] {
    let st = match std::str::from_utf8(s) {
        Ok(st) => st,
        Err(_) => return s,
    };
    let start_trimmed = st.trim_start();
    let end_trimmed = st.trim_end();
    let leading = st.len() - start_trimmed.len();
    let trailing = st.len() - end_trimmed.len();
    let end = s.len().saturating_sub(trailing);
    let start = leading.min(end);
    &s[start..end]
}

/// Go `textutils.SurroundingSpaces`: split `content` into
/// `(leading_space, core, trailing_space)` around Unicode whitespace.
pub fn surrounding_spaces(content: &[u8]) -> (&[u8], &[u8], &[u8]) {
    let right_trimmed = trim_right_spaces(content);
    let right_extra = &content[right_trimmed.len()..];
    let trimmed = trim_left_spaces(right_trimmed);
    let left_extra = &content[0..right_trimmed.len() - trimmed.len()];
    (left_extra, trimmed, right_extra)
}

/// Go `bytes.Split` on a single-byte separator. Never returns an empty vec.
pub fn split_bytes(s: &[u8], sep: u8) -> Vec<&[u8]> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, &b) in s.iter().enumerate() {
        if b == sep {
            parts.push(&s[start..i]);
            start = i + 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

fn has_suffix(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && &hay[hay.len() - needle.len()..] == needle
}

/// Go `bytes.ReplaceAll`.
pub fn replace_all_bytes(hay: &mut Vec<u8>, from: &[u8], to: &[u8]) {
    if from.is_empty() || from == to {
        return;
    }
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if i + from.len() <= hay.len() && &hay[i..i + from.len()] == from {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    *hay = out;
}

/// Go `textutils.CalculateCodeFenceOccurrences`.
pub fn calculate_code_fence_occurrences(fence_char: char, content: &str) -> usize {
    let mut occurrences: Vec<usize> = Vec::new();
    let mut chars_together = 0usize;
    for ch in content.chars() {
        if ch == fence_char {
            chars_together += 1;
        } else if chars_together != 0 {
            occurrences.push(chars_together);
            chars_together = 0;
        }
    }
    if chars_together != 0 {
        occurrences.push(chars_together);
    }
    find_max(&occurrences)
}

fn find_max(a: &[usize]) -> usize {
    match a.first() {
        None => 0,
        Some(&first) => {
            let mut max = first;
            for &value in a {
                if value > max {
                    max = value;
                }
            }
            max
        }
    }
}

/// Go `textutils.CalculateCodeFence`.
pub fn calculate_code_fence(fence_char: char, content: &str) -> String {
    let mut repeat = calculate_code_fence_occurrences(fence_char, content) + 1;
    if repeat < 3 {
        repeat = 3;
    }
    std::iter::repeat_n(fence_char, repeat).collect()
}

/// Go `textutils.CollapseInlineCodeContent`. Byte-wise, matching Go's
/// `for _, char := range content` over a `[]byte` (which yields bytes).
pub fn collapse_inline_code_content(content: &[u8]) -> Vec<u8> {
    let mut c = content.to_vec();
    for b in c.iter_mut() {
        if *b == b'\n' || *b == b'\t' {
            *b = b' ';
        }
    }
    let trimmed = trim_space(&c).to_vec();

    let mut out = Vec::with_capacity(trimmed.len());
    let mut count = 0usize;
    for &b in &trimmed {
        if b == b' ' {
            count += 1;
        } else {
            count = 0;
        }
        if count > 1 {
            continue;
        }
        out.push(b);
    }
    out
}

/// Go `textutils.TrimUnnecessaryHardLineBreaks`.
pub fn trim_unnecessary_hard_line_breaks(content: &[u8]) -> Vec<u8> {
    let mut out = content.to_vec();
    replace_all_bytes(&mut out, b"  \n\n", b"\n\n");
    replace_all_bytes(&mut out, b"  \n  \n", b"\n\n");
    replace_all_bytes(&mut out, b"  \n \n", b"\n\n");
    out
}

/// Go `textutils.TrimConsecutiveNewlines`. Collapses runs of 3+ newlines to
/// 2, preserving up to 2 newlines with their preceding spaces. Byte-wise is
/// equivalent to Go's rune loop because only `\n` and `' '` are special.
pub fn trim_consecutive_newlines(input: &[u8]) -> Vec<u8> {
    let mut result: Vec<u8> = Vec::new();
    let mut newline_count = 0i32;
    let mut space_buffer: Vec<u8> = Vec::new();

    for &b in input {
        if b == b'\n' {
            newline_count += 1;
            if newline_count <= 2 {
                result.extend_from_slice(&space_buffer);
                result.push(b'\n');
                space_buffer.clear();
            } else {
                space_buffer.clear();
            }
        } else if b == b' ' {
            space_buffer.push(b' ');
        } else {
            newline_count = 0;
            result.extend_from_slice(&space_buffer);
            result.push(b);
            space_buffer.clear();
        }
    }
    result.extend_from_slice(&space_buffer);
    result
}

/// Go `textutils.DelimiterForEveryLine`.
pub fn delimiter_for_every_line(text: &[u8], delimiter: &[u8]) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    let lines = split_bytes(text, b'\n');
    for (i, line) in lines.iter().enumerate() {
        let (left_extra, trimmed, right_extra) = surrounding_spaces(line);
        if trimmed.is_empty() {
            buf.extend_from_slice(left_extra);
            buf.extend_from_slice(right_extra);
        } else {
            buf.extend_from_slice(left_extra);
            buf.extend_from_slice(delimiter);
            buf.extend_from_slice(trimmed);
            buf.extend_from_slice(delimiter);
            buf.extend_from_slice(right_extra);
        }
        if i + 1 < lines.len() {
            buf.push(b'\n');
        }
    }
    buf
}

/// Go `textutils.EscapeMultiLine`.
pub fn escape_multiline(content: &[u8]) -> Vec<u8> {
    let parts = split_bytes(content, b'\n');
    if parts.len() == 1 {
        return content.to_vec();
    }

    let mut output: Vec<u8> = Vec::with_capacity(content.len());
    for (i, part) in parts.iter().enumerate() {
        let trimmed_left = trim_left_spaces(part);
        if trimmed_left.is_empty() {
            // A blank line would interrupt the link, so escape it.
            output.extend_from_slice(br"\\\n");
            continue;
        }
        let is_last = i + 1 == parts.len();
        if is_last {
            output.extend_from_slice(trimmed_left);
            continue;
        }
        if has_suffix(trimmed_left, b"  ") {
            output.extend_from_slice(trimmed_left);
            output.push(b'\n');
        } else {
            output.extend_from_slice(trimmed_left);
            output.extend_from_slice(b"  \n");
        }
    }
    output
}

/// Go `textutils.PrefixLines`.
pub fn prefix_lines(source: &[u8], repl: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(source.len() + repl.len());
    out.extend_from_slice(repl);
    for &b in source {
        out.push(b);
        if b == b'\n' {
            out.extend_from_slice(repl);
        }
    }
    out
}

/// Go `textutils.SurroundBy`.
fn surround_by(content: &[u8], chars: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(chars.len() + content.len() + chars.len());
    out.extend_from_slice(chars);
    out.extend_from_slice(content);
    out.extend_from_slice(chars);
    out
}

/// Go `textutils.SurroundByQuotes`. Returns empty for empty content (Go nil).
pub fn surround_by_quotes(content: &[u8]) -> Vec<u8> {
    if content.is_empty() {
        return Vec::new();
    }
    let contains_double_quote = content.contains(&b'"');
    let contains_single_quote = content.contains(&b'\'');

    if contains_double_quote && contains_single_quote {
        let mut escaped = content.to_vec();
        replace_all_bytes(&mut escaped, b"\"", b"\\\"");
        return surround_by(&escaped, b"\"");
    }
    if contains_double_quote {
        return surround_by(content, b"'");
    }
    surround_by(content, b"\"")
}
