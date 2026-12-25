//! Text container and scratch slab for the fuzzy matcher.
//!
//! Port of docker-agent `pkg/fuzzy/fzfutil` (extracted from fzf v0.74.4
//! `src/util`; MIT, Copyright (c) 2013-2026 Junegunn Choi). Compared with
//! upstream it keeps the byte and rune views in one enum instead of an
//! unsafe-reinterpreted slice, and drops everything the matcher does not use.
//!
//! Deviations from the Go original:
//! - [`Slab`] buffers are freshly allocated per use instead of being reused
//!   across calls; the slab only affects the V1-fallback threshold check in
//!   [`crate::fuzzy::fzfalgo::fuzzy_match_v2`]. Results are identical because
//!   the backtrace guards make stale slab data unobservable (verified by the
//!   golden replay over the "tiny" and "sized" slab variants).
//! - Rune decoding mirrors `utf8.DecodeRune` (one U+FFFD per invalid byte)
//!   with a hand-written decoder instead of the stdlib's `String::from_utf8`
//!   lossy conversion, which differs on truncated sequences.

/// A rune that case folding or normalization can turn into ASCII lives in one
/// of these ranges. Superset of the exact set (TestMayFoldToASCIIIsSuperset
/// verifies it against Go's `unicode.To` behaviour).
const FOLD_LO: u32 = 0x00C0;
const FOLD_HI: u32 = 0xFF61;

/// Rune ranges that case folding or normalization can turn into ASCII,
/// derived from algo's normalization table and unicode.ToLower, then merged
/// (chars.go). Grouped tightly on purpose: a wider merge would include Greek
/// Extended, General Punctuation and the currency and letterlike blocks, and
/// every line holding a curly quote or an em dash would then lose the
/// prefilter. Cyrillic, Greek, Hebrew, Arabic, Thai, Devanagari, CJK, Hangul,
/// kana, emoji, punctuation and box drawing are all outside.
const FOLDABLE_RANGES: [(u32, u32); 15] = [
    (0x00C0, 0x01B6), // Latin-1 Supplement, Latin Extended-A and -B
    (0x01CD, 0x02AE), // rest of Latin Extended-B and IPA Extensions
    (0x0363, 0x036F), // combining Latin small letters
    (0x1D00, 0x1D22), // Phonetic Extensions, small capitals
    (0x1D62, 0x1D65), // subscript letters
    (0x1E00, 0x1EF9), // Latin Extended Additional
    (0x2071, 0x2071), // superscript i
    (0x2095, 0x209C), // subscript letters
    (0x212A, 0x212B), // KELVIN SIGN and ANGSTROM SIGN, which fold by case
    (0x2183, 0x2184), // reversed roman numeral one hundred
    (0x2C62, 0x2C7F), // Latin Extended-C
    (0xA78D, 0xA78D), // Latin Extended-D
    (0xA7AA, 0xA7B2), // more Latin Extended-D
    (0xA7C5, 0xA7C5),
    (0xFF01, 0xFF61), // fullwidth ASCII forms, and halfwidth ideographic full stop
];

/// Walking the ranges costs a serial chain of comparisons per rune, which is
/// measurable at ingestion, so precompute a bitmap instead (chars.go).
const FOLDABLE_BITS: [u8; ((FOLD_HI - FOLD_LO) / 8 + 1) as usize] = build_foldable_bits();

const fn build_foldable_bits() -> [u8; ((FOLD_HI - FOLD_LO) / 8 + 1) as usize] {
    let mut bits = [0u8; ((FOLD_HI - FOLD_LO) / 8 + 1) as usize];
    let mut i = 0;
    while i < FOLDABLE_RANGES.len() {
        let (lo, hi) = FOLDABLE_RANGES[i];
        let mut c = lo;
        while c <= hi {
            let idx = (c - FOLD_LO) as usize;
            bits[idx >> 3] |= 1 << (idx & 7);
            c += 1;
        }
        i += 1;
    }
    bits
}

/// `fzfutil.MayFoldToASCII` (chars.go): reports whether case folding or
/// normalization could turn `r` into an ASCII character.
pub fn may_fold_to_ascii(r: u32) -> bool {
    // Wraparound of r < FOLD_LO is intended, exactly like the Go original's
    // `uint32(r - foldLo)`.
    let i = r.wrapping_sub(FOLD_LO);
    if i > FOLD_HI - FOLD_LO {
        return false;
    }
    FOLDABLE_BITS[(i >> 3) as usize] & (1 << (i & 7)) != 0
}

const REPLACEMENT: u32 = 0xFFFD;

/// Decodes one UTF-8 sequence, mirroring Go's `utf8.DecodeRune`: one
/// U+FFFD per invalid byte, truncated sequences included. `s[0]` must be
/// >= 0x80 (ASCII is handled by the caller).
fn decode_rune(s: &[u8]) -> (u32, usize) {
    let b0 = s[0];
    // (sequence length, accepted range of the second byte), from the Go
    // unicode/utf8 first/acceptRanges tables. 0x80..=0xC1 and 0xF5..=0xFF
    // never start a valid sequence.
    let (sz, lo1, hi1) = match b0 {
        0xC2..=0xDF => (2, 0x80, 0xBF),
        0xE0 => (3, 0xA0, 0xBF), // excludes overlong 2-byte forms
        0xE1..=0xEC => (3, 0x80, 0xBF),
        0xED => (3, 0x80, 0x9F), // excludes surrogates
        0xEE..=0xEF => (3, 0x80, 0xBF),
        0xF0 => (4, 0x90, 0xBF), // excludes overlong 3-byte forms
        0xF1..=0xF3 => (4, 0x80, 0xBF),
        0xF4 => (4, 0x80, 0x8F), // excludes > U+10FFFF
        _ => return (REPLACEMENT, 1),
    };
    if s.len() < sz {
        return (REPLACEMENT, 1);
    }
    let b1 = s[1];
    if b1 < lo1 || b1 > hi1 {
        return (REPLACEMENT, 1);
    }
    let r = match sz {
        2 => ((b0 & 0x1F) as u32) << 6 | (b1 & 0x3F) as u32,
        3 => {
            let b2 = s[2];
            if !(0x80..=0xBF).contains(&b2) {
                return (REPLACEMENT, 1);
            }
            ((b0 & 0x0F) as u32) << 12 | ((b1 & 0x3F) as u32) << 6 | (b2 & 0x3F) as u32
        }
        _ => {
            let b2 = s[2];
            let b3 = s[3];
            if !(0x80..=0xBF).contains(&b2) || !(0x80..=0xBF).contains(&b3) {
                return (REPLACEMENT, 1);
            }
            ((b0 & 0x07) as u32) << 18
                | ((b1 & 0x3F) as u32) << 12
                | ((b2 & 0x3F) as u32) << 6
                | (b3 & 0x3F) as u32
        }
    };
    (r, sz)
}

/// A line of text, kept as bytes when it is pure ASCII and as runes otherwise.
/// The default value is an empty ASCII text (chars.go `Chars`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chars {
    view: View,
    may_fold: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum View {
    Bytes(Vec<u8>),
    Runes(Vec<u32>),
}

/// `fzfutil.ToChars` (chars.go): converts a byte array into a [`Chars`]. Pure
/// ASCII input is kept as is; anything else is decoded into runes, one
/// utf8.RuneError per invalid byte.
pub fn to_chars(bytes: &[u8]) -> Chars {
    if bytes.iter().all(|&b| b < 0x80) {
        return Chars {
            view: View::Bytes(bytes.to_vec()),
            may_fold: false,
        };
    }

    let mut runes = Vec::with_capacity(bytes.len());
    let mut may_fold = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            runes.push(b as u32);
            i += 1;
            continue;
        }
        let (r, sz) = decode_rune(&bytes[i..]);
        i += sz;
        may_fold |= may_fold_to_ascii(r);
        runes.push(r);
    }
    Chars {
        view: View::Runes(runes),
        may_fold,
    }
}

impl Chars {
    /// Reports whether the text is pure ASCII and kept as bytes.
    pub fn is_bytes(&self) -> bool {
        matches!(self.view, View::Bytes(_))
    }

    /// Reports whether the text holds a rune that case folding or
    /// normalization could turn into an ASCII character. When false, an ASCII
    /// pattern character can only match the identical ASCII rune, which is
    /// what lets the prefilter scan the rune array directly.
    pub fn may_fold_to_ascii(&self) -> bool {
        self.may_fold
    }

    /// The underlying rune slice, or None if the text is kept as bytes. Read
    /// only.
    pub fn runes(&self) -> Option<&[u32]> {
        match &self.view {
            View::Runes(runes) => Some(runes),
            View::Bytes(_) => None,
        }
    }

    /// The underlying byte slice, or None if the text is kept as runes. Read
    /// only.
    pub fn bytes(&self) -> Option<&[u8]> {
        match &self.view {
            View::Bytes(bytes) => Some(bytes),
            View::Runes(_) => None,
        }
    }

    /// The rune at index `i`.
    pub fn get(&self, i: usize) -> u32 {
        match &self.view {
            View::Bytes(bytes) => bytes[i] as u32,
            View::Runes(runes) => runes[i],
        }
    }

    /// The number of runes in the text.
    pub fn length(&self) -> usize {
        match &self.view {
            View::Bytes(bytes) => bytes.len(),
            View::Runes(runes) => runes.len(),
        }
    }

    /// Copies `dest.len()` runes starting at `from` into `dest` (fewer if the
    /// text runs out; the remainder of `dest` is untouched, as in Go).
    pub fn copy_runes(&self, dest: &mut [u32], from: usize) {
        match &self.view {
            View::Runes(runes) => {
                let src = &runes[from..];
                let n = dest.len().min(src.len());
                dest[..n].copy_from_slice(&src[..n]);
            }
            View::Bytes(bytes) => {
                let src = &bytes[from..];
                let n = dest.len().min(src.len());
                for (d, &b) in dest[..n].iter_mut().zip(&src[..n]) {
                    *d = b as u32;
                }
            }
        }
    }
}

/// A pre-allocated scratch space the matcher would reuse across calls to
/// avoid allocating its score matrices (slab.go).
///
/// Deviation: the Rust port allocates fresh buffers per call instead of
/// reusing them; only the i16 capacity (observed through [`Slab::i16_cap`])
/// feeds the V1-fallback threshold, and the backtrace guards make stale data
/// unobservable, so results are identical (golden-verified).
#[derive(Debug, Clone)]
pub struct Slab {
    i16_buf: Vec<i16>,
    i32_buf: Vec<i32>,
}

/// `fzfutil.MakeSlab` (slab.go): allocates a [`Slab`] with the given
/// capacities.
pub fn make_slab(size16: usize, size32: usize) -> Slab {
    Slab {
        i16_buf: vec![0; size16],
        i32_buf: vec![0; size32],
    }
}

impl Slab {
    /// The i16 capacity the matcher's fallback check compares against. Go
    /// uses `cap(slab.I16)`, which equals the allocated length for a freshly
    /// made slice.
    pub fn i16_cap(&self) -> usize {
        self.i16_buf.len()
    }

    /// The i32 capacity. The matcher allocates its i32 buffers fresh, so
    /// this is informational; Go's alloc32 would consult `cap(slab.I32)`.
    pub fn i32_cap(&self) -> usize {
        self.i32_buf.len()
    }
}
