//! Port of `hyperlink_test.go`.

use std::sync::OnceLock;

use crate::ansi;
use crate::components::toolcommon::{find_url_rune_spans, wrap_text_with_indent};
use crate::lipgloss;
use regex::Regex;

/// `archiveURL` reproduces issue #3821: a fetch tool argument long
/// enough to be wrapped over several lines by `wrapTextWithIndent`.
const ARCHIVE_URL: &str = "https://web.archive.org/web/2024/https://www.gnu.org/software/coreutils/manual/html_node/Directories-and-the-Set_002dUser_002dID-and-Set_002dGroup_002dID-Bits.html";

fn osc8_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new("\x1b\\]8;;([^\x07]*)\x07(.*?)\x1b\\]8;;\x07").unwrap()
    })
}

struct RenderedLink {
    url: String,
    text: String,
}

fn osc8_links(line: &str) -> Vec<RenderedLink> {
    osc8_link_re()
        .captures_iter(line)
        .filter_map(|cap| {
            Some(RenderedLink {
                url: cap.get(1)?.as_str().to_string(),
                text: cap.get(2)?.as_str().to_string(),
            })
        })
        .collect()
}

/// `TestFindURLRuneSpans`.
#[test]
fn test_find_url_rune_spans() {
    struct Case {
        name: &'static str,
        text: String,
        want_urls: Vec<String>,
        want_spans: Vec<(usize, usize)>, // [start, end) rune ranges
    }

    let tests = [
        Case {
            name: "no URLs",
            text: "hello world".to_string(),
            want_urls: Vec::new(),
            want_spans: Vec::new(),
        },
        Case {
            name: "fetch args with more suffix",
            text: format!("({ARCHIVE_URL} (+1 more))"),
            want_urls: vec![ARCHIVE_URL.to_string()],
            want_spans: vec![(1, 1 + ARCHIVE_URL.chars().count())],
        },
        Case {
            name: "single URL in parentheses",
            text: "(https://example.com)".to_string(),
            want_urls: vec!["https://example.com".to_string()],
            want_spans: vec![(1, 20)],
        },
        Case {
            name: "URL with balanced parens in path",
            text: "(https://en.wikipedia.org/wiki/Go_(programming_language))".to_string(),
            want_urls: vec!["https://en.wikipedia.org/wiki/Go_(programming_language)".to_string()],
            want_spans: vec![(1, 56)],
        },
        Case {
            name: "trailing punctuation stripped",
            text: "see https://example.com.".to_string(),
            want_urls: vec!["https://example.com".to_string()],
            want_spans: vec![(4, 23)],
        },
        Case {
            name: "close paren then colon",
            text: "(https://example.com): Calling https://example.com".to_string(),
            want_urls: vec![
                "https://example.com".to_string(),
                "https://example.com".to_string(),
            ],
            want_spans: vec![(1, 20), (31, 50)],
        },
        Case {
            name: "not preceded by word character",
            text: "xhttps://example.com".to_string(),
            want_urls: Vec::new(),
            want_spans: Vec::new(),
        },
        Case {
            name: "multiple URLs",
            text: "https://a.com https://b.com".to_string(),
            want_urls: vec!["https://a.com".to_string(), "https://b.com".to_string()],
            want_spans: vec![(0, 13), (14, 27)],
        },
    ];

    for tt in tests {
        let got = find_url_rune_spans(&tt.text.chars().collect::<Vec<_>>());
        assert_eq!(tt.want_urls.len(), got.len(), "{}", tt.name);
        for (i, span) in got.iter().enumerate() {
            assert_eq!(tt.want_urls[i], span.url, "{}", tt.name);
            assert_eq!(tt.want_spans[i].0, span.start, "{}", tt.name);
            assert_eq!(tt.want_spans[i].1, span.end, "{}", tt.name);
        }
    }
}

/// `TestWrapTextWithIndentHyperlinksWrappedURL`.
#[test]
fn test_wrap_text_with_indent_hyperlinks_wrapped_url() {
    let got = wrap_text_with_indent("(https://ex.com/abcdef)", 10, 12);

    let want = "(\x1b]8;;https://ex.com/abcdef\x07https://e\x1b]8;;\x07\n".to_string()
        + "  \x1b]8;;https://ex.com/abcdef\x07x.com/abcdef\x1b]8;;\x07\n"
        + "  )";
    assert_eq!(want, got);
}

/// `TestWrapTextWithIndentWrappedFetchArgs` is a regression test for
/// issue #3821: the fetch/api tool renders "(<url> (+1 more))" and
/// `wrapTextWithIndent` splits the URL over multiple lines. Every
/// visible fragment must carry the full URL as an OSC 8 hyperlink, while
/// the surrounding parens and "(+1 more)" suffix stay outside the link.
/// The visible text and wrapping must be unchanged.
#[test]
fn test_wrap_text_with_indent_wrapped_fetch_args() {
    let text = format!("({ARCHIVE_URL} (+1 more))");
    const FIRST_LINE_WIDTH: isize = 66;
    const SUBSEQUENT_LINE_WIDTH: isize = 78;

    let got = wrap_text_with_indent(&text, FIRST_LINE_WIDTH, SUBSEQUENT_LINE_WIDTH);
    let lines: Vec<&str> = got.split('\n').collect();
    assert!(lines.len() > 1, "URL should wrap over multiple lines");

    let mut linked = String::new();
    for (i, line) in lines.iter().enumerate() {
        let width = if i > 0 {
            SUBSEQUENT_LINE_WIDTH as usize + 2 // subsequent lines carry the 2-cell indent
        } else {
            FIRST_LINE_WIDTH as usize
        };
        assert!(lipgloss::width(line) <= width);

        for link in osc8_links(line) {
            assert_eq!(ARCHIVE_URL, link.url, "every fragment must link to the full URL");
            linked.push_str(&link.text);
        }
    }

    // Fragments cover exactly the URL: nothing missing, parens and the
    // "(+1 more)" suffix excluded from the hyperlink.
    assert_eq!(ARCHIVE_URL, linked);

    // Visible rendering is unchanged: stripping OSC 8 and the "\n  "
    // wraps reconstructs the original text.
    assert_eq!(text, ansi::strip(&got).replace("\n  ", ""));
}

/// `TestWrapTextWithIndentNoWrapNoHyperlinks`.
#[test]
fn test_wrap_text_with_indent_no_wrap_no_hyperlinks() {
    // single line that fits is unchanged
    let text = "(https://example.com)";
    assert_eq!(text, wrap_text_with_indent(text, 40, 40));

    // multi-line input with fitting lines is unchanged except indent
    let got = wrap_text_with_indent("https://a.com\nhttps://b.com", 40, 40);
    assert_eq!("https://a.com\n  https://b.com", got);
}