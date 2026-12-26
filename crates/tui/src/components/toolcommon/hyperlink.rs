//! Port of `pkg/tui/components/toolcommon/hyperlink.go`.

use crate::ansi;

/// Go's `urlRuneSpan`: a URL detected in a line, with its rune-index
/// range.
pub(crate) struct UrlRuneSpan {
    pub url: String,
    pub start: usize,
    pub end: usize, // exclusive
}

/// Go's `findURLRuneSpans`: finds http(s):// URLs in a line and returns
/// their rune ranges. Matching mirrors the plain-text URL detection used
/// for click handling (`pkg/tui/components/messages/urldetect.go`), so
/// emitted OSC 8 destinations agree with what detection finds on an
/// unwrapped line.
pub(crate) fn find_url_rune_spans(runes: &[char]) -> Vec<UrlRuneSpan> {
    let mut spans: Vec<UrlRuneSpan> = Vec::new();
    let n = runes.len();

    let mut i = 0;
    while i < n {
        if runes[i] != 'h' {
            i += 1;
            continue;
        }
        let remaining: String = runes[i..].iter().collect();
        let prefix_len = if remaining.starts_with("https://") {
            "https://".len()
        } else if remaining.starts_with("http://") {
            "http://".len()
        } else {
            i += 1;
            continue;
        };

        // Must not be preceded by a word character (avoid matching mid-word)
        if i > 0 && is_url_word_rune(runes[i - 1]) {
            i += 1;
            continue;
        }

        let mut j = i + prefix_len;
        while j < n && is_url_rune(runes[j]) {
            j += 1;
        }
        // Strip common trailing punctuation that's unlikely part of the URL
        while j > i + prefix_len && is_trailing_url_punct(runes[j - 1]) {
            j -= 1;
        }
        // Strip a trailing ')' only if unmatched, e.g. "(https://example.com)"
        if has_unbalanced_close_paren(&runes[i..j]) {
            j -= 1;
        }

        spans.push(UrlRuneSpan {
            url: runes[i..j].iter().collect(),
            start: i,
            end: j,
        });
        i = j;
    }
    spans
}

/// Go's `writeChunkWithHyperlinks`: writes runes[start:end] to `b`,
/// wrapping every part that overlaps a URL span in an OSC 8 hyperlink to
/// the span's full URL. Wrapping can split a URL across lines; linking
/// each visible fragment keeps the complete destination clickable
/// everywhere.
pub(crate) fn write_chunk_with_hyperlinks(
    b: &mut String,
    runes: &[char],
    start: usize,
    end: usize,
    spans: &[UrlRuneSpan],
) {
    let mut pos = start;
    for span in spans {
        if span.end <= pos || span.start >= end {
            continue;
        }
        let from = span.start.max(pos);
        let to = span.end.min(end);
        b.extend(runes[pos..from].iter());
        b.push_str(&ansi::set_hyperlink(&span.url, &[]));
        b.extend(runes[from..to].iter());
        b.push_str(&ansi::reset_hyperlink(&[]));
        pos = to;
    }
    b.extend(runes[pos..end].iter());
}

/// Go's `hasUnbalancedCloseParen`.
pub(crate) fn has_unbalanced_close_paren(url: &[char]) -> bool {
    if url.is_empty() || *url.last().unwrap() != ')' {
        return false;
    }
    let mut open = 0;
    let mut closed = 0;
    for r in url {
        match r {
            '(' => open += 1,
            ')' => closed += 1,
            _ => {}
        }
    }
    closed > open
}

/// Go's `isURLRune`.
pub(crate) fn is_url_rune(r: char) -> bool {
    !(r <= ' '
        || matches!(r, '"' | '<' | '>' | '{' | '}' | '|' | '\\' | '^' | '`'))
}

/// Go's `isURLWordRune`.
pub(crate) fn is_url_word_rune(r: char) -> bool {
    r.is_ascii_alphanumeric()
}

/// Go's `isTrailingURLPunct`.
pub(crate) fn is_trailing_url_punct(r: char) -> bool {
    matches!(r, '.' | ',' | ';' | ':' | '!' | '?')
}