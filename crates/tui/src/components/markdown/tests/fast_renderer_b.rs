//! Port of `fast_renderer_test.go`, part 2 (wrapping, lists, styles).

use super::helpers::*;

#[test]
fn list_wrapping() {
    let out = render(40, "- This is a very long list item that contains a lot of text and should definitely wrap when rendered at a narrow width like forty characters or so");
    let p = plain(&out);
    let lines: Vec<&str> = p.trim().split('\n').collect();
    assert!(lines.len() > 1);
    assert!(lines[0].contains("- "));
    for l in &lines[1..] {
        if !l.trim().is_empty() {
            assert!(l.starts_with("  "), "{l:?}");
        }
    }
}

#[test]
fn paragraph_wrapping_with_styles() {
    let out = render(40, "This is **bold text** and this is *italic text* and they should wrap correctly at the proper visual width.");
    for l in out.trim().split('\n') {
        assert!(rune_width_of(l) <= 40, "{:?}", plain(l));
    }
}

#[test]
fn list_wrapping_with_styles() {
    let out = render(40, "- This is a list item with **bold text** and *italic text* that should wrap properly at the correct visual width");
    let p = plain(&out);
    let lines: Vec<&str> = p.trim().split('\n').collect();
    assert!(lines.len() > 1);
    for l in lines {
        assert!(rune_width_of(l) <= 40);
    }
}

#[test]
fn nested_list_wrapping() {
    let out = render(50, "- First level item with a very long description that needs to wrap\n  - Second level nested item that also has a very long description needing wrapping");
    let p = plain(&out);
    let lines: Vec<&str> = p.trim().split('\n').collect();
    assert!(lines.len() > 2);
    assert!(lines[0].starts_with("- "));
}

#[test]
fn code_block_in_list() {
    let out = render(50, "- List item\n  ```go\n  func main() {}\n  ```\n- Another item");
    let p = plain(&out);
    assert!(p.contains("List item") && p.contains("func main()") && p.contains("Another item"));
    assert_all_lines_width(&out, 50);
}

#[test]
fn code_block_in_nested_list() {
    let out = render(60, "- First level\n  - Nested item\n    ```\n    code here\n    ```\n  - Another nested");
    let p = plain(&out);
    for w in ["First level", "Nested item", "code here", "Another nested"] {
        assert!(p.contains(w), "{w}");
    }
    assert_all_lines_width(&out, 60);
}

#[test]
fn all_lines_same_width() {
    for (name, input, width) in [
        ("paragraph", "This is a paragraph with some text that should be wrapped and padded to the exact width.", 40),
        ("list items", "- First item\n- Second item with more text\n- Third item", 40),
        (
            "mixed content",
            "# Heading\n\nThis is a paragraph.\n\n- List item 1\n- List item 2\n\n> A blockquote",
            50,
        ),
        ("styled text", "This has **bold** and *italic* text that needs proper width handling.", 40),
    ] {
        let out = render(width, input);
        for (i, l) in out.split('\n').enumerate() {
            assert_eq!(width_of(l), width, "{name} line {i}");
        }
    }
}

#[test]
fn inline_code_restores_base_style() {
    let out = render(80, "Hello `there` beautiful");
    let seqs = sgr_sequences(&out);
    assert!(seqs.len() >= 3);
    let all = seqs.concat();
    assert!(all.contains("38;5;") || all.contains("38;2;"));
    assert!(all.contains("38;2;"));
    assert!(all.contains("48;2;"));
}

#[test]
fn inline_code_text_content() {
    assert!(plain(&render(80, "Hello `there` beautiful")).contains("Hello there beautiful"));
}

#[test]
fn footnotes() {
    let p = plain(&render(
        80,
        "This has a footnote[^1] and another[^note].\n\n[^1]: First footnote content\n[^note]: Named footnote content",
    ));
    for w in ["[^1]", "[^note]", "First footnote content", "Named footnote content"] {
        assert!(p.contains(w), "{w}");
    }
}

#[test]
fn text_after_footnote_styled_correctly() {
    let out = render(80, "This has a footnote[^1] and **bold text** after.\n\n[^1]: Footnote content");
    assert!(plain(&out).contains("bold text"));
    assert!(sgr_sequences(&out).len() >= 2);
}

#[test]
fn strikethrough_with_inline_code() {
    let out = render(80, "This has ~~deprecated `code` here~~ text");
    assert!(plain(&out).contains("deprecated code here"));
    assert!(out.contains("\x1b[9m"));
}

#[test]
fn consecutive_headings_consistent_style() {
    let out = render(80, "# First Heading\n## Second Heading\n### Third Heading with `code`\n#### Fourth Heading");
    let p = plain(&out);
    for w in ["First Heading", "Second Heading", "Third Heading with code", "Fourth Heading"] {
        assert!(p.contains(w));
    }
    let bold = regex::Regex::new(r"\x1b\[1[;m]").unwrap();
    let mut count = 0;
    for l in out.split('\n') {
        if plain(l).contains("Heading") {
            assert!(bold.is_match(l), "{:?}", plain(l));
            count += 1;
        }
    }
    assert_eq!(count, 4);
}

#[test]
fn heading_bold_italic_maintains_color() {
    let out = render(80, "## Heading with **bold** and *italic* text");
    assert!(plain(&out).contains("Heading with bold and italic text"));
    assert!(out.contains("38;2;") || out.contains("38;5;"));
}

#[test]
fn table_cell_style_after_inline_code() {
    let out = render(80, "| Column 1 | Column 2 |\n|----------|----------|\n| Text `code` more | Plain |");
    let p = plain(&out);
    assert!(p.contains("Text code more") && p.contains("Plain"));
    assert!(sgr_sequences(&out).len() >= 4);
}

#[test]
fn nested_blockquotes_in_list() {
    let out = render(60, "- List item\n  > Blockquote level 1\n  >> Nested blockquote\n  > Back to level 1\n- Another item");
    let p = plain(&out);
    for w in ["List item", "Blockquote level 1", "Nested blockquote", "Another item"] {
        assert!(p.contains(w), "{w}");
    }
    assert_all_lines_width(&out, 60);
}
