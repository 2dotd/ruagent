//! Inline rendering from `fast_renderer.go`: emphasis, code spans, links,
//! footnote references, auto-links and inline LaTeX.

use std::sync::OnceLock;

use super::sgr::{trim_trailing_sgr, SgrState};
use super::{rune_width, scan_ansi_sequence, text_width, AnsiStyle, Parser};
use crate::components::latex;

const INLINE_MARKDOWN_CHARS: &str = "\\`*_~[$";
/// Markers that end auto-link detection; `_` and `\` are common in URLs.
const URL_STOP_MARKDOWN_CHARS: &str = "`*~[";

impl Parser<'_> {
    pub(crate) fn render_inline(&mut self, text: &str) -> String {
        let style = self.styles.ansi_text.clone();
        self.render_inline_with_style(text, &style)
    }

    pub(crate) fn render_inline_with_width(&mut self, text: &str) -> (String, usize) {
        let mut out = String::with_capacity(text.len() + 64);
        self.inline_sgr = SgrState::default();
        let style = self.styles.ansi_text.clone();
        let width = self.render_inline_with_style_to(&mut out, text, &style);
        (out, width)
    }

    /// Plain text after styled elements is restored to `restore` (e.g. the
    /// heading or blockquote style).
    pub(crate) fn render_inline_with_style(&mut self, text: &str, restore: &AnsiStyle) -> String {
        if text.is_empty() {
            return String::new();
        }
        let mut out = String::with_capacity(text.len() + 64);
        self.inline_sgr = SgrState::default();
        self.render_inline_with_style_to(&mut out, text, restore);
        out
    }

    fn styled(&mut self, out: &mut String, style: &AnsiStyle, text: &str) {
        let mut sgr = std::mem::take(&mut self.inline_sgr);
        sgr.render_styled(out, style, text);
        self.inline_sgr = sgr;
    }

    pub(crate) fn render_inline_with_style_to(&mut self, out: &mut String, text: &str, restore: &AnsiStyle) -> usize {
        if text.is_empty() {
            return 0;
        }
        let first_marker = index_outside_escapes(text, INLINE_MARKDOWN_CHARS);
        let first_url = find_first_url(text);
        if first_marker.is_none() && first_url.is_none() {
            self.styled(out, restore, text);
            return text_width(text);
        }
        let first_trigger = match (first_marker, first_url) {
            (Some(m), Some(u)) => m.min(u),
            (Some(m), None) => m,
            (None, Some(u)) => u,
            (None, None) => unreachable!(),
        };
        let mut width = 0;
        let mut text = text;
        if first_trigger > 0 {
            let plain = &text[..first_trigger];
            self.styled(out, restore, plain);
            width += text_width(plain);
            text = &text[first_trigger..];
        }

        let b = text.as_bytes();
        let n = b.len();
        let mut i = 0;
        while i < n {
            // LaTeX before escapes so \(...\) stays a delimiter.
            if let Some((rendered, consumed)) = render_inline_latex(&text[i..]) {
                self.styled(out, restore, &rendered);
                width += text_width(&rendered);
                i += consumed;
                continue;
            }

            // Escaped characters; an escape sequence is never escaped.
            if b[i] == b'\\' && i + 1 < n && b[i + 1] != 0x1b {
                let c = text[i + 1..].chars().next().unwrap();
                let size = c.len_utf8();
                self.styled(out, restore, &text[i + 1..i + 1 + size]);
                width += rune_width(c);
                i += 1 + size;
                continue;
            }

            if b[i] == b'`' {
                if let Some(end) = text[i + 1..].find('`') {
                    let code = &text[i + 1..i + 1 + end];
                    // Carry the parent's bold and strikethrough into the code span.
                    let mut code_style = self.styles.ansi_code.clone();
                    if restore.has_bold {
                        code_style.prefix.push_str("\x1b[1m");
                    }
                    if restore.has_strike {
                        code_style.prefix.push_str("\x1b[9m");
                    }
                    self.styled(out, &code_style, code);
                    out.push_str(&restore.prefix);
                    width += text_width(code);
                    i += 1 + end + 1;
                    continue;
                }
            }

            if i + 1 < n && ((b[i] == b'*' && b[i + 1] == b'*') || (b[i] == b'_' && b[i + 1] == b'_')) {
                let delim = &text[i..i + 2];
                if let Some(end) = text[i + 2..].find(delim) {
                    let inner = &text[i + 2..i + 2 + end];
                    if inner.starts_with('*') && inner.ends_with('*') && inner.len() >= 2 {
                        let inner_text = &inner[1..inner.len() - 1];
                        let combined = if restore.has_bold {
                            restore.with_italic()
                        } else {
                            restore.with_bold_italic()
                        };
                        width += self.render_inline_with_style_to(out, inner_text, &combined);
                    } else if restore.has_bold {
                        width += self.render_inline_with_style_to(out, inner, restore);
                    } else {
                        let combined = restore.with_bold();
                        width += self.render_inline_with_style_to(out, inner, &combined);
                    }
                    i += 2 + end + 2;
                    continue;
                }
            }

            if b[i] == b'*' || (b[i] == b'_' && !ends_with_word(&text[..i])) {
                let delim = b[i];
                let mut end = None;
                let mut j = i + 1;
                while j < n {
                    if b[j] == delim {
                        if delim == b'_' && starts_with_word(&text[j + 1..]) {
                            j += 1;
                            continue;
                        }
                        end = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(end) = end.filter(|&e| e > i + 1) {
                    let inner = &text[i + 1..end];
                    let combined = restore.with_italic();
                    width += self.render_inline_with_style_to(out, inner, &combined);
                    i = end + 1;
                    continue;
                }
            }

            if i + 1 < n && b[i] == b'~' && b[i + 1] == b'~' {
                if let Some(end) = text[i + 2..].find("~~") {
                    let inner = &text[i + 2..i + 2 + end];
                    let combined = restore.with_strikethrough();
                    width += self.render_inline_with_style_to(out, inner, &combined);
                    i += 2 + end + 2;
                    continue;
                }
            }

            if b[i] == b'[' && i + 2 < n && b[i + 1] == b'^' {
                if let Some(close) = text[i..].find(']') {
                    if close > 2 {
                        let footnote_ref = &text[i..i + close + 1];
                        let style = self.styles.ansi_footnote.clone();
                        self.styled(out, &style, footnote_ref);
                        width += text_width(footnote_ref);
                        i += close + 1;
                        continue;
                    }
                }
            }

            if b[i] == b'[' {
                if let Some(close) = find_closing_bracket(&text[i..]) {
                    if i + close + 1 < n && b[i + close + 1] == b'(' {
                        let link_text = &text[i + 1..i + close];
                        let rest = &text[i + close + 2..];
                        if let Some(close_paren) = rest.find(')') {
                            let url = &rest[..close_paren];
                            let style = if link_text != url {
                                self.styles.ansi_link_text.clone()
                            } else {
                                self.styles.ansi_link.clone()
                            };
                            write_hyperlink_start(out, url);
                            self.styled(out, &style, link_text);
                            write_hyperlink_end(out);
                            width += text_width(link_text);
                            i += close + 2 + close_paren + 1;
                            continue;
                        }
                    }
                }
            }

            // Regular characters: collect consecutive plain text.
            let mut start = i;
            let orig_start = i;
            while i < n && !is_inline_marker(b[i]) {
                if b[i] == 0x1b {
                    i = scan_ansi_sequence(text, i).0;
                    continue;
                }
                let rest = &b[i..];
                if b[i] == b'h' && (rest.starts_with(b"https://") || rest.starts_with(b"http://")) {
                    if i > start {
                        let plain = &text[start..i];
                        self.styled(out, restore, plain);
                        width += text_width(plain);
                    }
                    let mut remaining = &text[i..];
                    if let Some(next) = index_outside_escapes(remaining, URL_STOP_MARKDOWN_CHARS) {
                        remaining = &remaining[..next];
                    }
                    let url_len = find_url_end(remaining);
                    let auto_url = &text[i..i + url_len];
                    write_hyperlink_start(out, auto_url);
                    let style = self.styles.ansi_link.clone();
                    self.styled(out, &style, auto_url);
                    write_hyperlink_end(out);
                    width += text_width(auto_url);
                    i += url_len;
                    start = i;
                    continue;
                }
                i += 1;
            }
            // An unmatched marker is consumed as a literal byte (markers are ASCII).
            if i == orig_start {
                i += 1;
            }
            if i > start && start < n {
                let plain = &text[start..i];
                self.styled(out, restore, plain);
                width += text_width(plain);
            }
        }
        width
    }
}

/// OSC 8 open; styling embedded in the displayed URL is not part of the target.
pub(crate) fn write_hyperlink_start(b: &mut String, url: &str) {
    b.push_str("\x1b]8;;");
    b.push_str(&super::sanitize::strip_escapes(url, false));
    b.push('\x07');
}

pub(crate) fn write_hyperlink_end(b: &mut String) {
    b.push_str("\x1b]8;;\x07");
}

/// Length of a URL at the start of `s`, excluding trailing punctuation and
/// an unmatched closing parenthesis. Embedded escapes are part of the URL.
pub(crate) fn find_url_end(s: &str) -> usize {
    let b = s.as_bytes();
    let mut i = 0;
    let mut depth = 0;
    while i < b.len() {
        let c = b[i];
        if c == 0x1b {
            i = scan_ansi_sequence(s, i).0;
            continue;
        }
        if c <= b' ' {
            break;
        }
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            if depth > 0 {
                depth -= 1;
            } else {
                break;
            }
        }
        i += 1;
    }
    while i > 0 {
        let v = trim_trailing_sgr(&s[..i]);
        match v.as_bytes().last() {
            Some(c) if b".,;:!?".contains(c) => i = v.len() - 1,
            _ => break,
        }
    }
    i
}

pub(crate) fn find_closing_bracket(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    let mut depth = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            0x1b => {
                i = scan_ansi_sequence(text, i).0;
                continue;
            }
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// First byte of `chars` outside ANSI escape sequences.
pub(crate) fn index_outside_escapes(text: &str, chars: &str) -> Option<usize> {
    let b = text.as_bytes();
    let set = chars.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == 0x1b {
            i = scan_ansi_sequence(text, i).0;
            continue;
        }
        if set.contains(&b[i]) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn ends_with_word(s: &str) -> bool {
    trim_trailing_sgr(s).as_bytes().last().is_some_and(|&c| is_word(c))
}

fn starts_with_word(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] == 0x1b {
        i = scan_ansi_sequence(s, i).0;
    }
    i < b.len() && is_word(b[i])
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// Index of the first "https://" or "http://".
pub(crate) fn find_first_url(s: &str) -> Option<usize> {
    if !s.contains('h') {
        return None;
    }
    match (s.find("https://"), s.find("http://")) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn is_inline_marker(b: u8) -> bool {
    matches!(b, b'\\' | b'`' | b'*' | b'_' | b'~' | b'[' | b'$')
}

/// Go `unicode.IsSpace(rune(byte))`: includes the Latin-1 bytes 0x85/0xA0.
fn is_space_byte(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ' | 0x85 | 0xa0)
}

/// Recognizes inline math at the start of `source`; returns the rendered
/// text and the bytes consumed. Unclosed delimiters that look like math
/// being streamed are swallowed whole.
pub(crate) fn render_inline_latex(source: &str) -> Option<(String, usize)> {
    let b = source.as_bytes();
    let (opening, closing) = if source.starts_with("\\(") {
        ("\\(", "\\)")
    } else if source.starts_with("\\[") {
        ("\\[", "\\]")
    } else if source.starts_with("$$") {
        ("$$", "$$")
    } else if source.starts_with('$') && (b.len() == 1 || !is_space_byte(b[1])) {
        ("$", "$")
    } else {
        return None;
    };

    let Some(end) = find_unescaped_delimiter(source, closing, opening.len()) else {
        let pending = &source[opening.len()..];
        if looks_like_pending_math(pending) && !contains_markdown_formatting(pending) {
            return Some((source.to_string(), source.len()));
        }
        return None;
    };
    let inner = &source[opening.len()..end];
    if inner.is_empty() || inner.contains('\n') {
        return None;
    }
    if opening == "$" {
        let after = &source[end + 1..];
        let last = *inner.as_bytes().last().unwrap();
        if is_space_byte(last) || after.as_bytes().first().is_some_and(u8::is_ascii_digit) || inner.contains('`') {
            return None;
        }
        if shell_variable_math(inner, after) {
            return None;
        }
    }
    let raw_len = end + closing.len();
    match latex::render(inner, false) {
        Some(rendered) => Some((rendered, raw_len)),
        None => Some((source[..raw_len].to_string(), raw_len)),
    }
}

fn find_unescaped_delimiter(source: &str, delimiter: &str, start: usize) -> Option<usize> {
    let b = source.as_bytes();
    let mut offset = start;
    while offset + delimiter.len() <= b.len() {
        // Delimiters are ASCII, so byte search cannot split a char.
        let relative = memfind(&b[offset..], delimiter.as_bytes())?;
        let index = offset + relative;
        let backslashes = b[..index].iter().rev().take_while(|&&c| c == b'\\').count();
        if backslashes % 2 == 0 {
            return Some(index);
        }
        offset = index + delimiter.len();
    }
    None
}

fn memfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn contains_markdown_formatting(s: &str) -> bool {
    s.contains("**") || s.contains("__") || s.contains("~~") || s.contains('`')
}

fn looks_like_pending_math(s: &str) -> bool {
    s.contains([
        '_', '^', '=', '+', '*', '/', '<', '>', '(', ')', '[', '|', '±', '≤', '≥', '≠', '≈', '∈', '→', '⇒', '∞', '∫',
        '∑', '√', '-',
    ]) || s.contains('\\')
}

fn is_nd(c: char) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    c.is_ascii_digit()
        || (!c.is_ascii() && RE.get_or_init(|| regex::Regex::new(r"^\p{Nd}$").unwrap()).is_match(c.encode_utf8(&mut [0; 4])))
}

/// `$HOME` style shell variables are not math.
fn shell_variable_math(inner: &str, after: &str) -> bool {
    let first = inner.as_bytes()[0];
    if !first.is_ascii_uppercase() && first != b'_' {
        return false;
    }
    if !inner.chars().all(|r| r.is_uppercase() || is_nd(r) || r == '_') {
        return false;
    }
    after
        .as_bytes()
        .first()
        .is_some_and(|&c| (c as char).is_alphabetic() || c == b'_')
}
