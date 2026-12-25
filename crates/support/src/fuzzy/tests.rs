//! Test suite for the fuzzy port.
//!
//! Every Go `func Test` and `t.Run` subtest in pkg/fuzzy, pkg/fuzzy/fzfalgo
//! and pkg/fuzzy/fzfutil has a Rust counterpart here, 1:1; the full mapping
//! (with counts) lives in docs/port/support.md. The two upstream-parity
//! tests cannot call the live upstream package from Rust, so they replay the
//! recorded golden fixtures (same corpus generator, seed and flag matrix,
//! recorded from the Go reference through the same code paths).
//!
//! | Go test | Rust test |
//! |---|---|
//! | fuzzy_test.go TestScore (26 t.Run subtests) | score_01 … score_26 (26 fns, one per row) |
//! | fuzzy_test.go TestScoreRanksCloserMatchesHigher | test_score_ranks_closer_matches_higher |
//! | parity_test.go TestScoreParityWithUpstream (4000 cases) | test_golden_parity_score |
//! | normalize_test.go TestNormalizedKeysAreFlagged | test_normalized_keys_are_flagged |
//! | normalize_test.go TestMayFoldToASCIIIsSuperset | test_may_fold_to_ascii_is_superset |
//! | normalize_test.go TestNormalizeRune | test_normalize_rune |
//! | algo_parity_test.go TestFuzzyMatchV2ParityWithUpstream / "uninitialized" | test_golden_uninitialized |
//! | … / "default" | test_golden_default |
//! | … / "path" | test_golden_path |
//! | … / "history" | test_golden_history |
//! | … require.True(Init(scheme)) ×3 | test_init_schemes (+ expect() in each replay) |
//! | … require.False(Init("bogus")) | test_init_bogus |
//! | chars_test.go TestToCharsASCII | test_to_chars_ascii |
//! | chars_test.go TestToCharsUnicode | test_to_chars_unicode |
//! | chars_test.go TestToCharsNoFold | test_to_chars_no_fold |
//! | chars_test.go TestToCharsInvalidUTF8 | test_to_chars_invalid_utf8 |
//! | chars_test.go TestToCharsEmpty | test_to_chars_empty |
//! | chars_test.go TestMayFoldToASCII | test_may_fold_to_ascii |
//! | (no Go counterpart — superset spot check) | test_foldset_flagged |

use crate::fuzzy::fzfalgo::normalize::{NORMALIZED, normalize_rune};
use crate::fuzzy::fzfalgo::{Tables, fuzzy_match_v2};
use crate::fuzzy::fzfutil::{self, Chars, Slab, make_slab, to_chars};
use crate::fuzzy::unicodetables;
use crate::fuzzy::{score, score_bytes};

use serde_json::Value;

fn runes(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

fn chars_of(s: &str) -> Vec<char> {
    s.chars().collect()
}

// ---------------------------------------------------------------------------
// pkg/fuzzy/fuzzy_test.go
// ---------------------------------------------------------------------------

/// One row of fuzzy_test.go TestScore's table, as its own test fn so the
/// Rust count matches Go's 26 t.Run subtests 1:1. The scores were recorded
/// from upstream fzf v0.74.4 as the deferred toolset called it (uninitialized
/// state); see docs/port/support.md.
macro_rules! score_case {
    ($name:ident, $text:expr, $pattern:expr, $score:expr, $matched:expr) => {
        #[test]
        fn $name() {
            let (got_score, got_matched) = score($text, &chars_of($pattern));
            assert_eq!(
                got_matched, $matched,
                "{:?}/{:?}: matched",
                $text, $pattern
            );
            assert_eq!(got_score, $score, "{:?}/{:?}: score", $text, $pattern);
        }
    };
}

// fuzzy_test.go TestScore rows 1-8: "read_file Reads a file from disk".
score_case!(score_01_empty_pattern, "read_file Reads a file from disk", "", 0, true);
score_case!(score_02_r, "read_file Reads a file from disk", "r", 16, true);
score_case!(score_03_rf, "read_file Reads a file from disk", "rf", 26, true);
score_case!(score_04_read, "read_file Reads a file from disk", "read", 76, true);
score_case!(score_05_read_file, "read_file Reads a file from disk", "read file", 157, true);
score_case!(score_06_disk, "read_file Reads a file from disk", "disk", 76, true);
score_case!(score_07_xyz, "read_file Reads a file from disk", "xyz", 0, false);
score_case!(
    score_08_full_repeat,
    "read_file Reads a file from disk",
    "read_file reads a file from disk!",
    0,
    false
);
// Rows 9-11.
score_case!(score_09_abc, "ab", "abc", 0, false);
score_case!(score_10_empty_empty, "", "", 0, true);
score_case!(score_11_empty_a, "", "a", 0, false);
// Rows 12-15: uppercase ASCII text. The one- and two-character fast paths
// fold case; the general path only does once Init has run.
score_case!(score_12_readfile_r, "ReadFile", "r", 16, true);
score_case!(score_13_readfile_rf, "ReadFile", "rf", 27, true);
score_case!(score_14_readfile_rea, "ReadFile", "rea", 0, false);
score_case!(score_15_readfile_file, "ReadFile", "file", 0, false);
// Rows 16-20: text is normalized, the pattern is assumed to be already.
score_case!(score_16_cafe_latte_cafe, "caf\u{e9} latte", "cafe", 76, true);
score_case!(score_17_cafe_latte_acute, "caf\u{e9} latte", "caf\u{e9}", 0, false);
score_case!(
    score_18_fullwidth_full,
    "\u{ff26}\u{ff55}\u{ff4c}\u{ff4c}\u{ff57}\u{ff49}\u{ff44}\u{ff54}\u{ff48} tool",
    "full",
    76,
    true
);
score_case!(score_19_strasse_stras, "stra\u{df}e", "stras", 96, true);
score_case!(score_20_strasse_strasse, "stra\u{df}e", "strasse", 0, false);
// Rows 21-26: CJK, emoji, and a raw 0xFF byte.
score_case!(
    score_21_cjk_kensaku,
    "\u{65e5}\u{672c}\u{8a9e} \u{691c}\u{7d22}",
    "\u{691c}\u{7d22}",
    36,
    true
);
score_case!(
    score_22_cjk_honsaku,
    "\u{65e5}\u{672c}\u{8a9e} \u{691c}\u{7d22}",
    "\u{672c}\u{7d22}",
    27,
    true
);
score_case!(score_23_cjk_x, "\u{65e5}\u{672c}\u{8a9e} \u{691c}\u{7d22}", "x", 0, false);
score_case!(
    score_24_rocket_rocket,
    "\u{1f680} launch rocket",
    "rocket",
    116,
    true
);
score_case!(
    score_25_rocket_emoji,
    "\u{1f680} launch rocket",
    "\u{1f680}r",
    22,
    true
);

/// Row 26 of the Go table carries a raw 0xFF byte, which &str cannot hold:
/// Go strings are byte sequences, so this goes through the byte-level mirror
/// of Score.
#[test]
fn score_26_invalid_utf8_ab() {
    let (got_score, got_matched) = score_bytes(b"a\xFFb", &runes("ab"));
    assert!(got_matched, "a\\xffb/ab: matched");
    assert_eq!(got_score, 29, "a\\xffb/ab: score");
}

/// fuzzy_test.go TestScoreRanksCloserMatchesHigher.
#[test]
fn test_score_ranks_closer_matches_higher() {
    let pattern = chars_of("read");
    let (exact, ok) = score("read", &pattern);
    assert!(ok);
    let (spread, ok) = score("r e a d", &pattern);
    assert!(ok);
    assert!(exact > spread, "exact {exact} should beat spread {spread}");
}

// ---------------------------------------------------------------------------
// pkg/fuzzy/fzfalgo/normalize_test.go
// ---------------------------------------------------------------------------

/// normalize_test.go TestNormalizedKeysAreFlagged: normalizeRune skips the
/// map lookup for runes the fold bitmap rejects, so every key must be
/// flagged or normalization would silently stop for it.
#[test]
fn test_normalized_keys_are_flagged() {
    for (r, n) in NORMALIZED {
        assert!(
            fzfutil::may_fold_to_ascii(r),
            "normalized[{r:#X}] = {n:?} is not flagged"
        );
        assert!(n < 0x80, "normalized[{r:#X}] = {n:?} is not ASCII");
    }
}

/// normalize_test.go TestMayFoldToASCIIIsSuperset: the prefilter trusts the
/// bitmap to be a superset of everything case folding can turn into ASCII.
#[test]
fn test_may_fold_to_ascii_is_superset() {
    for r in 0x80..=0x10FFFF {
        if unicodetables::to_lower(r) < 0x80 || unicodetables::to_upper(r) < 0x80 {
            assert!(
                fzfutil::may_fold_to_ascii(r),
                "{r:#X} folds to ASCII but is not flagged"
            );
        }
    }
}

/// normalize_test.go TestNormalizeRune.
#[test]
fn test_normalize_rune() {
    assert_eq!(normalize_rune('\u{e9}' as u32), 'e' as u32);
    assert_eq!(normalize_rune('\u{ff21}' as u32), 'A' as u32);
    assert_eq!(normalize_rune('\u{df}' as u32), 's' as u32);
    assert_eq!(normalize_rune('e' as u32), 'e' as u32);
    assert_eq!(normalize_rune('\u{65e5}' as u32), '\u{65e5}' as u32);
    // Flagged by the bitmap but not in the table, must pass through
    assert_eq!(normalize_rune('\u{e6}' as u32), '\u{e6}' as u32);
}

/// Extra spot check beyond the Go tests: golden_foldset.json records the
/// corpus runes whose Go simple case mapping folds to ASCII; the bitmap must
/// flag all of them or the prefilter would miss their folds.
#[test]
fn test_foldset_flagged() {
    let raw = std::fs::read_to_string(testdata_path("golden_foldset.json")).expect("foldset");
    let foldset: Vec<u32> = serde_json::from_str(&raw).expect("foldset json");
    assert_eq!(foldset, vec![0x0130, 0x0131, 0x017F, 0x212A]);
    for &r in &foldset {
        assert!(fzfutil::may_fold_to_ascii(r), "{r:#X} not flagged");
    }
}

// ---------------------------------------------------------------------------
// pkg/fuzzy/fzfutil/chars_test.go
// ---------------------------------------------------------------------------

/// chars_test.go TestToCharsASCII.
#[test]
fn test_to_chars_ascii() {
    let chars = to_chars(b"read_file");

    assert!(chars.is_bytes());
    assert!(!chars.may_fold_to_ascii());
    assert!(chars.runes().is_none());
    assert_eq!(chars.bytes(), Some(&b"read_file"[..]));
    assert_eq!(chars.length(), 9);
    assert_eq!(chars.get(4), '_' as u32);

    let mut dest = [0u32; 4];
    chars.copy_runes(&mut dest, 5);
    assert_eq!(dest, [b'f' as u32, b'i' as u32, b'l' as u32, b'e' as u32]);
}

/// chars_test.go TestToCharsUnicode.
#[test]
fn test_to_chars_unicode() {
    let chars = to_chars("caf\u{e9} \u{65e5}\u{672c}".as_bytes());

    assert!(!chars.is_bytes());
    assert!(chars.may_fold_to_ascii(), "\u{e9} folds to e");
    assert!(chars.bytes().is_none());
    let expected = runes("caf\u{e9} \u{65e5}\u{672c}");
    assert_eq!(chars.runes(), Some(&expected[..]));
    assert_eq!(chars.length(), 7);
    assert_eq!(chars.get(3), '\u{e9}' as u32);

    let mut dest = [0u32; 2];
    chars.copy_runes(&mut dest, 5);
    assert_eq!(dest, [0x65E5, 0x672C]);
}

/// chars_test.go TestToCharsNoFold.
#[test]
fn test_to_chars_no_fold() {
    let chars = to_chars("\u{65e5}\u{672c}\u{8a9e} \u{1f680}".as_bytes());

    assert!(!chars.is_bytes());
    assert!(!chars.may_fold_to_ascii(), "CJK and emoji never fold to ASCII");
}

/// chars_test.go TestToCharsInvalidUTF8: one RuneError per invalid byte,
/// matching upstream's utf8.DecodeRune loop.
#[test]
fn test_to_chars_invalid_utf8() {
    let chars = to_chars(&[b'a', 0xFF, 0xC3, b'b']);

    assert_eq!(chars.length(), 4);
    assert_eq!(
        chars.runes(),
        Some(&[b'a' as u32, 0xFFFD, 0xFFFD, b'b' as u32][..])
    );
}

/// chars_test.go TestToCharsEmpty.
#[test]
fn test_to_chars_empty() {
    let chars = to_chars(&[]);

    assert!(chars.is_bytes());
    assert_eq!(chars.length(), 0);
}

/// chars_test.go TestMayFoldToASCII.
#[test]
fn test_may_fold_to_ascii() {
    for &r in &[0x00E9u32, 0x00DF, 0x212A, 0xFF21, 0x0131] {
        assert!(fzfutil::may_fold_to_ascii(r), "{r:#X}");
    }
    for &r in &[b'a' as u32, b' ' as u32, 0x65E5, 0x0430, 0x1F680, 0x2014] {
        assert!(!fzfutil::may_fold_to_ascii(r), "{r:#X}");
    }
    // Go: MayFoldToASCII(-1); the wrapping range check rejects it
    assert!(!fzfutil::may_fold_to_ascii(u32::MAX));
}

// ---------------------------------------------------------------------------
// Golden replay of the upstream-parity tests
// ---------------------------------------------------------------------------
//
// algo_parity_test.go TestFuzzyMatchV2ParityWithUpstream and parity_test.go
// TestScoreParityWithUpstream compare against the live upstream package,
// which Rust cannot import. Instead the corpora were recorded from the Go
// reference (recorder main.go, same alphabets/seed/flag matrix as the Go
// tests) into testdata/*.jsonl, and the port replays them. The replay also
// verifies Chars equivalence: the fixtures were recorded through Go's
// ToChars, so any divergence in the Rust decoder changes the scores.
//
// Deviation: the scheme corpus records 400 of the 1500 cases the Go parity
// test generates (same deterministic stream, same seed; the flag matrix and
// slab variants are identical), to keep the fixtures small.

fn testdata_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/fuzzy/testdata")
        .join(name)
}

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks(2)
        .map(|pair| {
            let s = std::str::from_utf8(pair).expect("ascii hex");
            u8::from_str_radix(s, 16).expect("valid hex")
        })
        .collect()
}

fn pattern_of(v: &Value) -> Vec<u32> {
    match &v["p"] {
        // Go marshals a nil/empty pattern slice as JSON null.
        Value::Null => Vec::new(),
        Value::Array(arr) => arr
            .iter()
            .map(|x| x.as_u64().expect("rune") as u32)
            .collect(),
        other => panic!("pattern: unexpected {other}"),
    }
}

/// requireParity's body: every case against every flag combination and slab
/// variant, comparing start/end/score and the position array.
fn replay_parity(file: &str, tables: &Tables) {
    let raw = std::fs::read_to_string(testdata_path(file)).expect("fixture");
    let mut n_cases = 0;
    for line in raw.lines() {
        let v: Value = serde_json::from_str(line).expect("fixture json");
        let bytes = hex_to_bytes(v["t"].as_str().expect("t"));
        let chars = to_chars(&bytes);
        let pattern = pattern_of(&v);

        // Reused across the 16 flag calls on purpose, as in the Go test:
        // the backtrace guards against reading stale slab data, and reuse
        // is what makes stale data exist. The Rust port allocates fresh
        // buffers, so only the i16 capacity feeds the V1 fallback.
        let slabs: [(&str, Option<Slab>); 3] = [
            ("nil", None),
            ("tiny", Some(make_slab(64, 8))),
            ("sized", Some(make_slab(100 * 1024, 2048))),
        ];
        for (slab_name, slab) in slabs {
            let combos = &v["r"][slab_name];
            let obj = combos.as_object().expect("flag map");
            assert_eq!(obj.len(), 16, "{file} case {n_cases}: flag count");
            for (key, want) in obj {
                let flags: Vec<bool> = key.chars().map(|c| c == '1').collect();
                let (res, pos) = fuzzy_match_v2(
                    tables,
                    flags[0],
                    flags[1],
                    flags[2],
                    &chars,
                    &pattern,
                    flags[3],
                    slab.as_ref(),
                );
                let want = want.as_array().expect("result array");
                let ctx = format!("{file} case {n_cases} slab {slab_name} flags {key}");
                assert_eq!(
                    res.start,
                    want[0].as_i64().expect("start") as i32,
                    "{ctx}: start"
                );
                assert_eq!(res.end, want[1].as_i64().expect("end") as i32, "{ctx}: end");
                assert_eq!(res.score, want[2].as_i64().expect("score") as i32, "{ctx}: score");
                match &want[3] {
                    Value::Null => {
                        assert!(pos.is_none(), "{ctx}: pos expected nil, got {pos:?}");
                    }
                    Value::Array(want_pos) => {
                        let got = pos.unwrap_or_else(|| panic!("{ctx}: pos expected {want_pos:?}"));
                        assert_eq!(got.len(), want_pos.len(), "{ctx}: pos length");
                        for (g, w) in got.iter().zip(want_pos) {
                            assert_eq!(*g as i64, w.as_i64().expect("pos"), "{ctx}: pos value");
                        }
                    }
                    other => panic!("{ctx}: pos unexpected {other}"),
                }
            }
        }
        n_cases += 1;
    }
    assert_eq!(n_cases, 400, "{file}: case count");
}

/// algo_parity_test.go TestFuzzyMatchV2ParityWithUpstream, subtest
/// "uninitialized" (the state pkg/fuzzy uses).
#[test]
fn test_golden_uninitialized() {
    replay_parity("golden_uninit.jsonl", &Tables::uninitialized());
}

/// … subtest "default" (require.True(Init("default")) via expect).
#[test]
fn test_golden_default() {
    replay_parity("golden_default.jsonl", &Tables::init("default").expect("init default"));
}

/// … subtest "path".
#[test]
fn test_golden_path() {
    replay_parity("golden_path.jsonl", &Tables::init("path").expect("init path"));
}

/// … subtest "history".
#[test]
fn test_golden_history() {
    replay_parity("golden_history.jsonl", &Tables::init("history").expect("init history"));
}

/// … require.True(t, fzfalgo.Init(scheme)) for each scheme.
#[test]
fn test_init_schemes() {
    for scheme in ["default", "path", "history"] {
        assert!(Tables::init(scheme).is_some(), "Init({scheme})");
    }
}

/// … require.False(t, fzfalgo.Init("bogus")).
#[test]
fn test_init_bogus() {
    assert!(Tables::init("bogus").is_none());
}

/// parity_test.go TestScoreParityWithUpstream: 4000 recorded cases through
/// the Score code path (FuzzyMatchV2(false, true, true, ..., true, nil),
/// uninitialized).
#[test]
fn test_golden_parity_score() {
    let tables = Tables::uninitialized();
    let raw = std::fs::read_to_string(testdata_path("golden_parity.jsonl")).expect("fixture");
    let mut n_cases = 0;
    for line in raw.lines() {
        let v: Value = serde_json::from_str(line).expect("fixture json");
        let bytes = hex_to_bytes(v["t"].as_str().expect("t"));
        let pattern = pattern_of(&v);
        let chars: Chars = to_chars(&bytes);
        let (res, _) = fuzzy_match_v2(&tables, false, true, true, &chars, &pattern, true, None);
        let want_score = v["s"].as_i64().expect("s") as i32;
        let want_matched = v["m"].as_bool().expect("m");
        assert_eq!(res.score, want_score, "case {n_cases}: score");
        assert_eq!(res.start >= 0, want_matched, "case {n_cases}: matched");
        n_cases += 1;
    }
    assert_eq!(n_cases, 4000, "case count");
}