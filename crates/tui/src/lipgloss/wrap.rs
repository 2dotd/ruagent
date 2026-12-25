//! `lipgloss.Wrap` = `x/ansi.Wrap` followed by a `WrapWriter` that closes
//! and reopens active SGR styles around inserted newlines.

use crate::ansi::{escape_len, first_grapheme_cluster};

const NBSP: char = '\u{00A0}';

/// `lipgloss.Wrap(s, width, breakpoints)`.
pub fn wrap(s: &str, width: usize, breakpoints: &str) -> String {
    reopen_styles(&ansi_wrap(s, width, breakpoints))
}

/// Port of `x/ansi.Wrap` (GraphemeWidth method).
pub fn ansi_wrap(s: &str, limit: usize, breakpoints: &str) -> String {
    if limit < 1 {
        return s.to_string();
    }
    let mut w = Wrapper {
        limit,
        buf: String::new(),
        word: String::new(),
        space: String::new(),
        space_width: 0,
        cur_width: 0,
        word_len: 0,
    };
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if let Some(n) = escape_len(b, i) {
            w.word.push_str(&s[i..i + n]);
            i += n;
            continue;
        }
        let c = b[i];
        if !c.is_ascii() {
            let (cluster, width) = first_grapheme_cluster(&s[i..]);
            i += cluster.len().max(1);
            let r = cluster.chars().next().unwrap_or('\u{FFFD}');
            if r.is_whitespace() && r != NBSP {
                w.add_word();
                w.space.push(r);
                w.space_width += width;
            } else if cluster.chars().any(|c| breakpoints.contains(c)) {
                w.add_space();
                if w.cur_width + w.word_len + width > limit {
                    w.word.push_str(cluster);
                    w.word_len += width;
                } else {
                    w.add_word();
                    w.buf.push_str(cluster);
                    w.cur_width += width;
                }
            } else {
                if w.word_len + width > limit {
                    w.add_word();
                }
                w.word.push_str(cluster);
                w.word_len += width;
                if w.cur_width + w.word_len + w.space_width > limit {
                    w.add_newline();
                }
                if w.word_len == limit {
                    w.add_word();
                }
            }
            continue;
        }

        let r = c as char;
        if r == '\n' {
            if w.word_len == 0 {
                w.flush_trailing_space();
            }
            w.add_word();
            w.add_newline();
        } else if r.is_ascii_whitespace() || r == '\x0b' {
            w.add_word();
            w.space.push(r);
            w.space_width += 1;
        } else if r == '-' || breakpoints.contains(r) {
            w.add_space();
            if w.cur_width + w.word_len >= limit {
                w.word.push(r);
                w.word_len += 1;
            } else {
                w.add_word();
                w.buf.push(r);
                w.cur_width += 1;
            }
        } else {
            if w.cur_width == limit {
                w.add_newline();
            }
            w.word.push(r);
            w.word_len += 1;
            if w.word_len == limit {
                w.add_word();
            }
            if w.cur_width + w.word_len + w.space_width > limit {
                w.add_newline();
            }
        }
        i += 1;
    }
    if w.word_len == 0 {
        w.flush_trailing_space();
    }
    w.add_word();
    w.buf
}

struct Wrapper {
    limit: usize,
    buf: String,
    word: String,
    space: String,
    space_width: usize,
    cur_width: usize,
    word_len: usize,
}

impl Wrapper {
    fn add_space(&mut self) {
        if self.space_width == 0 && self.space.is_empty() {
            return;
        }
        self.cur_width += self.space_width;
        self.buf.push_str(&self.space);
        self.space.clear();
        self.space_width = 0;
    }

    fn add_word(&mut self) {
        if self.word.is_empty() {
            return;
        }
        self.add_space();
        self.cur_width += self.word_len;
        self.buf.push_str(&self.word);
        self.word.clear();
        self.word_len = 0;
    }

    fn add_newline(&mut self) {
        self.buf.push('\n');
        self.cur_width = 0;
        self.space.clear();
        self.space_width = 0;
    }

    fn flush_trailing_space(&mut self) {
        if self.cur_width + self.space_width > self.limit {
            self.cur_width = 0;
        } else {
            self.buf.push_str(&self.space);
        }
        self.space.clear();
        self.space_width = 0;
    }
}

/// Simplified `WrapWriter`: replays the SGR sequences seen since the last
/// reset after each newline. Go re-serialises the pen state instead, so the
/// bytes differ (not the visible result) when styles span a wrap.
fn reopen_styles(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    let mut pen = String::new();
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if let Some(n) = escape_len(b, i) {
            let seq = &s[i..i + n];
            if seq.starts_with("\x1b[") && seq.ends_with('m') {
                let params = &seq[2..seq.len() - 1];
                if params.is_empty() || params == "0" {
                    pen.clear();
                } else {
                    pen.push_str(seq);
                }
            }
            i += n;
            continue;
        }
        if b[i] == b'\n' {
            out.push_str(&s[start..i]);
            if !pen.is_empty() {
                out.push_str("\x1b[m");
            }
            out.push('\n');
            out.push_str(&pen);
            start = i + 1;
        }
        i += 1;
    }
    out.push_str(&s[start..]);
    if !pen.is_empty() {
        out.push_str("\x1b[m");
    }
    out
}
