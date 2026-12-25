//! Pure-Rust extraction of fzf's fuzzy matcher: FuzzyMatchV2 and its
//! FuzzyMatchV1 fallback.
//!
//! Port of docker-agent `pkg/fuzzy/fzfalgo` (algo.go, extracted from fzf
//! v0.74.4 `src/algo/algo.go`; MIT, Copyright (c) 2013-2026 Junegunn Choi).
//! Only FuzzyMatchV2 and its FuzzyMatchV1 fallback are kept; the
//! exact/prefix/suffix/equal matchers, debug output and test hooks were
//! dropped upstream too.
//!
//! Algorithm
//! ---------
//!
//! FuzzyMatchV1 finds the first "fuzzy" occurrence of the pattern within the
//! given text in O(n) time where n is the length of the text. Once the
//! position of the last character is located, it traverses backwards to see
//! if there's a shorter substring that matches the pattern.
//!
//! ```text
//!     a_____b___abc__  To find "abc"
//!     *-----*-----*>   1. Forward scan
//!              <***    2. Backward scan
//! ```
//!
//! The algorithm is simple and fast, but as it only sees the first
//! occurrence, it is not guaranteed to find the occurrence with the highest
//! score.
//!
//! FuzzyMatchV2 implements a modified version of Smith-Waterman algorithm to
//! find the optimal solution (highest score) according to the scoring
//! criteria. Unlike the original algorithm, omission or mismatch of a
//! character in the pattern is not allowed.
//!
//! Scoring criteria
//! ----------------
//!
//! - We prefer matches at special positions, such as the start of a word, or
//!   uppercase character in camelCase words.
//! - That is, we prefer an occurrence of the pattern with more characters
//!   matching at special positions, even if the total match length is longer.
//! - Also, if the first character in the pattern appears at one of the
//!   special positions, the bonus point for the position is multiplied by a
//!   constant.
//! - But since fzf is still a fuzzy finder, not an acronym finder, we should
//!   also consider the total length of the matched substring. This is why we
//!   have the gap penalty.
//! - To correct the anomaly where consecutive matches are ranked lower than
//!   the ones with gaps, we also give extra bonus point to each character in
//!   a consecutive matching chunk.
//!
//! Deviation from the Go original: the package-level mutable state (Init's
//! bonus scheme, delimiter set, class and bonus tables) is an explicit
//! [`Tables`] value instead of globals. [`Tables::uninitialized`] mirrors the
//! Go declaration defaults — every ASCII class White, every bonus zero — and
//! [`Tables::init`] mirrors `fzfalgo.Init`. Each scheme is initialised fresh,
//! which deliberately does *not* reproduce the Go quirk where a non-path
//! Init leaves a previous Init's delimiterChars/initialCharClass in place.

pub(crate) mod normalize;
mod scan;

use normalize::normalize_rune;

use crate::fuzzy::fzfutil::{Chars, Slab};
use crate::fuzzy::unicodetables;

/// White-space characters recognised by Init's ASCII table (algo.go
/// `whiteChars`). The \x85 and \xA0 entries can never match the ASCII loop
/// but are kept for fidelity.
const WHITE_CHARS: &[u8] = b" \t\n\x0B\x0C\r\x85\xA0";

/// Default delimiter set (algo.go `delimiterChars`).
const DELIMITER_CHARS: &str = "/,:;|";

/// Result contains the results of running a match function (algo.go Result).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Result {
    pub start: i32,
    pub end: i32,
    pub score: i32,
}

impl Result {
    /// `Result{-1, -1, 0}`: no match.
    const NO_MATCH: Result = Result {
        start: -1,
        end: -1,
        score: 0,
    };
}

const SCORE_MATCH: i16 = 16;
const SCORE_GAP_START: i16 = -3;
const SCORE_GAP_EXTENSION: i16 = -1;

/// We prefer matches at the beginning of a word, but the bonus should not be
/// too great to prevent the longer acronym matches from always winning over
/// shorter fuzzy matches. The bonus point here was specifically chosen that
/// the bonus is cancelled when the gap between the acronyms grows over 8
/// characters.
const BONUS_BOUNDARY: i16 = SCORE_MATCH / 2;

/// Although bonus point for non-word characters is non-contextual, we need it
/// for computing bonus points for consecutive chunks starting with a non-word
/// character.
const BONUS_NON_WORD: i16 = SCORE_MATCH / 2;

/// Edge-triggered bonus for matches in camelCase words. Compared to
/// word-boundary case, they don't accompany single-character gaps (e.g. FooBar
/// vs. foo-bar), so we deduct bonus point accordingly.
const BONUS_CAMEL123: i16 = BONUS_BOUNDARY + SCORE_GAP_EXTENSION;

/// Minimum bonus point given to characters in consecutive chunks.
const BONUS_CONSECUTIVE: i16 = -(SCORE_GAP_START + SCORE_GAP_EXTENSION);

/// The first character in the typed pattern usually has more significance
/// than the rest so it's important that it appears at special positions where
/// bonus points are given.
const BONUS_FIRST_CHAR_MULTIPLIER: i16 = 2;

/// Character class, ordered as Go's `charClass` iota (algo.go).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CharClass {
    White = 0,
    NonWord = 1,
    Delimiter = 2,
    Lower = 3,
    Upper = 4,
    Letter = 5,
    Number = 6,
}

fn char_class_of_index(i: usize) -> CharClass {
    match i {
        0 => CharClass::White,
        1 => CharClass::NonWord,
        2 => CharClass::Delimiter,
        3 => CharClass::Lower,
        4 => CharClass::Upper,
        5 => CharClass::Letter,
        _ => CharClass::Number,
    }
}

/// The matcher's configuration: the bonus scheme selected by [`Tables::init`]
/// plus the ASCII class and bonus tables it fills. Replaces the Go package's
/// mutable globals.
#[derive(Debug, Clone)]
pub struct Tables {
    pub(crate) delimiter_chars: &'static str,
    /// Extra bonus for word boundary after whitespace character or beginning
    /// of the string.
    pub(crate) bonus_boundary_white: i16,
    /// Extra bonus for word boundary after slash, colon, semi-colon, and comma.
    pub(crate) bonus_boundary_delimiter: i16,
    pub(crate) initial_char_class: CharClass,
    /// A minor optimization that can give 15%+ performance boost.
    pub(crate) ascii_char_classes: [CharClass; 128],
    /// A minor optimization that can give yet another 5% performance boost.
    pub(crate) bonus_matrix: [[i16; 7]; 7],
}

impl Tables {
    /// The state matching runs in before any Init: mirrors the Go declaration
    /// defaults — every bonus zero and ASCII case folding skipped in the
    /// score matrix, exactly as upstream behaves before its options are
    /// parsed (algo.go var block).
    pub fn uninitialized() -> Tables {
        Tables {
            delimiter_chars: DELIMITER_CHARS,
            bonus_boundary_white: BONUS_BOUNDARY + 2,
            bonus_boundary_delimiter: BONUS_BOUNDARY + 1,
            initial_char_class: CharClass::White,
            ascii_char_classes: [CharClass::White; 128],
            bonus_matrix: [[0; 7]; 7],
        }
    }

    /// `fzfalgo.Init` (algo.go): selects the bonus scheme ("default", "path"
    /// or "history") and fills the ASCII class and bonus tables. Returns None
    /// for an unknown scheme, exactly as Go's `false`.
    pub fn init(scheme: &str) -> Option<Tables> {
        let mut t = Tables::uninitialized();
        match scheme {
            "default" => {
                t.bonus_boundary_white = BONUS_BOUNDARY + 2;
                t.bonus_boundary_delimiter = BONUS_BOUNDARY + 1;
            }
            "path" => {
                t.bonus_boundary_white = BONUS_BOUNDARY;
                t.bonus_boundary_delimiter = BONUS_BOUNDARY + 1;
                // Go: os.PathSeparator == '/' -> "/", else the separator
                // followed by '/'. MAIN_SEPARATOR is '/' on unix.
                t.delimiter_chars = if std::path::MAIN_SEPARATOR == '/' {
                    "/"
                } else {
                    "\\/"
                };
                t.initial_char_class = CharClass::Delimiter;
            }
            "history" => {
                t.bonus_boundary_white = BONUS_BOUNDARY;
                t.bonus_boundary_delimiter = BONUS_BOUNDARY;
            }
            _ => return None,
        }
        for i in 0..=127u32 {
            let c = if (0x61..=0x7A).contains(&i) {
                CharClass::Lower
            } else if (0x41..=0x5A).contains(&i) {
                CharClass::Upper
            } else if (0x30..=0x39).contains(&i) {
                CharClass::Number
            } else if WHITE_CHARS.contains(&(i as u8)) {
                CharClass::White
            } else if t.delimiter_chars.chars().any(|c| c as u32 == i) {
                CharClass::Delimiter
            } else {
                CharClass::NonWord
            };
            t.ascii_char_classes[i as usize] = c;
        }
        for i in 0..=6usize {
            for j in 0..=6usize {
                t.bonus_matrix[i][j] = bonus_for(&t, char_class_of_index(i), char_class_of_index(j));
            }
        }
        Some(t)
    }
}

/// `charClassOfNonASCII` (algo.go). The classification predicates come from
/// the Go-exact tables in [`crate::fuzzy::unicodetables`], not Rust's own
/// Unicode properties, which are defined differently.
fn char_class_of_non_ascii(t: &Tables, r: u32) -> CharClass {
    if unicodetables::is_lower(r) {
        CharClass::Lower
    } else if unicodetables::is_upper(r) {
        CharClass::Upper
    } else if unicodetables::is_number(r) {
        CharClass::Number
    } else if unicodetables::is_letter(r) {
        CharClass::Letter
    } else if unicodetables::is_space(r) {
        CharClass::White
    } else if t.delimiter_chars.chars().any(|c| c as u32 == r) {
        CharClass::Delimiter
    } else {
        CharClass::NonWord
    }
}

/// `charClassOf` (algo.go).
pub(crate) fn char_class_of(t: &Tables, r: u32) -> CharClass {
    if r <= 0x7F {
        t.ascii_char_classes[r as usize]
    } else {
        char_class_of_non_ascii(t, r)
    }
}

/// `bonusFor` (algo.go).
fn bonus_for(t: &Tables, prev_class: CharClass, class: CharClass) -> i16 {
    if class as u8 >= CharClass::NonWord as u8 {
        match prev_class {
            // Word boundary after whitespace
            CharClass::White => return t.bonus_boundary_white,
            // Word boundary after a delimiter character
            CharClass::Delimiter => return t.bonus_boundary_delimiter,
            // Word boundary
            CharClass::NonWord => return BONUS_BOUNDARY,
            _ => {}
        }
    }

    if (prev_class == CharClass::Lower && class == CharClass::Upper)
        || (prev_class != CharClass::Number && class == CharClass::Number)
    {
        // camelCase letter123
        return BONUS_CAMEL123;
    }

    match class {
        CharClass::NonWord | CharClass::Delimiter => BONUS_NON_WORD,
        CharClass::White => t.bonus_boundary_white,
        _ => 0,
    }
}

/// `indexAt` (algo.go): maps a forward-scan index through the direction.
fn index_at(index: usize, length: usize, forward: bool) -> usize {
    if forward {
        index
    } else {
        length - index - 1
    }
}

/// `trySkip` (algo.go): finds byte `b` at or after `from` in the byte view.
fn try_skip(case_sensitive: bool, b: u8, from: usize, byte_array: &[u8]) -> Option<usize> {
    let scope = &byte_array[from..];
    // For case-insensitive search of a letter, search for both cases in one pass
    if !case_sensitive && (0x61..=0x7A).contains(&b) {
        scan::index_byte_two(scope, b, b - 32).map(|i| from + i)
    } else {
        scope.iter().position(|&c| c == b).map(|i| from + i)
    }
}

fn all_ascii(pattern: &[u32]) -> bool {
    pattern.iter().all(|&r| r < 0x80)
}

/// `runePrefilterable` (algo.go): reports whether scanning the rune array can
/// decide this pattern against this item without missing a match. Phase 2
/// lowercases an uppercase text rune and then normalizes it, and the scan sees
/// neither transform, so every pattern rune must be unreachable by them.
fn rune_prefilterable(input: &Chars, pattern: &[u32], case_sensitive: bool) -> bool {
    if input.may_fold_to_ascii() {
        // A non-ASCII rune of this item could fold onto an ASCII pattern char
        for &r in pattern {
            if r < 0x80 {
                return false;
            }
        }
    }
    if case_sensitive {
        // No case transform is applied, and normalization only ever produces
        // ASCII, so nothing can reach a non-ASCII pattern rune
        return true;
    }
    for &r in pattern {
        // Another rune must not lowercase onto this one. Being uncased is not
        // enough by itself: U+00DF has no simple uppercase yet U+1E9E
        // lowercases to it. Excluding the foldable set covers that.
        if r >= 0x80
            && (unicodetables::to_upper(r) != r
                || unicodetables::to_lower(r) != r
                || crate::fuzzy::fzfutil::may_fold_to_ascii(r))
        {
            return false;
        }
    }
    true
}

/// `runeFuzzyIndex` (algo.go): asciiFuzzyIndex for rune-mode input. Only valid
/// when runePrefilterable says so.
fn rune_fuzzy_index(input: &Chars, pattern: &[u32], case_sensitive: bool) -> Option<(usize, usize)> {
    let runes = input.runes()?;
    let (mut first_idx, mut idx, mut last_idx) = (0usize, 0usize, 0usize);
    let mut last: u32 = 0;
    for (pidx, &r) in pattern.iter().enumerate() {
        last = r;
        idx = if last < 0x80 {
            scan::index_ascii_rune(runes, case_sensitive, last as u8, idx)?
        } else {
            scan::index_rune(runes, last, idx)?
        };
        if pidx == 0 && idx > 0 {
            // Step back to find the right bonus point
            first_idx = idx - 1;
        }
        last_idx = idx;
        idx += 1;
    }

    // Find the last appearance of the last character of the pattern to limit
    // the search scope
    if last_idx + 1 < runes.len() {
        let end = if last < 0x80 {
            scan::last_index_ascii_rune(runes, case_sensitive, last as u8, last_idx + 1)
        } else {
            scan::last_index_rune(runes, last, last_idx + 1)
        };
        if let Some(end) = end {
            return Some((first_idx, end + 1));
        }
    }
    Some((first_idx, last_idx + 1))
}

/// `asciiFuzzyIndex` (algo.go): locates the scope [minIdx, maxIdx) the score
/// matrix will examine, or None when the pattern cannot match at all.
fn ascii_fuzzy_index(input: &Chars, pattern: &[u32], case_sensitive: bool) -> Option<(usize, usize)> {
    if !input.is_bytes() {
        // runePrefilterable does not inline, so keep the common case out of
        // it: an ASCII pattern against an item that cannot fold to ASCII is
        // always scannable, and both of these checks do inline. The && below
        // short-circuits exactly like the nested Go if.
        if (input.may_fold_to_ascii() || !all_ascii(pattern))
            && !rune_prefilterable(input, pattern, case_sensitive)
        {
            return Some((0, input.length()));
        }
        return rune_fuzzy_index(input, pattern, case_sensitive);
    }

    // Not possible
    if !all_ascii(pattern) {
        return None;
    }

    let byte_array = input.bytes().unwrap();
    let (mut first_idx, mut idx, mut last_idx) = (0usize, 0usize, 0usize);
    let mut b: u8 = 0;
    for (pidx, &r) in pattern.iter().enumerate() {
        b = r as u8; // all_ascii checked above
        idx = try_skip(case_sensitive, b, idx, byte_array)?;
        if pidx == 0 && idx > 0 {
            // Step back to find the right bonus point
            first_idx = idx - 1;
        }
        last_idx = idx;
        idx += 1;
    }

    // Find the last appearance of the last character of the pattern to limit
    // the search scope
    let scope = &byte_array[last_idx..];
    if scope.len() > 1 {
        let tail = &scope[1..];
        let end = if !case_sensitive && (0x61..=0x7A).contains(&b) {
            scan::last_index_byte_two(tail, b, b - 32)
        } else {
            tail.iter().rposition(|&c| c == b)
        };
        if let Some(end) = end {
            return Some((first_idx, last_idx + 1 + end + 1));
        }
    }
    Some((first_idx, last_idx + 1))
}

/// `fuzzyMatchV2Single` (algo.go): a fast path for a single-character ASCII
/// pattern on ASCII input. Same scoring and tiebreaks as Phase 2 of
/// FuzzyMatchV2, but jumps between occurrences instead of scanning every
/// character, and allocates no arrays.
fn fuzzy_match_v2_single(
    t: &Tables,
    case_sensitive: bool,
    forward: bool,
    input: &Chars,
    b: u8,
    with_pos: bool,
) -> (Result, Option<Vec<usize>>) {
    let byte_array = input.bytes().unwrap();
    let (mut max_score, mut max_score_pos) = (0i16, -1i64);
    let mut idx = 0usize;
    while idx < byte_array.len() {
        let Some(found) = try_skip(case_sensitive, b, idx, byte_array) else {
            break;
        };
        idx = found;
        let class = t.ascii_char_classes[byte_array[idx] as usize];
        let prev_class = if idx > 0 {
            t.ascii_char_classes[byte_array[idx - 1] as usize]
        } else {
            t.initial_char_class
        };
        let bonus = t.bonus_matrix[prev_class as usize][class as usize];
        let score = SCORE_MATCH.wrapping_add(bonus.wrapping_mul(BONUS_FIRST_CHAR_MULTIPLIER));
        if (forward && score > max_score) || (!forward && score >= max_score) {
            max_score = score;
            max_score_pos = idx as i64;
            if forward && bonus >= BONUS_BOUNDARY {
                break;
            }
        }
        idx += 1;
    }
    if max_score_pos < 0 {
        return (Result::NO_MATCH, None);
    }
    let result = Result {
        start: max_score_pos as i32,
        end: max_score_pos as i32 + 1,
        score: max_score as i32,
    };
    if !with_pos {
        return (result, None);
    }
    (result, Some(vec![max_score_pos as usize]))
}

/// `fuzzyMatchV2Two` (algo.go): a fused fast path for a two-character ASCII
/// pattern on ASCII input. It replicates Phase 2 (row 0) and Phase 3 (row 1)
/// of FuzzyMatchV2 in a single pass, carrying the row-0 diagonal/left values
/// and the row-1 left value as scalars instead of materializing score arrays.
/// When withPos is set, the two DP rows are stored so the backtrace can
/// recover the matched character positions, exactly as the general Phase 4.
#[allow(clippy::too_many_arguments)]
fn fuzzy_match_v2_two(
    t: &Tables,
    case_sensitive: bool,
    forward: bool,
    input: &Chars,
    pchar0: u8,
    pchar1: u8,
    min_idx: usize,
    max_idx: usize,
    with_pos: bool,
) -> (Result, Option<Vec<usize>>) {
    let sl = input.bytes().unwrap();
    let n = max_idx - min_idx;

    // Row storage, only needed for the backtrace
    let (mut h0, mut c0, mut h1, mut c1): (Vec<i16>, Vec<i16>, Vec<i16>, Vec<i16>) = if with_pos {
        (vec![0; n], vec![0; n], vec![0; n], vec![0; n])
    } else {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new())
    };

    let (mut max_score, mut max_score_pos) = (0i16, 0usize);
    let mut prev_class = t.initial_char_class;

    // Subsequence tracking (equivalent to F[0], F[1] in Phase 2). The scope
    // from asciiFuzzyIndex ends exactly at the last pchar1, so row 1's upper
    // bound (Phase 3 lastIdx) is the final loop position; no separate var.
    let (mut f0, mut f1) = (-1i64, -1i64);

    // Row 0 running state at the previous position
    let (mut h0_prev, mut c0_prev, mut b_prev) = (0i16, 0i16, 0i16);
    let mut in_gap0 = false;

    // Row 1 running state
    let mut h1_prev = 0i16;
    let mut in_gap1 = false;

    for off in 0..n {
        let pos = min_idx + off;
        let b = sl[pos];
        let class = t.ascii_char_classes[b as usize];
        let lb = if !case_sensitive && (0x41..=0x5A).contains(&b) {
            b + 32
        } else {
            b
        };
        let bonus = t.bonus_matrix[prev_class as usize][class as usize];
        prev_class = class;

        // Subsequence advance: pchar0 then pchar1
        if f0 < 0 {
            if lb == pchar0 {
                f0 = off as i64;
            }
        } else if lb == pchar1 && f1 < 0 {
            f1 = off as i64;
        }

        // Row 0 (pchar0)
        let (h0_cur, c0_cur);
        if lb == pchar0 {
            h0_cur = SCORE_MATCH.wrapping_add(bonus.wrapping_mul(BONUS_FIRST_CHAR_MULTIPLIER));
            c0_cur = 1;
            in_gap0 = false;
        } else {
            h0_cur = if in_gap0 {
                h0_prev.wrapping_add(SCORE_GAP_EXTENSION)
            } else {
                h0_prev.wrapping_add(SCORE_GAP_START)
            }
            .max(0);
            c0_cur = 0;
            in_gap0 = true;
        }
        if with_pos {
            h0[off] = h0_cur;
            c0[off] = c0_cur;
        }

        // Row 1 (pchar1), only within [f1, lastIdx]
        if f1 >= 0 && off as i64 >= f1 {
            let (mut s1, mut consecutive) = (0i16, 0i16);
            let mut hleft = h1_prev;
            if off as i64 == f1 {
                hleft = 0;
            }
            let s2 = if in_gap1 {
                hleft.wrapping_add(SCORE_GAP_EXTENSION)
            } else {
                hleft.wrapping_add(SCORE_GAP_START)
            };
            if lb == pchar1 {
                s1 = h0_prev.wrapping_add(SCORE_MATCH);
                let mut bb = bonus;
                consecutive = c0_prev.wrapping_add(1);
                if consecutive > 1 {
                    let fb = b_prev;
                    // Break consecutive chunk
                    if bb >= BONUS_BOUNDARY && bb > fb {
                        consecutive = 1;
                    } else {
                        bb = bb.max(BONUS_CONSECUTIVE).max(fb);
                    }
                }
                if s1.wrapping_add(bb) < s2 {
                    s1 = s1.wrapping_add(bonus);
                    consecutive = 0;
                } else {
                    s1 = s1.wrapping_add(bb);
                }
            }
            in_gap1 = s1 < s2;
            let score = s1.max(s2).max(0);
            if (forward && score > max_score) || (!forward && score >= max_score) {
                max_score = score;
                max_score_pos = off;
            }
            h1_prev = score;
            if with_pos {
                h1[off] = score;
                c1[off] = consecutive;
            }
        }

        h0_prev = h0_cur;
        c0_prev = c0_cur;
        b_prev = bonus;
    }

    if f1 < 0 {
        return (Result::NO_MATCH, None);
    }
    if !with_pos {
        return (
            Result {
                start: (min_idx + f0 as usize) as i32,
                end: (min_idx + max_score_pos + 1) as i32,
                score: max_score as i32,
            },
            None,
        );
    }

    // Phase 4 backtrace, specialized to two rows. Mirrors the general loop:
    // record a cell when it dominates its diagonal and left neighbors, then
    // step up a row; otherwise step left. preferMatch breaks score ties and
    // must not read row 1 left of f1 (unwritten).
    let mut pos = Vec::with_capacity(2);
    let mut i = 1usize;
    let mut j = max_score_pos;
    let mut prefer_match = true;
    loop {
        let (s, c_cur, s1, s2);
        if i == 1 {
            s = h1[j];
            c_cur = c1[j];
            // j >= f1 >= 1 (f1 follows f0), so j-1 is in range
            s1 = if j as i64 >= f1 { h0[j - 1] } else { 0 };
            s2 = if j as i64 > f1 { h1[j - 1] } else { 0 };
        } else {
            s = h0[j];
            c_cur = c0[j];
            s1 = 0;
            s2 = if j as i64 > f0 { h0[j - 1] } else { 0 };
        }
        let row = i;
        if s > s1 && (s > s2 || (s == s2 && prefer_match)) {
            pos.push(j + min_idx);
            if i == 0 {
                break;
            }
            i -= 1;
        }
        prefer_match = c_cur > 1
            || (row == 0 && j + 1 < n && j + 1 >= f1 as usize && c1[j + 1] > 0);
        j -= 1;
    }
    (
        Result {
            start: (min_idx + j) as i32,
            end: (min_idx + max_score_pos + 1) as i32,
            score: max_score as i32,
        },
        Some(pos),
    )
}

/// `FuzzyMatchV2` (algo.go): the optimal-alignment matcher. Phases:
/// 1. scope the search with a prefilter scan, 2. bonus/first-row DP,
/// 3. fill the score matrix, 4. optional backtrace for positions.
#[allow(clippy::too_many_arguments)]
pub fn fuzzy_match_v2(
    t: &Tables,
    case_sensitive: bool,
    normalize: bool,
    forward: bool,
    input: &Chars,
    pattern: &[u32],
    with_pos: bool,
    slab: Option<&Slab>,
) -> (Result, Option<Vec<usize>>) {
    // Assume that pattern is given in lowercase if case-insensitive.
    // First check if there's a match and calculate bonus for each position.
    // If the input string is too long, consider finding the matching chars in
    // this phase as well (non-optimal alignment).
    let m = pattern.len();
    if m == 0 {
        return (
            Result {
                start: 0,
                end: 0,
                score: 0,
            },
            with_pos.then(Vec::new),
        );
    }
    let mut n = input.length();
    if m > n {
        return (Result::NO_MATCH, None);
    }

    // Since O(nm) algorithm can be prohibitively expensive for large input,
    // we fall back to the greedy algorithm. Also, we should not allow a very
    // long pattern to avoid 16-bit integer overflow in the score matrix. 1000
    // is a safe limit.
    let v1_fallback = m > 1000
        || slab.is_some_and(|s| (n as i64) * (m as i64) > s.i16_cap() as i64);
    if v1_fallback {
        return fuzzy_match_v1(t, case_sensitive, normalize, forward, input, pattern, with_pos);
    }

    // Single-character ASCII pattern needs neither the prefilter nor the
    // score matrix
    if m == 1 && input.is_bytes() && pattern[0] < 0x80 {
        return fuzzy_match_v2_single(t, case_sensitive, forward, input, pattern[0] as u8, with_pos);
    }

    // Phase 1. Optimized search for ASCII string
    let Some((min_idx, max_idx)) = ascii_fuzzy_index(input, pattern, case_sensitive) else {
        return (Result::NO_MATCH, None);
    };
    n = max_idx - min_idx;

    // Two-character ASCII pattern: rows 0 and 1 collapse to scalar running
    // state, so the general score arrays are unnecessary
    if m == 2 && input.is_bytes() && pattern[0] < 0x80 && pattern[1] < 0x80 {
        return fuzzy_match_v2_two(
            t,
            case_sensitive,
            forward,
            input,
            pattern[0] as u8,
            pattern[1] as u8,
            min_idx,
            max_idx,
            with_pos,
        );
    }

    // Score matrices, row 0 first
    let mut h0 = vec![0i16; n];
    let mut c0 = vec![0i16; n];
    // Bonus point for each position
    let mut b_bonus = vec![0i16; n];
    // The first occurrence of each character in the pattern
    let mut f = vec![0i32; m];
    // Rune array
    let mut t_runes = vec![0u32; n];
    input.copy_runes(&mut t_runes, min_idx);

    // Phase 2. Calculate bonus for each point
    let (mut max_score, mut max_score_pos) = (0i16, 0usize);
    let (mut pidx, mut last_idx) = (0usize, 0usize);
    let pchar0 = pattern[0];
    let mut pchar = pchar0;
    let mut prev_h0 = 0i16;
    let mut prev_class = t.initial_char_class;
    let mut in_gap = false;
    for off in 0..t_runes.len() {
        let mut ch = t_runes[off];
        let class;
        if ch <= 0x7F {
            class = t.ascii_char_classes[ch as usize];
            if !case_sensitive && class == CharClass::Upper {
                ch += 32;
                t_runes[off] = ch;
            }
        } else {
            class = char_class_of_non_ascii(t, ch);
            if !case_sensitive && class == CharClass::Upper {
                ch = unicodetables::to_lower(ch);
            }
            if normalize {
                ch = normalize_rune(ch);
            }
            t_runes[off] = ch;
        }

        let bonus = t.bonus_matrix[prev_class as usize][class as usize];
        b_bonus[off] = bonus;
        prev_class = class;

        if ch == pchar {
            if pidx < m {
                f[pidx] = off as i32;
                pidx += 1;
                pchar = pattern[pidx.min(m - 1)];
            }
            last_idx = off;
        }

        if ch == pchar0 {
            let score =
                SCORE_MATCH.wrapping_add(bonus.wrapping_mul(BONUS_FIRST_CHAR_MULTIPLIER));
            h0[off] = score;
            c0[off] = 1;
            if m == 1 && ((forward && score > max_score) || (!forward && score >= max_score)) {
                max_score = score;
                max_score_pos = off;
                if forward && bonus >= BONUS_BOUNDARY {
                    break;
                }
            }
            in_gap = false;
        } else {
            h0[off] = if in_gap {
                prev_h0.wrapping_add(SCORE_GAP_EXTENSION)
            } else {
                prev_h0.wrapping_add(SCORE_GAP_START)
            }
            .max(0);
            c0[off] = 0;
            in_gap = true;
        }
        prev_h0 = h0[off];
    }
    if pidx != m {
        return (Result::NO_MATCH, None);
    }
    if m == 1 {
        let result = Result {
            start: (min_idx + max_score_pos) as i32,
            end: (min_idx + max_score_pos + 1) as i32,
            score: max_score as i32,
        };
        if !with_pos {
            return (result, None);
        }
        return (result, Some(vec![min_idx + max_score_pos]));
    }

    // Phase 3. Fill in score matrix (H)
    // Unlike the original algorithm, we do not allow omission.
    let f0 = f[0] as usize;
    let width = last_idx - f0 + 1;
    let mut h = vec![0i16; width * m];
    h[..width].copy_from_slice(&h0[f0..last_idx + 1]);

    // Possible length of consecutive chunk at each position.
    let mut c = vec![0i16; width * m];
    c[..width].copy_from_slice(&c0[f0..last_idx + 1]);

    // Fsub := F[1:], Psub := pattern[1:]
    for sub in 0..m - 1 {
        let f_col = f[sub + 1] as usize;
        let pchar = pattern[sub + 1];
        let pidx = sub + 1;
        let row = pidx * width;
        let mut in_gap = false;
        // Tsub := T[f_col..last_idx+1]; the C/H/B sub-slices all start at
        // column f_col of their row (or one row up / one column left for the
        // diagonal and left views) and span Tsub.
        let tsub_len = last_idx + 1 - f_col;
        let base = row + f_col - f0;
        // Hleft[0] = 0
        h[base - 1] = 0;
        for k in 0..tsub_len {
            let col = k + f_col;
            let ch = t_runes[f_col + k];
            let (mut s1, mut consecutive) = (0i16, 0i16);

            let hleft = h[base - 1 + k];
            let s2 = if in_gap {
                hleft.wrapping_add(SCORE_GAP_EXTENSION)
            } else {
                hleft.wrapping_add(SCORE_GAP_START)
            };

            if pchar == ch {
                s1 = h[base - 1 - width + k].wrapping_add(SCORE_MATCH);
                let mut bb = b_bonus[f_col + k];
                consecutive = c[base - 1 - width + k].wrapping_add(1);
                if consecutive > 1 {
                    // Go: B[col-int(consecutive)+1], signed left-to-right:
                    // col-consecutive can be -1 before the +1, so keep the
                    // intermediate signed. It lands in [0, col-1].
                    let fb = b_bonus[(col as i64 - consecutive as i64 + 1) as usize];
                    // Break consecutive chunk
                    if bb >= BONUS_BOUNDARY && bb > fb {
                        consecutive = 1;
                    } else {
                        bb = bb.max(BONUS_CONSECUTIVE).max(fb);
                    }
                }
                if s1.wrapping_add(bb) < s2 {
                    s1 = s1.wrapping_add(b_bonus[f_col + k]);
                    consecutive = 0;
                } else {
                    s1 = s1.wrapping_add(bb);
                }
            }
            c[base + k] = consecutive;

            in_gap = s1 < s2;
            let score = s1.max(s2).max(0);
            if pidx == m - 1 && ((forward && score > max_score) || (!forward && score >= max_score))
            {
                max_score = score;
                max_score_pos = col;
            }
            h[base + k] = score;
        }
    }

    // Phase 4. (Optional) Backtrace to find character positions. Without the
    // backtrace Go keeps j = f0 for the start offset (the accurate offset
    // costs the backtrace, and the option has lost its importance).
    let mut pos = with_pos.then(|| Vec::with_capacity(m));
    let j_final;
    if let Some(pos) = &mut pos {
        let mut i = m - 1;
        let mut j = max_score_pos;
        let mut prefer_match = true;
        loop {
            let i_base = i * width;
            let j0 = j - f0;
            let s = h[i_base + j0];

            let (mut s1, mut s2) = (0i16, 0i16);
            if i > 0 && j >= f[i] as usize {
                s1 = h[i_base - width + j0 - 1];
            }
            if j > f[i] as usize {
                s2 = h[i_base + j0 - 1];
            }

            let row = i;
            if s > s1 && (s > s2 || (s == s2 && prefer_match)) {
                pos.push(j + min_idx);
                if i == 0 {
                    break;
                }
                i -= 1;
            }
            // Row below is only written from column F[row+1]; don't read
            // unwritten data left of it
            prefer_match = c[i_base + j0] > 1
                || (row + 1 < m
                    && j < last_idx
                    && (j + 1) as i32 >= f[row + 1]
                    && c[i_base + width + j0 + 1] > 0);
            j -= 1;
        }
        j_final = j;
    } else {
        j_final = f0;
    }
    // Start offset we return here is only relevant when begin tiebreak is
    // used. However finding the accurate offset requires backtracking, and we
    // don't want to pay extra cost for the option that has lost its
    // importance.
    (
        Result {
            start: (min_idx + j_final) as i32,
            end: (min_idx + max_score_pos + 1) as i32,
            score: max_score as i32,
        },
        pos,
    )
}

/// `calculateScore` (algo.go): implements the same sorting criteria as V2 for
/// a located [sidx, eidx) span. The parameter list mirrors the Go signature
/// one-for-one, hence the lint allowance.
#[allow(clippy::too_many_arguments)]
fn calculate_score(
    t: &Tables,
    case_sensitive: bool,
    normalize: bool,
    text: &Chars,
    pattern: &[u32],
    sidx: usize,
    eidx: usize,
    with_pos: bool,
) -> (i32, Option<Vec<usize>>) {
    let (mut pidx, mut score) = (0usize, 0i64);
    let mut in_gap = false;
    let mut consecutive = 0usize;
    let mut first_bonus = 0i16;
    let mut pos = with_pos.then(|| Vec::with_capacity(pattern.len()));
    let mut prev_class = t.initial_char_class;
    if sidx > 0 {
        prev_class = char_class_of(t, text.get(sidx - 1));
    }
    for idx in sidx..eidx {
        let mut ch = text.get(idx);
        let class = char_class_of(t, ch);
        if !case_sensitive {
            if (0x41..=0x5A).contains(&ch) {
                ch += 32;
            } else if ch > 0x7F {
                ch = unicodetables::to_lower(ch);
            }
        }
        // pattern is already normalized
        if normalize {
            ch = normalize_rune(ch);
        }
        if ch == pattern[pidx] {
            if let Some(pos) = &mut pos {
                pos.push(idx);
            }
            score += SCORE_MATCH as i64;
            let mut bonus = t.bonus_matrix[prev_class as usize][class as usize];
            if consecutive == 0 {
                first_bonus = bonus;
            } else {
                // Break consecutive chunk
                if bonus >= BONUS_BOUNDARY && bonus > first_bonus {
                    first_bonus = bonus;
                }
                bonus = bonus.max(first_bonus).max(BONUS_CONSECUTIVE);
            }
            if pidx == 0 {
                score += i64::from(bonus.wrapping_mul(BONUS_FIRST_CHAR_MULTIPLIER));
            } else {
                score += i64::from(bonus);
            }
            in_gap = false;
            consecutive += 1;
            pidx += 1;
        } else {
            if in_gap {
                score += SCORE_GAP_EXTENSION as i64;
            } else {
                score += SCORE_GAP_START as i64;
            }
            in_gap = true;
            consecutive = 0;
            first_bonus = 0;
        }
        prev_class = class;
    }
    (score as i32, pos)
}

/// `FuzzyMatchV1` (algo.go): performs fuzzy-match with the greedy O(n)
/// algorithm. `slab` is accepted for API parity with V2 but unused.
pub fn fuzzy_match_v1(
    t: &Tables,
    case_sensitive: bool,
    normalize: bool,
    forward: bool,
    text: &Chars,
    pattern: &[u32],
    with_pos: bool,
) -> (Result, Option<Vec<usize>>) {
    if pattern.is_empty() {
        return (
            Result {
                start: 0,
                end: 0,
                score: 0,
            },
            None,
        );
    }
    if ascii_fuzzy_index(text, pattern, case_sensitive).is_none() {
        return (Result::NO_MATCH, None);
    }

    let mut pidx = 0i64;
    let mut sidx = -1i64;
    let mut eidx = -1i64;

    let len_runes = text.length();
    let len_pattern = pattern.len();

    for index in 0..len_runes {
        let mut ch = text.get(index_at(index, len_runes, forward));
        // This is considerably faster than blindly applying strings.ToLower to
        // the whole string
        if !case_sensitive {
            if (0x41..=0x5A).contains(&ch) {
                ch += 32;
            } else if ch > 0x7F {
                ch = unicodetables::to_lower(ch);
            }
        }
        if normalize {
            ch = normalize_rune(ch);
        }
        let pchar = pattern[index_at(pidx as usize, len_pattern, forward)];
        if ch == pchar {
            if sidx < 0 {
                sidx = index as i64;
            }
            pidx += 1;
            if pidx == len_pattern as i64 {
                eidx = index as i64 + 1;
                break;
            }
        }
    }

    if sidx >= 0 && eidx >= 0 {
        let mut pidx = len_pattern as i64 - 1;
        let mut sidx = sidx;
        let mut index = eidx - 1;
        while index >= sidx {
            let tidx = index_at(index as usize, len_runes, forward);
            let mut ch = text.get(tidx);
            if !case_sensitive {
                if (0x41..=0x5A).contains(&ch) {
                    ch += 32;
                } else if ch > 0x7F {
                    ch = unicodetables::to_lower(ch);
                }
            }
            if normalize {
                ch = normalize_rune(ch);
            }

            let pchar = pattern[index_at(pidx as usize, len_pattern, forward)];
            if ch == pchar {
                pidx -= 1;
                if pidx < 0 {
                    sidx = index;
                    break;
                }
            }
            index -= 1;
        }

        let (sidx, eidx) = if !forward {
            (len_runes - eidx as usize, len_runes - sidx as usize)
        } else {
            (sidx as usize, eidx as usize)
        };

        let (score, pos) =
            calculate_score(t, case_sensitive, normalize, text, pattern, sidx, eidx, with_pos);
        (
            Result {
                start: sidx as i32,
                end: eidx as i32,
                score,
            },
            pos,
        )
    } else {
        (Result::NO_MATCH, None)
    }
}
