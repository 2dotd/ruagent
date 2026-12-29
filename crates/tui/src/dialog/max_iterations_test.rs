//! Port of `docker-agent/pkg/tui/dialog/max_iterations_test.go`.

use super::wrap_display_text;

#[test]
fn test_wrap_display_text() {
    let cases: &[(&str, &str, i32, &str)] = &[
        ("empty", "", 4, ""),
        ("whitespace", "      ", 2, "      "),
        (
            "unicode whitespace",
            "\u{2003}\t\n\u{2003}",
            1,
            "\u{2003}\t\n\u{2003}",
        ),
        ("zero width", "  hello  world  ", 0, "  hello  world  "),
        ("negative width", "  hello  world  ", -1, "  hello  world  "),
        ("fits", "hello world", 11, "hello world"),
        ("wraps", "hello world foo", 11, "hello world\nfoo"),
        ("normalizes spaces", "  hello   world  ", 11, "hello world"),
        (
            "unicode separators",
            "alpha\u{2003}beta\txyz",
            5,
            "alpha\nbeta\nxyz",
        ),
        ("long word", "abcdefghij xy", 3, "abcdefghij\nxy"),
        ("CJK", "你好 世界 test", 5, "你好\n世界\ntest"),
        ("combining word", "\u{0301}      ", 1, "\u{0301}"),
        (
            "ANSI-only word",
            "\x1b[31m\x1b[0m      ",
            1,
            "\x1b[31m\x1b[0m",
        ),
        ("zero-width prefix", "\u{0301} hello", 5, "hello"),
    ];
    for (name, text, width, want) in cases {
        assert_eq!(wrap_display_text(text, *width), *want, "{name}");
    }
}
