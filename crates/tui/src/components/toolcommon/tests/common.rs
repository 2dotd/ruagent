//! Port of `common_test.go`.
//!
//! `BenchmarkWrapLines` is skipped (ledger: no Rust counterpart harness
//! in this wave).

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::components::toolcommon::{
    extract_field, format_duration, long_running_warning, parse_args, stable_extractor,
    try_fix_partial_json, wrap_lines, wrap_lines_words, truncate_text, rune_width,
};
use crate::types::{Message, ToolStatus};

#[derive(serde::Deserialize, Debug)]
struct TestArgs {
    #[serde(default)]
    path: String,
    #[serde(default)]
    cmd: String,
}

/// `TestTryFixPartialJSON`.
#[test]
fn test_try_fix_partial_json() {
    let tests = [
        ("empty string", "", "", false),
        ("not json object", "hello", "hello", false),
        ("just opening brace", "{", "{}", true),
        ("partial key", "{\"path", "{\"path\"}", true),
        ("key with colon", "{\"path\":", "{\"path\":}", true),
        (
            "incomplete string value",
            "{\"path\": \"/tmp/fi",
            "{\"path\": \"/tmp/fi\"}",
            true,
        ),
        (
            "complete string missing brace",
            "{\"path\": \"/tmp/file\"",
            "{\"path\": \"/tmp/file\"}",
            true,
        ),
        (
            "trailing comma",
            "{\"path\": \"/tmp/file\",",
            "{\"path\": \"/tmp/file\",}",
            true,
        ),
        (
            "nested object incomplete",
            "{\"outer\": {\"inner\": \"val",
            "{\"outer\": {\"inner\": \"val\"}}",
            true,
        ),
        (
            "array incomplete",
            "{\"paths\": [\"/tmp/a\", \"/tmp/b",
            "{\"paths\": [\"/tmp/a\", \"/tmp/b\"]}",
            true,
        ),
        (
            "escaped quote in string",
            "{\"msg\": \"hello \\\"world",
            "{\"msg\": \"hello \\\"world\"}",
            true,
        ),
        (
            "complete json",
            "{\"path\": \"/tmp/file\"}",
            "{\"path\": \"/tmp/file\"}",
            true,
        ),
    ];

    for (name, input, expected, should_fix) in tests {
        let (result, ok) = try_fix_partial_json(input);
        assert_eq!(should_fix, ok, "{name}");
        assert_eq!(expected, result, "{name}");
    }
}

/// `TestExtractFieldKeepsLastValueWhenFragmentCannotParse`.
#[test]
fn test_extract_field_keeps_last_value_when_fragment_cannot_parse() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let calls_for_field = Arc::clone(&calls);
    let extract_path = extract_field(move |a: TestArgs| -> String {
        calls_for_field.lock().unwrap().push(a.path.clone());
        a.path.clone()
    });

    assert!(extract_path("").is_empty());
    assert!(extract_path("{}").is_empty());
    assert_eq!("/tmp/file", extract_path("{\"path\": \"/tmp/file\""));
    // The trailing-comma fix stays unparseable, so the last value is kept
    // without the field being called (matching Go's trace).
    assert_eq!("/tmp/file", extract_path("{\"path\": \"/tmp/file\","));
    assert!(extract_path("{\"path\": \"\"}").is_empty());
    // The appended `"` is consumed by the trailing `\` escape, so the
    // repaired JSON stays invalid and the field is not called.
    assert_eq!(
        "/tmp/file",
        extract_path("{\"path\": \"/tmp/file\", \"content\": \"hello\\")
    );
    assert_eq!("/tmp/other", extract_path("{\"path\": \"/tmp/other\"}"));
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            "".to_string(),
            "/tmp/file".to_string(),
            "".to_string(),
            "/tmp/other".to_string()
        ]
    );
}

/// `TestStableExtractorKeepsLastNonEmptyValue`.
#[test]
fn test_stable_extractor_keeps_last_non_empty_value() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let calls_for_extract = Arc::clone(&calls);
    let extract = stable_extractor(move |args: &str| -> String {
        calls_for_extract.lock().unwrap().push(args.to_string());
        args.to_string()
    });

    assert!(extract("").is_empty());
    assert_eq!("first", extract("first"));
    assert_eq!("first", extract(""));
    assert_eq!("second", extract("second"));
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            "".to_string(),
            "first".to_string(),
            "".to_string(),
            "second".to_string()
        ]
    );
}

/// `TestParsePartialArgs`.
#[test]
fn test_parse_partial_args() {
    let tests = [
        (
            "complete JSON",
            "{\"path\": \"/tmp/file\", \"cmd\": \"ls -la\"}",
            "/tmp/file",
            "ls -la",
            false,
        ),
        (
            "partial JSON - missing closing brace",
            "{\"path\": \"/tmp/file\"",
            "/tmp/file",
            "",
            false,
        ),
        (
            "partial JSON - incomplete string value",
            "{\"path\": \"/tmp/fi",
            "/tmp/fi",
            "",
            false,
        ),
        ("partial JSON - only key", "{\"path\":", "", "", true),
        ("empty string", "", "", "", true),
        ("just opening brace", "{", "", "", false),
        (
            "nested object in progress",
            "{\"path\": \"/tmp\", \"nested\": {\"key\": \"val",
            "/tmp",
            "",
            false,
        ),
        (
            "array value in progress",
            "{\"path\": \"/tmp\", \"items\": [\"a\", \"b",
            "/tmp",
            "",
            false,
        ),
    ];

    for (name, input, want_path, want_cmd, want_err) in tests {
        match parse_args::<TestArgs>(input) {
            Ok(result) => {
                assert!(!want_err, "{name}: unexpected success");
                assert_eq!(want_path, result.path, "{name}");
                assert_eq!(want_cmd, result.cmd, "{name}");
            }
            Err(_) => assert!(want_err, "{name}: unexpected error"),
        }
    }
}

/// `TestWrapLines`.
#[test]
fn test_wrap_lines() {
    let tests = [
        // Basic wrapping cases
        ("simple text within width", "hello world", 20, vec!["hello world"]),
        ("text exactly at width", "hello", 5, vec!["hello"]),
        (
            "single line longer than width",
            "hello world this is a long line",
            10,
            vec!["hello worl", "d this is ", "a long lin", "e"],
        ),
        (
            "text wraps at exact boundary",
            "abcdefghij",
            5,
            vec!["abcde", "fghij"],
        ),
        (
            "text wraps with remainder",
            "abcdefghijk",
            5,
            vec!["abcde", "fghij", "k"],
        ),
        // Multi-line input cases
        (
            "multiple short lines",
            "line1\nline2\nline3",
            10,
            vec!["line1", "line2", "line3"],
        ),
        (
            "mixed short and long lines",
            "short\nthis is a very long line that needs wrapping\nanother",
            10,
            vec!["short", "this is a ", "very long ", "line that ", "needs wrap", "ping", "another"],
        ),
        ("empty lines preserved", "line1\n\nline3", 10, vec!["line1", "", "line3"]),
        (
            "lines with trailing newline",
            "line1\nline2\n",
            10,
            vec!["line1", "line2", ""],
        ),
        // Edge cases
        ("empty string", "", 10, vec![""]),
        ("only newlines", "\n\n\n", 10, vec!["", "", "", ""]),
        ("zero width", "hello world", 0, vec!["hello world"]),
        ("negative width", "hello world", -5, vec!["hello world"]),
        ("width of 1", "hello", 1, vec!["h", "e", "l", "l", "o"]),
        ("single character", "a", 1, vec!["a"]),
        ("single character with large width", "a", 100, vec!["a"]),
        // Boundary and special cases
        (
            "text with spaces at boundaries",
            "hello world test",
            6,
            vec!["hello ", "world ", "test"],
        ),
        (
            "very long single word",
            "supercalifragilisticexpialidocious",
            10,
            vec!["supercalif", "ragilistic", "expialidoc", "ious"],
        ),
        ("multiple consecutive newlines", "a\n\n\nb", 5, vec!["a", "", "", "b"]),
        (
            "line exactly matching width multiple times",
            "12345",
            5,
            vec!["12345"],
        ),
        (
            "unicode characters",
            "héllo wörld",
            8,
            vec!["héllo wö", "rld"],
        ),
        (
            "tabs and special characters",
            "hello\tworld\ntest",
            8,
            vec!["hello\twor", "ld", "test"],
        ),
    ];

    for (name, text, width, expected) in tests {
        let wrapped = wrap_lines(text, width);
        assert_eq!(
            expected,
            wrapped.iter().map(String::as_str).collect::<Vec<_>>(),
            "{name}"
        );
    }
}

/// `TestWrapLinesWords`.
#[test]
fn test_wrap_lines_words() {
    let tests = [
        ("fits on one line", "hello world", 20, vec!["hello world"]),
        ("wraps at word boundary", "hello world foo", 11, vec!["hello world", "foo"]),
        (
            "word exceeds width falls back to rune split",
            "supercalifragilistic",
            10,
            vec!["supercalif", "ragilistic"],
        ),
        (
            "mixed short and long words",
            "hi supercalifragilistic ok",
            10,
            vec!["hi", "supercalif", "ragilistic", "ok"],
        ),
        (
            "multiple lines input",
            "hello world\nfoo bar baz",
            9,
            vec!["hello", "world", "foo bar", "baz"],
        ),
        ("empty string", "", 10, vec![""]),
        ("zero width", "hello world", 0, vec!["hello world"]),
        ("negative width", "hello world", -1, vec!["hello world"]),
        ("single word exactly at width", "hello", 5, vec!["hello"]),
        ("preserves empty lines", "a\n\nb", 10, vec!["a", "", "b"]),
        (
            "each word on its own line",
            "aa bb cc dd",
            3,
            vec!["aa", "bb", "cc", "dd"],
        ),
        ("unicode words", "héllo wörld", 6, vec!["héllo", "wörld"]),
        (
            "over-width whitespace remains unchanged",
            "      ",
            2,
            vec!["      "],
        ),
        (
            "over-width unicode whitespace remains unchanged",
            "\u{2003}\u{2003}\u{2003}",
            1,
            vec!["\u{2003}\u{2003}\u{2003}"],
        ),
        (
            "unicode whitespace separates words",
            "alpha\u{2003}beta\txyz",
            5,
            vec!["alpha", "beta", "xyz"],
        ),
        (
            "zero-width word is not an empty input",
            "\u{0301}      ",
            1,
            vec!["\u{0301}"],
        ),
        (
            "ANSI-only word is not an empty input",
            "\x1b[31m\x1b[0m      ",
            1,
            vec!["\x1b[31m\x1b[0m"],
        ),
        (
            "whitespace fallback among wrapped lines",
            "abcd\n     \nxy z",
            2,
            vec!["ab", "cd", "     ", "xy", "z"],
        ),
        (
            "CJK word exceeds width",
            "你好世界 test",
            5,
            vec!["你好", "世界", "test"],
        ),
    ];

    for (name, text, width, expected) in tests {
        let result = wrap_lines_words(text, width);
        assert_eq!(
            expected,
            result.iter().map(String::as_str).collect::<Vec<_>>(),
            "{name}"
        );
    }
}

/// `TestTruncateText`.
#[test]
fn test_truncate_text() {
    let tests = [
        // Basic cases
        ("text within width", "hello", 10, "hello"),
        ("text exactly at width", "hello", 5, "hello"),
        ("text needs truncation", "hello world", 8, "hello w…"),
        ("truncate to minimum", "hello", 2, "h…"),
        // Edge cases
        ("empty string", "", 10, ""),
        ("width of 1 returns ellipsis only", "hello", 1, "…"),
        ("zero width", "hello", 0, ""),
        ("negative width", "hello", -5, ""),
        ("single character fits", "a", 1, "a"),
        ("single character with larger width", "a", 10, "a"),
        // Unicode handling
        ("unicode within width", "héllo", 10, "héllo"),
        ("unicode needs truncation", "héllo wörld", 8, "héllo w…"),
        ("wide characters (CJK)", "你好世界", 5, "你好…"),
        ("mixed ASCII and wide chars", "hello你好", 8, "hello你…"),
        // Special characters
        ("text with newlines", "hello\nworld", 8, "hello\nworld"),
    ];

    for (name, text, max_width, expected) in tests {
        let result = truncate_text(text, max_width);
        assert_eq!(expected, result, "{name}");
    }
}

/// `TestRuneWidth`.
#[test]
fn test_rune_width() {
    let tests = [
        // ASCII
        (' ', 1),
        ('a', 1),
        ('5', 1),
        ('~', 1),
        // Control characters
        ('\x00', 0),
        ('\t', 0),
        ('\n', 0),
        ('\r', 0),
        ('\x1b', 0),
        ('\x7f', 0),
        // C1 control characters
        ('\u{80}', 0),
        ('\u{9f}', 0),
        // Latin-1 Supplement
        ('\u{a0}', 1),
        ('é', 1),
        ('ñ', 1),
        ('ü', 1),
        // Latin Extended
        ('ā', 1),
        ('ƀ', 1),
        // CJK (double width)
        ('你', 2),
        ('あ', 2),
        ('한', 2),
        // Emoji (typically double width)
        ('🌍', 2),
    ];

    for (r, expected) in tests {
        let result = rune_width(r);
        assert_eq!(expected, result, "rune {r:?} (U+{:04X})", r as u32);
    }
}

/// `TestFormatDuration`.
#[test]
fn test_format_duration() {
    let tests = [
        (Duration::ZERO, "0s"),
        (Duration::from_millis(500), "0s"),
        (Duration::from_secs(1), "1s"),
        (Duration::from_secs(45), "45s"),
        (Duration::from_secs(60), "1m"),
        (Duration::from_secs(90), "1m30s"),
        (Duration::from_secs(135), "2m15s"),
        (Duration::from_secs(5 * 60), "5m"),
    ];
    for (d, want) in tests {
        let got = format_duration(d);
        assert_eq!(want, got, "format_duration({d:?})");
    }
}

/// `TestLongRunningWarning`.
#[test]
fn test_long_running_warning() {
    // no StartedAt
    let msg = Message {
        tool_status: ToolStatus::Running,
        ..Message::default()
    };
    assert!(long_running_warning(&msg).is_empty());
    // under threshold
    let now = SystemTime::now();
    let msg = Message {
        tool_status: ToolStatus::Running,
        started_at: Some(now),
        ..Message::default()
    };
    assert!(long_running_warning(&msg).is_empty());
    // over threshold
    let past = SystemTime::now() - Duration::from_secs(120);
    let msg = Message {
        tool_status: ToolStatus::Running,
        started_at: Some(past),
        ..Message::default()
    };
    assert!(!long_running_warning(&msg).is_empty());
    // completed tool no warning
    let msg = Message {
        tool_status: ToolStatus::Completed,
        started_at: Some(past),
        ..Message::default()
    };
    assert!(long_running_warning(&msg).is_empty());
}