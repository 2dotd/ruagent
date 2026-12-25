//! Portable reference scanners for the matcher's prefilter phase.
//!
//! Port of docker-agent `pkg/fuzzy/fzfalgo/scan.go` (extracted from fzf
//! v0.74.4 `src/algo/indexbyte2_other.go` and `src/algo/runeindex_ref.go`;
//! MIT, Copyright (c) 2013-2026 Junegunn Choi). Upstream ships assembly
//! (amd64, arm64) and byte-view (386) variants behind build tags; only the
//! portable reference implementations are kept, so they are the implementation
//! on every platform — exactly as here.

/// First index of `b1` or `b2` in `s`, if either occurs. Go's indexByteTwo
/// runs two bytes.IndexByte passes and takes the earlier hit; a single
/// position() pass yields the same minimum index.
pub fn index_byte_two(s: &[u8], b1: u8, b2: u8) -> Option<usize> {
    s.iter().position(|&c| c == b1 || c == b2)
}

/// Last index of `b1` or `b2` in `s`, if either occurs (Go
/// lastIndexByteTwo, a single backward pass).
pub fn last_index_byte_two(s: &[u8], b1: u8, b2: u8) -> Option<usize> {
    s.iter().rposition(|&c| c == b1 || c == b2)
}

/// First index of the ASCII rune `b` at or after `from`, folding case when
/// asked (Go indexASCIIRune). `upper` is -1 in Go when no case folding is
/// wanted; None here never matches a rune.
pub fn index_ascii_rune(
    runes: &[u32],
    case_sensitive: bool,
    b: u8,
    from: usize,
) -> Option<usize> {
    let lower = b as u32;
    let upper = if !case_sensitive && (0x61..=0x7A).contains(&b) {
        Some((b - 32) as u32)
    } else {
        None
    };
    (from..runes.len()).find(|&i| runes[i] == lower || upper == Some(runes[i]))
}

/// Last index of the ASCII rune `b` at or above `from`, folding case when
/// asked (Go lastIndexASCIIRune).
pub fn last_index_ascii_rune(
    runes: &[u32],
    case_sensitive: bool,
    b: u8,
    from: usize,
) -> Option<usize> {
    let lower = b as u32;
    let upper = if !case_sensitive && (0x61..=0x7A).contains(&b) {
        Some((b - 32) as u32)
    } else {
        None
    };
    (from..runes.len())
        .rev()
        .find(|&i| runes[i] == lower || upper == Some(runes[i]))
}

/// First index of rune `r` at or after `from` (Go indexRune).
pub fn index_rune(runes: &[u32], r: u32, from: usize) -> Option<usize> {
    (from..runes.len()).find(|&i| runes[i] == r)
}

/// Last index of rune `r` at or above `from` (Go lastIndexRune).
pub fn last_index_rune(runes: &[u32], r: u32, from: usize) -> Option<usize> {
    (from..runes.len()).rev().find(|&i| runes[i] == r)
}