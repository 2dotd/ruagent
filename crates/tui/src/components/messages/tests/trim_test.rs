//! Port of `trim_test.go`.

use crate::ansi;

use super::super::model::trim_end_of_buffer_lines;

fn split_trim_end_of_buffer_lines(view: &str) -> String {
    let lines: Vec<&str> = view.split('\n').collect();
    let mut last = lines.len();
    while last > 1 && ansi::strip(lines[last - 1]).trim().is_empty() {
        last -= 1;
    }
    lines[..last].join("\n")
}

#[test]
fn test_trim_end_of_buffer_lines() {
    let cases = [
        ("empty", "", ""),
        ("single content line", "hello", "hello"),
        ("single whitespace line", " \t\u{2003}", " \t\u{2003}"),
        ("single ANSI line", "\x1b[31m\x1b[0m", "\x1b[31m\x1b[0m"),
        ("trailing newline", "hello\n", "hello"),
        ("only newlines", "\n\n", ""),
        ("keep first padding line", " \t\n \n\t", " \t"),
        ("whitespace padding", "hello\n \t\n\u{2003}", "hello"),
        ("ANSI padding", "hello\n\x1b[31m \x1b[0m\n\x1b[2K", "hello"),
        ("keep first ANSI line", "\x1b[2K\n \n", "\x1b[2K"),
        (
            "keep styled content",
            "\x1b[31mhello\x1b[0m\n\t",
            "\x1b[31mhello\x1b[0m",
        ),
        (
            "keep internal blank lines",
            "hello\n \nworld\n\t",
            "hello\n \nworld",
        ),
        ("keep leading blank lines", "\n\nhello\n", "\n\nhello"),
        ("keep trailing spaces on content", "hello  \n\t", "hello  "),
        ("nonempty final line", "hello\nworld ", "hello\nworld "),
        ("CRLF", "hello\r\n \r\n", "hello\r"),
    ];
    for (name, view, want) in cases {
        assert_eq!(trim_end_of_buffer_lines(view), want, "{name}");
        assert_eq!(
            split_trim_end_of_buffer_lines(view),
            trim_end_of_buffer_lines(view),
            "oracle mismatch on {name}"
        );
    }
}
