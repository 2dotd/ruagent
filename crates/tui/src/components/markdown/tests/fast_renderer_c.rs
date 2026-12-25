//! Port of `fast_renderer_test.go`, part 3 (blockquotes, spacing, links).

use super::helpers::*;
use crate::ansi;
use crate::components::markdown::*;

#[test]
fn blockquote_with_code() {
    let p = plain(&render(60, "> Quote with `inline code` here\n>> Nested with `more code`"));
    assert!(p.contains("Quote with inline code here"));
    assert!(p.contains("Nested with more code"));
}

#[test]
fn nested_blockquote_with_fenced_code_block() {
    let input = "> Outer quote\n> > Inner quote:\n> > ```go\n> > fmt.Println(\"Deeply quoted code\")\n> > ```\n> > More nested text\n> Back to outer";
    let out = render(60, input);
    let p = plain(&out);
    for w in ["Outer quote", "Inner quote", "Deeply quoted code", "More nested text", "Back to outer"] {
        assert!(p.contains(w), "{w}");
    }
    assert!(!p.contains("> Inner quote"));
    assert!(!p.contains("> ```"));
    assert_all_lines_width(&out, 60);
}

#[test]
fn deeply_nested_blockquotes() {
    let out = render(60, "> Level 1\n> > Level 2\n> > > Level 3\n> > Back to level 2\n> Back to level 1");
    let p = plain(&out);
    for w in ["Level 1", "Level 2", "Level 3", "Back to level 2", "Back to level 1"] {
        assert!(p.contains(w));
    }
    for l in p.split('\n') {
        assert!(!l.trim().starts_with('>'), "{l:?}");
    }
    assert_all_lines_width(&out, 60);
}

#[test]
fn horizontal_rule_spacing() {
    let p = plain(&render(40, "Text before\n\n---\n\nText after"));
    assert!(p.contains("Text before") && p.contains("---") && p.contains("Text after"));
    let lines: Vec<&str> = p.split('\n').collect();
    let hr = lines.iter().position(|l| l.contains("---")).unwrap();
    if hr > 0 {
        assert!(lines[hr - 1].trim().is_empty());
    }
    if hr < lines.len() - 1 {
        assert!(lines[hr + 1].trim().is_empty());
    }
}

#[test]
fn code_block_newline_spacing() {
    let p = plain(&render(40, "Text before\n```\ncode\n```\nText after"));
    assert!(p.contains("Text before") && p.contains("code") && p.contains("Text after"));
    let idx = p.split('\n').position(|l| l.trim() == "code").unwrap();
    assert!(idx > 0);
}

#[test]
fn code_block_whitespace_wrap() {
    let p = plain(&render(30, "```\nfunction myLongFunctionName() { return something; }\n```"));
    assert!(p.contains("function"));
    // Wrapping prefers spaces: no token is split across lines.
    assert!(p.contains("myLongFunctionName()"));
}

#[test]
fn list_with_code_block_spacing() {
    let p = plain(&render(50, "- First item with text\n  ```\n  some code\n  ```\n- Second item"));
    assert!(p.contains("First item with text") && p.contains("some code") && p.contains("Second item"));
}

#[test]
fn heading_with_inline_code_bold() {
    let out = render(80, "## Heading with `code` here");
    assert!(plain(&out).contains("Heading with code here"));
    assert!(regex::Regex::new(r"\x1b\[1[;m]").unwrap().is_match(&out));
}

#[test]
fn wrapped_inline_code_in_heading_maintains_style() {
    let out = render(35, "# Heading with `very_long_inline_code_that_will_wrap` text");
    let p = plain(&out);
    assert!(p.contains("Heading with") && p.contains("very_long_inline_code") && p.contains("text"));
    let mut heading_lines = 0;
    for l in out.split('\n') {
        if !plain(l).trim().is_empty() {
            heading_lines += 1;
            assert!(!sgr_sequences(l).is_empty(), "{:?}", plain(l));
        }
    }
    assert!(heading_lines >= 2);
}

#[test]
fn table_separator_styling() {
    let out = render(60, "| Header 1 | Header 2 |\n|----------|----------|\n| Cell 1   | Cell 2   |");
    for l in out.split('\n') {
        if plain(l).contains('─') {
            assert!(!sgr_sequences(l).is_empty());
        }
    }
}

#[test]
fn link_osc8() {
    let out = render(80, "[Grafana](https://grafana.example.com/d/abc123?from=now-1h&to=now&var-host=prod-01)");
    let p = plain(&out);
    assert!(p.contains("Grafana"));
    assert!(!p.contains("grafana.example.com"));
    assert!(out.contains("\x1b]8;;https://grafana.example.com/d/abc123?from=now-1h&to=now&var-host=prod-01\x07"));
    assert!(out.contains("\x1b]8;;\x07"));
}

#[test]
fn link_same_text_and_url() {
    let out = render(80, "[https://example.com](https://example.com)");
    assert!(plain(&out).contains("https://example.com"));
    assert!(out.contains("\x1b]8;;https://example.com\x07"));
}

#[test]
fn auto_links() {
    let out = render(80, "Visit https://example.com/page for details");
    assert!(plain(&out).contains("https://example.com/page"));
    assert!(out.contains("\x1b]8;;https://example.com/page\x07"));
    assert!(out.contains("\x1b]8;;\x07"));

    assert!(render(80, "Check https://example.com/page.").contains("\x1b]8;;https://example.com/page\x07"));
    assert!(render(80, "See https://en.wikipedia.org/wiki/Thing_(disambiguation) for info")
        .contains("\x1b]8;;https://en.wikipedia.org/wiki/Thing_(disambiguation)\x07"));

    let out = render(80, "Visit https://example.com*important note*");
    assert!(out.contains("\x1b]8;;https://example.com\x07"));
    assert!(plain(&out).contains("important note"));

    assert!(render(80, "https://x").contains("\x1b]8;;https://x\x07"));

    let out = render(80, "Check this: https://example.com/path");
    assert!(out.contains("\x1b]8;;https://example.com/path\x07"));
    assert!(out.contains("\x1b]8;;\x07"));
    let p = plain(&out);
    assert!(p.contains("Check this:") && p.contains("https://example.com/path"));
}

#[test]
fn link_width_calculation() {
    let out = render(40, "[Go](https://very-long-url.example.com/path/to/page?query=value&other=thing)");
    for l in out.trim_end_matches('\n').split('\n') {
        assert!(ansi::string_width(l) <= 40);
    }
}

const LONG_URL: &str = "https://grafana.example.com/explore?left=%7B%22datasource%22%3A%22logs%22%2C%22queries%22%3A%5B%7B%22expr%22%3A%22%7Bservice%3D%5C%22test%5C%22%7D%22%7D%5D%7D";

#[test]
fn auto_link_long_url_wrapping() {
    let out = render(60, LONG_URL);
    for (i, l) in out.split('\n').enumerate() {
        if plain(l).trim().is_empty() {
            continue;
        }
        assert!(l.contains("\x1b]8;;http"), "line {i}");
        assert!(l.contains("\x1b]8;;\x07"), "line {i}");
    }
}

#[test]
fn code_block_urls() {
    let out = render(80, "```\nhttps://example.com/very/long/path\n```");
    assert!(out.contains("\x1b]8;;https://example.com/very/long/path\x07"));
    assert!(out.contains("\x1b]8;;\x07"));

    let out = render(60, &format!("```\n{LONG_URL}\n```"));
    for (i, l) in out.split('\n').enumerate() {
        let s = plain(l);
        if s.contains("https://") || s.contains("grafana") || s.contains("%22") {
            assert!(l.contains("\x1b]8;;http"), "line {i}");
            assert!(l.contains("\x1b]8;;\x07"), "line {i}");
        }
    }

    let out = render(80, "```\nvisit https://example.com for details\n```");
    assert!(out.contains("\x1b]8;;https://example.com\x07"));
    let p = plain(&out);
    assert!(p.contains("visit") && p.contains("for details"));
}

#[test]
fn code_blocks_returns_raw_content() {
    let _g = crate::styles::test_lock();
    let input = "Some intro.\n\n```go\npackage main\n\nfunc main() {}\n```\n\nMid.\n\n```\nhello\nworld\n```\n";
    let (out, blocks) = FastRenderer::new(80).render_with_code_blocks(input);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].content, "package main\n\nfunc main() {}");
    assert_eq!(blocks[1].content, "hello\nworld");
    let lines: Vec<&str> = out.split('\n').collect();
    for b in &blocks {
        assert!(plain(lines[b.line]).contains(CODE_BLOCK_COPY_ICON));
    }
    assert_ne!(blocks[0].line, blocks[1].line);
}

#[test]
fn incremental_renderer_code_blocks_aggregate() {
    let _g = crate::styles::test_lock();
    let chunk1 = "Intro paragraph.\n\n```go\nfunc a() {}\n```\n\n";
    let chunk2 = format!("{chunk1}Middle.\n\n```\nplain\ncode\n```\n");
    let mut r = IncrementalRenderer::new(80);
    let (_, b1) = r.render_with_code_blocks(chunk1);
    assert_eq!(b1.len(), 1);
    assert_eq!(b1[0].content, "func a() {}");
    let (out, b2) = r.render_with_code_blocks(&chunk2);
    assert_eq!(b2.len(), 2);
    assert_eq!(b2[0].content, "func a() {}");
    assert_eq!(b2[1].content, "plain\ncode");
    let lines: Vec<&str> = out.split('\n').collect();
    for b in &b2 {
        assert!(plain(lines[b.line]).contains(CODE_BLOCK_COPY_ICON));
    }
}

#[test]
fn render_literal_code_block() {
    let _g = crate::styles::test_lock();
    let code = "const text = `hello\n```\n~~~\nworld`;\nconsole.log(text);";
    let rendered = FastRenderer::new(80).render_code_block(code, "javascript");
    let text = plain(&rendered);
    for w in ["const text = `hello", "```", "~~~", "world`;", "console.log(text);"] {
        assert!(text.contains(w), "{w}");
    }
    assert!(!text.contains(CODE_BLOCK_COPY_ICON));
    assert!(!rendered.contains("const text"), "syntax styling should separate the keyword from the variable");
}
