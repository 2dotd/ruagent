//! Port of `urldetect_test.go`.

use std::sync::Arc;

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_tools::builtin::fetch::TOOL_NAME_FETCH;

use crate::animation::Runtime;
use crate::ansi;
use crate::components::tool;
use crate::service::StaticSessionState;
use crate::types::{self, ToolStatus};

use super::super::common::shared_message;
use super::super::lineutil::style_line_segment;
use super::super::urldetect::{
    balance_parens, extract_osc8_links, find_url_spans, underline_style, url_at_position,
};

#[test]
#[allow(clippy::type_complexity)]
fn test_find_url_spans() {
    let cases: &[(&str, &str, &[&str], &[(usize, usize)])] = &[
        ("no URLs", "hello world", &[], &[]),
        (
            "simple https URL",
            "visit https://example.com for more",
            &["https://example.com"],
            &[(6, 25)],
        ),
        (
            "http URL",
            "go to http://example.com/path",
            &["http://example.com/path"],
            &[(6, 29)],
        ),
        (
            "URL at start",
            "https://example.com is a site",
            &["https://example.com"],
            &[(0, 19)],
        ),
        (
            "URL at end",
            "visit https://example.com",
            &["https://example.com"],
            &[(6, 25)],
        ),
        (
            "URL with path and query",
            "see https://example.com/path?q=1&b=2#frag for details",
            &["https://example.com/path?q=1&b=2#frag"],
            &[(4, 41)],
        ),
        (
            "URL followed by period",
            "Visit https://example.com.",
            &["https://example.com"],
            &[(6, 25)],
        ),
        (
            "URL in parentheses",
            "(https://example.com)",
            &["https://example.com"],
            &[(1, 20)],
        ),
        (
            "URL with balanced parens in path",
            "see https://en.wikipedia.org/wiki/Go_(programming_language) for more",
            &["https://en.wikipedia.org/wiki/Go_(programming_language)"],
            &[(4, 59)],
        ),
        (
            "multiple URLs",
            "see https://a.com and https://b.com for info",
            &["https://a.com", "https://b.com"],
            &[(4, 17), (22, 35)],
        ),
    ];

    for (name, text, want_urls, want_cols) in cases {
        let got = find_url_spans(text);
        assert_eq!(got.len(), want_urls.len(), "{name}: span count mismatch");
        for (i, span) in got.iter().enumerate() {
            assert_eq!(span.url, want_urls[i], "{name}: url at {i}");
            assert_eq!(span.start_col, want_cols[i].0, "{name}: start_col at {i}");
            assert_eq!(span.end_col, want_cols[i].1, "{name}: end_col at {i}");
        }
    }
}

#[test]
fn test_url_at_position() {
    let cases = [
        (
            "click on URL",
            "visit https://example.com for more",
            10,
            "https://example.com",
        ),
        (
            "click before URL",
            "visit https://example.com for more",
            3,
            "",
        ),
        (
            "click after URL",
            "visit https://example.com for more",
            28,
            "",
        ),
        (
            "click on URL start",
            "visit https://example.com for more",
            6,
            "https://example.com",
        ),
        (
            "click on URL last char",
            "visit https://example.com for more",
            24,
            "https://example.com",
        ),
        (
            "line with ANSI codes",
            "visit \x1b[34mhttps://example.com\x1b[0m for more",
            10,
            "https://example.com",
        ),
        ("empty line", "", 0, ""),
    ];
    for (name, line, col, expected) in cases {
        assert_eq!(url_at_position(line, col), expected, "{name}");
    }
}

#[test]
fn test_balance_parens() {
    for (input, expected) in [
        ("https://example.com)", "https://example.com"),
        (
            "https://example.com/wiki/Go_(lang)",
            "https://example.com/wiki/Go_(lang)",
        ),
        ("https://example.com", "https://example.com"),
    ] {
        assert_eq!(balance_parens(input), expected, "{input}");
    }
}

#[test]
#[allow(clippy::type_complexity)]
fn test_extract_osc8_links() {
    let cases: &[(&str, &str, &[&str], &[(usize, usize)])] = &[
        ("no links", "hello world", &[], &[]),
        (
            "single OSC 8 link",
            "click \x1b]8;;https://example.com\x07here\x1b]8;;\x07 please",
            &["https://example.com"],
            &[(6, 10)],
        ),
        (
            "OSC 8 link with ANSI styling inside",
            "\x1b]8;;https://example.com\x07\x1b[1;34mStyled Link\x1b[0m\x1b]8;;\x07",
            &["https://example.com"],
            &[(0, 11)],
        ),
        (
            "multiple OSC 8 links",
            "\x1b]8;;https://a.com\x07A\x1b]8;;\x07 and \x1b]8;;https://b.com\x07B\x1b]8;;\x07",
            &["https://a.com", "https://b.com"],
            &[(0, 1), (6, 7)],
        ),
    ];
    for (name, input, want_urls, want_cols) in cases {
        let got = extract_osc8_links(input);
        assert_eq!(got.len(), want_urls.len(), "{name}: span count mismatch");
        for (i, span) in got.iter().enumerate() {
            assert_eq!(span.url, want_urls[i], "{name}: url at {i}");
            assert_eq!(span.start_col, want_cols[i].0, "{name}: start_col at {i}");
            assert_eq!(span.end_col, want_cols[i].1, "{name}: end_col at {i}");
        }
    }
}

#[test]
fn test_url_at_position_osc8() {
    let line = "check \x1b]8;;https://grafana.example.com/dashboard\x07\x1b[1;34mGrafana\x1b[0m\x1b]8;;\x07 link";
    assert_eq!(
        url_at_position(line, 6),
        "https://grafana.example.com/dashboard"
    );
    assert_eq!(
        url_at_position(line, 10),
        "https://grafana.example.com/dashboard"
    );
    assert_eq!(url_at_position(line, 0), "");
    assert_eq!(url_at_position(line, 15), "");
}

#[test]
fn test_underline_line() {
    let style = underline_style();
    let cases = [
        (
            "underlines URL portion",
            "visit https://example.com for more",
            6,
            25,
            "https://example.com",
        ),
        (
            "preserves text before and after",
            "before https://x.com after",
            7,
            19,
            "https://x.com",
        ),
        ("no-op when startCol >= endCol", "hello world", 5, 5, ""),
    ];
    for (name, line, start_col, end_col, want_sub) in cases {
        let result = style_line_segment(line, start_col, end_col, &style);
        if !want_sub.is_empty() {
            assert!(
                result.contains("\x1b["),
                "{name}: expected ANSI escape in {result:?}"
            );
            let plain = ansi::strip(&result);
            assert!(
                plain.contains(want_sub),
                "{name}: expected {want_sub:?} in {plain:?}"
            );
        } else {
            assert_eq!(result, line, "{name}");
        }
    }
}

#[test]
fn fetch_tool_wrapped_url_fragments_resolve_full_url() {
    let long_url = "https://web.archive.org/web/2024/https://www.gnu.org/software/coreutils/manual/html_node/Directories-and-the-Set_002dUser_002dID-and-Set_002dGroup_002dID-Bits.html";
    let cases = [
        (
            "multiple urls with +1 more suffix",
            format!(r#"{{"urls": ["{long_url}", "https://example.com/other"]}}"#),
            ToolStatus::Completed,
            long_url.to_string(),
        ),
        (
            "single url",
            format!(r#"{{"urls": ["{long_url}"]}}"#),
            ToolStatus::Completed,
            long_url.to_string(),
        ),
        (
            "running endpoint",
            format!(r#"{{"url": "{long_url}"}}"#),
            ToolStatus::Running,
            format!("{long_url}{long_url}"),
        ),
    ];

    for (name, args, status, want_linked) in cases {
        let msg = shared_message(types::tool_call_message(
            "agent",
            ToolCall {
                id: "call-1".to_string(),
                function: FunctionCall {
                    name: TOOL_NAME_FETCH.to_string(),
                    arguments: args,
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_FETCH.to_string(),
                ..Default::default()
            },
            status,
        ));
        let mut view = tool::new(Runtime::new(), msg, Arc::new(StaticSessionState::default()));
        let _ = view.set_size(80, 0);
        let rendered = view.view();
        let lines: Vec<&str> = rendered.split('\n').collect();
        assert!(
            lines.len() > 1,
            "{name}: long URL argument should wrap onto multiple lines"
        );

        let mut linked = String::new();
        for line in lines {
            for (col, r) in ansi::strip(line).chars().enumerate() {
                if url_at_position(line, col) == long_url {
                    linked.push(r);
                }
            }
        }
        assert_eq!(linked, want_linked, "{name}");
    }
}
