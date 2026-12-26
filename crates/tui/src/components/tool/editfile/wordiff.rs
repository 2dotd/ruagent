//! Port of `pkg/tui/components/tool/editfile/wordiff.go` (tokenizer
//! slice): splits a line into word/whitespace/punctuation runs so
//! word-level diffs highlight natural edit boundaries instead of the
//! rune boundaries a plain rune diff would produce.
//!
//! Tokens are sliced from the source instead of being re-encoded, so the
//! token stream stays byte-identical to the line — segment offsets must
//! line up with the text the future word-emphasis applier slices.

/// Go's `kindIdent` / `kindSpace` / `kindOther` (`iota` in wordiff.go).
const KIND_IDENT: i32 = 0;
const KIND_SPACE: i32 = 1;
const KIND_OTHER: i32 = 2;

/// Go's `tokenizeForWordDiff` (wordiff.go:31-66). An empty line yields no
/// tokens (Go: nil). Identifier and whitespace runs are coalesced; every
/// other rune is emitted alone so a lone added bracket or comma shows up
/// as a precise highlight.
pub fn tokenize_for_word_diff(line: &str) -> Vec<String> {
    if line.is_empty() {
        return Vec::new();
    }

    let mut tokens = Vec::new();
    let mut start = 0;
    let mut current_kind = -1;

    // Byte offsets of each rune; `&str` guarantees valid UTF-8, so this
    // walk matches Go's `utf8.DecodeRuneInString` iteration.
    for (i, r) in line.char_indices() {
        let k = rune_kind(r);
        if k != current_kind || (k != KIND_IDENT && k != KIND_SPACE) {
            if i > start {
                tokens.push(line[start..i].to_owned());
            }
            start = i;
            current_kind = k;
        }
    }
    if start < line.len() {
        tokens.push(line[start..].to_owned());
    }

    tokens
}

/// Go's `runeKind` (wordiff.go:68-84). Deviation: Go's `unicode.IsLetter`
/// / `unicode.IsDigit` map onto Rust's `is_alphabetic` / `is_numeric`,
/// which are slightly broader (letter/other numerals); ASCII identifier
/// characters behave identically.
fn rune_kind(r: char) -> i32 {
    if r.is_alphabetic() || r.is_numeric() || r == '_' {
        KIND_IDENT
    } else if r.is_whitespace() {
        KIND_SPACE
    } else {
        KIND_OTHER
    }
}