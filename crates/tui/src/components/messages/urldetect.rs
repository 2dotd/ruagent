//! Port of `urldetect.go`: OSC 8 and visible URL detection, hover underline.

use std::collections::HashMap;

use crate::ansi;
use crate::lipgloss::Style;

use super::lineutil::style_line_segment;
use super::Model;

pub(crate) fn underline_style() -> Style {
    Style::default().underline(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HoveredURL {
    pub line: usize,
    pub start_col: usize,
    pub end_col: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct UrlSpanCache {
    spans: HashMap<usize, Vec<UrlSpan>>,
}

impl UrlSpanCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn get(&mut self, line: usize, rendered_line: &str) -> Vec<UrlSpan> {
        if let Some(spans) = self.spans.get(&line) {
            return spans.clone();
        }
        let spans = find_all_url_spans(rendered_line);
        self.spans.insert(line, spans.clone());
        spans
    }

    pub(crate) fn clear(&mut self) {
        self.spans.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UrlSpan {
    pub url: String,
    pub start_col: usize,
    pub end_col: usize,
}

#[cfg(test)]
pub(crate) fn url_at_position(rendered_line: &str, col: usize) -> String {
    if rendered_line.is_empty() {
        return String::new();
    }
    for span in find_all_url_spans(rendered_line) {
        if col >= span.start_col && col < span.end_col {
            return span.url;
        }
    }
    String::new()
}

fn rune_width(c: char) -> usize {
    let mut buf = [0u8; 4];
    ansi::string_width(c.encode_utf8(&mut buf))
}

pub(crate) fn extract_osc8_links(rendered_line: &str) -> Vec<UrlSpan> {
    let mut spans = Vec::new();
    let s = rendered_line;
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut display_col = 0usize;
    let mut i = 0usize;

    while i < len {
        if i + 4 < len
            && bytes[i] == 0x1b
            && bytes[i + 1] == b']'
            && bytes[i + 2] == b'8'
            && bytes[i + 3] == b';'
        {
            let mut j = i + 4;
            while j < len && bytes[j] != b';' && bytes[j] != 0x07 {
                j += 1;
            }
            if j < len && bytes[j] == b';' {
                j += 1;
                let url_start = j;
                while j < len {
                    if bytes[j] == 0x07 {
                        break;
                    }
                    if bytes[j] == 0x1b && j + 1 < len && bytes[j + 1] == b'\\' {
                        break;
                    }
                    j += 1;
                }
                let url = s[url_start..j].to_string();
                if j < len && bytes[j] == 0x07 {
                    j += 1;
                } else if j + 1 < len && bytes[j] == 0x1b && bytes[j + 1] == b'\\' {
                    j += 2;
                }
                i = j;
                if url.is_empty() {
                    continue;
                }
                let text_start_col = display_col;
                while i < len {
                    if i + 4 < len
                        && bytes[i] == 0x1b
                        && bytes[i + 1] == b']'
                        && bytes[i + 2] == b'8'
                        && bytes[i + 3] == b';'
                    {
                        let mut k = i + 4;
                        while k < len && bytes[k] != b';' && bytes[k] != 0x07 {
                            k += 1;
                        }
                        if k < len && bytes[k] == b';' {
                            k += 1;
                        }
                        while k < len {
                            if bytes[k] == 0x07 {
                                k += 1;
                                break;
                            }
                            if bytes[k] == 0x1b && k + 1 < len && bytes[k + 1] == b'\\' {
                                k += 2;
                                break;
                            }
                            k += 1;
                        }
                        i = k;
                        break;
                    }
                    if bytes[i] == 0x1b && i + 1 < len && bytes[i + 1] == b'[' {
                        i += 2;
                        while i < len && !(b'@'..=b'~').contains(&bytes[i]) {
                            i += 1;
                        }
                        if i < len {
                            i += 1;
                        }
                        continue;
                    }
                    let Some(ch) = s[i..].chars().next() else {
                        break;
                    };
                    display_col += rune_width(ch);
                    i += ch.len_utf8();
                }
                if display_col > text_start_col {
                    spans.push(UrlSpan {
                        url,
                        start_col: text_start_col,
                        end_col: display_col,
                    });
                }
                continue;
            }
            i = j;
            continue;
        }
        if bytes[i] == 0x1b && i + 1 < len && bytes[i + 1] == b'[' {
            i += 2;
            while i < len && !(b'@'..=b'~').contains(&bytes[i]) {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }
        if bytes[i] == 0x1b && i + 1 < len && bytes[i + 1] == b']' {
            i += 2;
            while i < len {
                if bytes[i] == 0x07 {
                    i += 1;
                    break;
                }
                if bytes[i] == 0x1b && i + 1 < len && bytes[i + 1] == b'\\' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        display_col += rune_width(ch);
        i += ch.len_utf8();
    }
    spans
}

pub(crate) fn find_all_url_spans(rendered_line: &str) -> Vec<UrlSpan> {
    let osc8_spans = extract_osc8_links(rendered_line);
    let plain_line = ansi::strip(rendered_line);
    let visible_spans = find_url_spans(&plain_line);
    if osc8_spans.is_empty() {
        return visible_spans;
    }
    if visible_spans.is_empty() {
        return osc8_spans;
    }
    let mut merged = osc8_spans.clone();
    for vs in visible_spans {
        let overlaps = osc8_spans
            .iter()
            .any(|os| vs.start_col < os.end_col && vs.end_col > os.start_col);
        if !overlaps {
            merged.push(vs);
        }
    }
    merged
}

pub(crate) fn find_url_spans(text: &str) -> Vec<UrlSpan> {
    let mut spans = Vec::new();
    let runes: Vec<char> = text.chars().collect();
    let n = runes.len();
    let mut i = 0usize;
    while i < n {
        let prefix_len = if has_rune_prefix(&runes[i..], "https://") {
            "https://".len()
        } else if has_rune_prefix(&runes[i..], "http://") {
            "http://".len()
        } else {
            i += 1;
            continue;
        };
        if i > 0 && is_url_word_char(runes[i - 1]) {
            i += 1;
            continue;
        }
        let url_start = i;
        let mut j = i + prefix_len;
        while j < n && is_url_char(runes[j]) {
            j += 1;
        }
        while j > url_start + prefix_len && is_trailing_punct(runes[j - 1]) {
            j -= 1;
        }
        let url: String = runes[url_start..j].iter().collect();
        let url = balance_parens(&url);
        let url_len = url.chars().count();
        j = url_start + url_len;
        let start_col: usize = runes[..url_start].iter().map(|&r| rune_width(r)).sum();
        let end_col: usize = runes[..j].iter().map(|&r| rune_width(r)).sum();
        spans.push(UrlSpan {
            url,
            start_col,
            end_col,
        });
        i = j;
    }
    spans
}

pub(crate) fn has_rune_prefix(runes: &[char], prefix: &str) -> bool {
    if runes.len() < prefix.len() {
        return false;
    }
    prefix.chars().enumerate().all(|(k, c)| runes[k] == c)
}

pub(crate) fn is_url_char(r: char) -> bool {
    if r <= ' ' || matches!(r, '"' | '<' | '>' | '{' | '}' | '|' | '\\' | '^' | '`') {
        return false;
    }
    true
}

pub(crate) fn is_url_word_char(r: char) -> bool {
    r.is_ascii_alphanumeric()
}

pub(crate) fn is_trailing_punct(r: char) -> bool {
    matches!(r, '.' | ',' | ';' | ':' | '!' | '?')
}

pub(crate) fn balance_parens(url: &str) -> String {
    if !url.ends_with(')') {
        return url.to_string();
    }
    let open = url.matches('(').count();
    if url.matches(')').count() > open {
        return url[..url.len() - 1].to_string();
    }
    url.to_string()
}

impl Model {
    pub(crate) fn url_at(&mut self, line: isize, col: usize) -> String {
        self.update_scroll_state();
        if line < 0 || line as usize >= self.total_height {
            return String::new();
        }
        let line = line as usize;
        let rendered = self.rendered_line(line as isize);
        for span in self.url_spans.get(line, &rendered) {
            if col >= span.start_col && col < span.end_col {
                return span.url;
            }
        }
        String::new()
    }

    pub(crate) fn update_hovered_url(&mut self, line: isize, col: usize) {
        self.update_scroll_state();
        if line >= 0 && (line as usize) < self.total_height {
            let line_u = line as usize;
            let rendered = self.rendered_line(line_u as isize);
            for span in self.url_spans.get(line_u, &rendered) {
                if col >= span.start_col && col < span.end_col {
                    let new_hover = HoveredURL {
                        line: line_u,
                        start_col: span.start_col,
                        end_col: span.end_col,
                    };
                    if self.hovered_url != Some(new_hover) {
                        self.hovered_url = Some(new_hover);
                        self.invalidate_view();
                    }
                    return;
                }
            }
        }
        if self.hovered_url.is_some() {
            self.hovered_url = None;
            self.invalidate_view();
        }
    }

    pub(crate) fn apply_url_underline(
        &self,
        lines: Vec<String>,
        viewport_start_line: usize,
    ) -> Vec<String> {
        let Some(hover) = self.hovered_url else {
            return lines;
        };
        if hover.line < viewport_start_line {
            return lines;
        }
        let view_idx = hover.line - viewport_start_line;
        if view_idx >= lines.len() {
            return lines;
        }
        let mut result = lines;
        result[view_idx] = style_line_segment(
            &result[view_idx],
            hover.start_col,
            hover.end_col,
            &underline_style(),
        );
        result
    }
}
