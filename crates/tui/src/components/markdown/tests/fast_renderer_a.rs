//! Port of `fast_renderer_test.go`, part 1 (basic blocks, inline, tables).

use super::helpers::*;
use crate::components::markdown::*;

#[test]
fn basic_text() {
    assert!(render(80, "Hello, world!").contains("Hello, world!"));
}

#[test]
fn empty_input() {
    assert!(render(80, "").is_empty());
}

#[test]
fn headings() {
    for (name, input, want) in [
        ("h1", "# Heading 1", "Heading 1"),
        ("h2", "## Heading 2", "Heading 2"),
        ("h3", "### Heading 3", "Heading 3"),
        ("h4", "#### Heading 4", "Heading 4"),
        ("h5", "##### Heading 5", "Heading 5"),
        ("h6", "###### Heading 6", "Heading 6"),
        ("h1 with trailing hashes", "# Heading #", "Heading"),
    ] {
        assert!(render(80, input).contains(want), "{name}");
    }
}

#[test]
fn hash_like_paragraphs_terminate() {
    for (name, input) in [
        ("seven hashes", "####### foo"),
        ("eight hashes", "######## bar"),
        ("hash without space", "#nospace"),
        ("double hash without space", "##nospace"),
        ("hash followed by punctuation", "#tag:value"),
    ] {
        let input = input.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let i2 = input.clone();
        std::thread::spawn(move || {
            let _ = tx.send(render(80, &i2));
        });
        let out = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("{name}: renderer hung"));
        assert!(plain(&out).contains(&input), "{name}");
    }
}

#[test]
fn code_blocks() {
    let p = plain(&render(80, "```go\nfunc main() {\n\tfmt.Println(\"hello\")\n}\n```"));
    for w in ["func", "main", "Println"] {
        assert!(p.contains(w));
    }
}

#[test]
fn code_blocks_no_language() {
    assert!(plain(&render(80, "```\nsome code here\n```")).contains("some code here"));
}

#[test]
fn code_block_wrapping() {
    let long = "this_is_a_very_long_line_of_code_that_should_definitely_be_wrapped_when_rendered_at_a_narrow_width";
    let out = render(30, &format!("```\n{long}\n```"));
    assert!(!plain(&out).contains(long));
    assert_all_lines_width(&out, 30);
}

#[test]
fn code_block_narrow_width() {
    assert_all_lines_width(&render(20, "```\nshort code\n```"), 20);
}

#[test]
fn code_block_all_lines_same_width() {
    for (name, input, width) in [
        (
            "normal width with padding",
            "```go\nfunc main() {\n\tfmt.Println(\"hello\")\n}\n```",
            50,
        ),
        ("narrow width no padding", "```\ncode\n```", 15),
        (
            "long line wrapping",
            "```\naaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n```",
            30,
        ),
        (
            "mixed short and long lines",
            "```\nshort\nthis_is_a_much_longer_line_that_needs_wrapping\n```",
            25,
        ),
    ] {
        let out = render(width, input);
        for (i, line) in out.split('\n').enumerate() {
            assert_eq!(width_of(line), width, "{name} line {i}: {:?}", plain(line));
        }
    }
}

#[test]
fn inline_code() {
    assert!(render(80, "Use `fmt.Println` to print").contains("fmt.Println"));
}

#[test]
fn heading_with_long_code() {
    let out = render(
        40,
        "# Heading with `very_long_function_name_that_should_wrap_when_rendered_at_narrow_width` in it",
    );
    let p = plain(&out);
    assert!(p.contains("Heading with") && p.contains("very_long_function_name") && p.contains("in it"));
    assert_all_lines_width(&out, 40);
}

#[test]
fn bold_long_word_style_restoration() {
    let wrapped = wrap_text("prefix \x1b[1mverylongbolditem more", 10);
    let lines: Vec<&str> = wrapped.split('\n').collect();
    assert!(lines.len() >= 4, "{wrapped:?}");
    assert!(lines[2].starts_with("\x1b[1m"), "{:?}", lines[2]);
    assert!(lines[3].contains("\x1b[1m"), "{:?}", lines[3]);
}

#[test]
fn heading_inline_code_style_restoration() {
    let out = render(80, "# Title `code` more text");
    let p = plain(&out);
    assert!(p.contains("Title") && p.contains("code") && p.contains("more text"));
    assert!(sgr_sequences(&out).len() >= 3);
}

#[test]
fn blockquote_inline_code_style_restoration() {
    let p = plain(&render(80, "> Quote with `code` and more text"));
    assert!(p.contains("Quote with") && p.contains("code") && p.contains("more text"));
}

#[test]
fn blockquote_with_fenced_code_block() {
    let out = render(60, "> Some quote text\n> ```go\n> func main() {}\n> ```\n> More quote text");
    let p = plain(&out);
    assert!(p.contains("Some quote text") && p.contains("func main()") && p.contains("More quote text"));
    assert_all_lines_width(&out, 60);
}

#[test]
fn bold_with_inline_code() {
    assert!(plain(&render(80, "**bold `code` still bold**")).contains("bold code still bold"));
}

#[test]
fn bold_and_italic() {
    for input in [
        "This is **bold** text",
        "This is __bold__ text",
        "This is *italic* text",
        "This is _italic_ text",
    ] {
        let p = plain(&render(80, input));
        assert!(p.contains("bold") || p.contains("italic"), "{input}");
        assert!(!p.contains('*') && !p.contains("__"), "{input}: {p}");
    }
}

#[test]
fn italic_with_inline_code() {
    let p = plain(&render(80, "*italic with `code` inside*"));
    assert!(!p.contains('*'));
    assert!(p.contains("italic with code inside"));
}

#[test]
fn heading_with_italic_and_code() {
    let out = render(80, "### *Bold italic with `code` inside*");
    let p = plain(&out);
    assert!(!p.contains('*'));
    assert!(p.contains("Bold italic with code inside"));
    let re = regex::Regex::new(r"\x1b\[3[;m]").unwrap();
    assert!(re.is_match(&out), "heading should apply italic styling");
}

#[test]
fn strikethrough() {
    assert!(plain(&render(80, "This is ~~strikethrough~~ text")).contains("strikethrough"));
}

#[test]
fn links() {
    let out = render(80, "Check out [this link](https://example.com)");
    let p = plain(&out);
    assert!(p.contains("this link"));
    assert!(!p.contains("example.com"));
    assert!(out.contains("\x1b]8;;https://example.com\x07"));
    assert!(out.contains("\x1b]8;;\x07"));
}

#[test]
fn lists() {
    let out = render(80, "- Item 1\n- Item 2\n- Item 3");
    for w in ["Item 1", "Item 2", "Item 3", "- "] {
        assert!(out.contains(w));
    }
    let out = render(80, "1. First\n2. Second\n3. Third");
    for w in ["First", "Second", "Third"] {
        assert!(out.contains(w));
    }
    let out = render(80, "- [ ] Todo item\n- [x] Done item");
    assert!(out.contains("Todo item") && out.contains("Done item"));
    let out = render(80, "- Item 1\n  - Nested 1\n  - Nested 2\n- Item 2");
    for w in ["Item 1", "Nested 1", "Nested 2", "Item 2"] {
        assert!(out.contains(w));
    }
}

#[test]
fn blockquotes_and_rules() {
    assert!(render(80, "> This is a quote").contains("This is a quote"));
    for input in ["---", "***", "___"] {
        assert!(render(80, input).contains("---"), "{input}");
    }
}

#[test]
fn tables() {
    let p = plain(&render(80, "| Name | Age |\n|------|-----|\n| Alice | 30 |\n| Bob | 25 |"));
    for w in ["Name", "Age", "Alice", "Bob", "30", "25"] {
        assert!(p.contains(w));
    }
}

fn assert_table_columns_aligned(rendered: &str) {
    let p = plain(rendered);
    let data: Vec<&str> = p
        .trim()
        .split('\n')
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('─')
        })
        .collect();
    assert!(data.len() >= 2);
    let positions = |l: &str| -> Vec<usize> { l.chars().enumerate().filter(|(_, c)| *c == '│').map(|(i, _)| i).collect() };
    let expected = positions(data[0]);
    for (i, l) in data.iter().enumerate().skip(1) {
        assert_eq!(positions(l), expected, "line {i}: {l:?}");
    }
}

#[test]
fn tables_column_alignment() {
    for input in [
        "| Name | Age | City |\n|------|-----|------|\n| Alice | 30 | New York |\n| Bob | 25 | LA |",
        "| Feature | Status | Notes |\n|---------|--------|-------|\n| **Bold** | Done | This is bold |\n| *Italic* | WIP | This is italic |\n| `Code` | Todo | Inline code |",
    ] {
        assert_table_columns_aligned(&render(80, input));
    }
}

#[test]
fn table_viewport_width() {
    let input = "| Short | This is a very long cell content that should wrap when the viewport is narrow |\n|-------|------------------------------------------------------------------|\n| A | Another long piece of text that definitely needs wrapping to fit |";
    for width in [40, 50, 60, 30] {
        assert_all_lines_width(&render(width, input), width);
    }
}

#[test]
fn table_proportional_widths() {
    let input = "| A | This is a much longer column that should get more space |\n|---|----------------------------------------------------------|\n| B | Another long text in this cell that needs wrapping |";
    let p = plain(&render(50, input));
    let first = p.split('\n').next().unwrap();
    let pos = first.chars().position(|c| c == '│').expect("separator");
    assert!(pos < 15);
}

#[test]
fn table_multi_line_alignment() {
    let input = "| ID | Description |\n|-----|-------------|\n| 1 | A short description |\n| 2 | A much longer description that will definitely need to wrap when rendered in a narrow viewport |";
    let p = plain(&render(40, input));
    let mut expected = None;
    for l in p.split('\n') {
        let t = l.trim();
        if t.is_empty() || t.starts_with('─') {
            continue;
        }
        if let Some(pos) = l.chars().position(|c| c == '│') {
            match expected {
                None => expected = Some(pos),
                Some(e) => assert_eq!(pos, e, "{l:?}"),
            }
        }
    }
}

#[test]
fn table_compact_mode() {
    assert_all_lines_width(&render(20, "| A | B | C | D |\n|---|---|---|---|\n| 1 | 2 | 3 | 4 |"), 20);
}

#[test]
fn table_wrapped_cell_content() {
    let input = "| Header One | Header Two |\n|------------|------------|\n| Short | This cell has a lot of text that needs to wrap properly without losing any content |";
    let p = plain(&render(45, input));
    for w in ["Header", "One", "Two", "Short", "cell has", "properly", "content"] {
        assert!(p.contains(w), "{w}");
    }
}

#[test]
fn escaped_characters() {
    assert!(plain(&render(80, r"\*not italic\* and \**not bold\**")).contains("*not italic*"));
}

#[test]
fn mixed_content() {
    let input = "# Main Title\n\nThis is a paragraph with **bold** and *italic* text.\n\n## Code Example\n\n```go\nfmt.Println(\"Hello\")\n```\n\n- List item 1\n- List item 2\n\n> A blockquote\n\n---\n\nThe end.";
    let p = plain(&render(80, input));
    for w in ["Main Title", "bold", "italic", "Println", "List item", "blockquote", "The end"] {
        assert!(p.contains(w), "{w}");
    }
}

#[test]
fn word_wrapping() {
    let out = render(
        40,
        "This is a very long line that should be wrapped when the width is constrained to something reasonable like forty characters.",
    );
    assert!(out.split('\n').count() > 1);
}

#[test]
fn pads_to_width() {
    let out = render(20, "short\n\nmore");
    let lines: Vec<&str> = out.split('\n').collect();
    assert_eq!(lines.len(), 3);
    for l in lines {
        assert_eq!(plain(l).len(), 20);
        assert_eq!(width_of(l), 20);
    }
}

#[test]
fn strips_carriage_returns() {
    assert!(!render(20, "hello\rworld").contains('\r'));
}

#[test]
fn fixed_width_rectangle() {
    let input = "root\r\n\n\t\tNow I'll add the Pull button\n\x1b[31mRED\x1b[0m text and a very very very very very long line that must truncate";
    assert_all_lines_width(&render(30, input), 30);
}

#[test]
fn renderer_interface() {
    let r: &dyn Renderer = &FastRenderer::new(80);
    assert!(r.render("test").contains("test"));
}
