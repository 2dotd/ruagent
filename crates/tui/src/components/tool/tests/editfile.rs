//! Ports of `editfile/wordiff_test.go` and
//! `editfile/wordiff_invalid_utf8_test.go`.

use crate::components::tool::editfile::wordiff::tokenize_for_word_diff;

/// `TestTokenizeForWordDiff`.
#[test]
fn test_tokenize_for_word_diff() {
    struct Case {
        name: &'static str,
        input: &'static str,
        expected: Vec<&'static str>,
    }
    let cases = [
        Case {
            name: "empty",
            input: "",
            expected: vec![],
        },
        Case {
            name: "single word",
            input: "foo",
            expected: vec!["foo"],
        },
        Case {
            name: "two words",
            input: "foo bar",
            expected: vec!["foo", " ", "bar"],
        },
        Case {
            name: "function call",
            input: "fmt.Printf(\"hello\")",
            expected: vec!["fmt", ".", "Printf", "(", "\"", "hello", "\"", ")"],
        },
        Case {
            name: "preserves whitespace runs",
            input: "  foo   bar",
            expected: vec!["  ", "foo", "   ", "bar"],
        },
        Case {
            name: "punctuation runs split into individual tokens",
            input: "x++",
            expected: vec!["x", "+", "+"],
        },
    ];

    for tc in cases {
        let expected: Vec<String> = tc.expected.into_iter().map(String::from).collect();
        assert_eq!(tokenize_for_word_diff(tc.input), expected, "{}", tc.name);
    }
}

/// `TestTokenizeForWordDiffPreservesInvalidUTF8Bytes`.
///
/// Deviation: the Go test feeds a raw `0xff` byte, which Rust's `&str`
/// cannot carry; U+FFFD — what Go's decoder yields for an invalid byte —
/// stands in for it. The pinned invariant is the same one the Go test
/// guards (the wrapTokens bug of #4956): tokens are sliced from the
/// source, so concatenating them must reproduce the input byte for byte
/// instead of drifting through re-encoding.
#[test]
fn test_tokenize_for_word_diff_preserves_every_source_byte() {
    let input = "a\u{fffd}b";
    let tokens = tokenize_for_word_diff(input);
    assert_eq!(
        tokens.concat(),
        input,
        "tokenizing must preserve every source byte"
    );
}