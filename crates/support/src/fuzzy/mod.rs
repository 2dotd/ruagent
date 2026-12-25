//! Fuzzy scoring of text against a pattern, with fzf's FuzzyMatchV2.
//!
//! Port of docker-agent `pkg/fuzzy` (fuzzy.go, fzfalgo/, fzfutil/ — the
//! algorithm extracted from fzf v0.74.4 `src/algo` and `src/util`; MIT,
//! Copyright (c) 2013-2026 Junegunn Choi). The Go package keeps fzfalgo and
//! fzfutil as separate importable packages; the module tree mirrors that.
//!
//! Deviations from the Go original are documented in docs/port/support.md;
//! the short version: the matcher's configuration is an explicit
//! [`fzfalgo::Tables`] value instead of package-level mutable state, and
//! Rust's Unicode properties diverge from Go's, so the exact Go tables are
//! embedded in [`unicodetables`] rather than calling into `char::` methods.

pub mod fzfalgo;
pub mod fzfutil;

mod unicodetables;

#[cfg(test)]
mod tests;

use fzfalgo::{Tables, fuzzy_match_v2};

/// `fuzzy.Score` (fuzzy.go): runs a case-insensitive, normalizing, forward
/// FuzzyMatchV2 of `pattern` over `text` and reports the score and whether
/// the pattern matched. Callers must lowercase `pattern` themselves; an
/// empty pattern matches with score 0.
///
/// It uses the matcher in its uninitialized state — the same state the
/// upstream package was used in before the extraction — so scores are
/// bit-for-bit identical to what github.com/junegunn/fzf/src/algo produced.
///
/// Go's `string` holds arbitrary bytes; [`score_bytes`] is the faithful
/// mirror of that, [`score`] the ergonomic Rust surface.
pub fn score(text: &str, pattern: &[char]) -> (i32, bool) {
    let runes: Vec<u32> = pattern.iter().map(|&c| c as u32).collect();
    score_bytes(text.as_bytes(), &runes)
}

/// Byte-level [`score`]: Go strings may hold arbitrary bytes, so the text is
/// taken as bytes and the pattern as code points.
pub fn score_bytes(text: &[u8], pattern: &[u32]) -> (i32, bool) {
    let chars = fzfutil::to_chars(text);
    let tables = Tables::uninitialized();
    let res = fuzzy_match_v2(&tables, false, true, true, &chars, pattern, true, None)
        .0;
    (res.score, res.start >= 0)
}