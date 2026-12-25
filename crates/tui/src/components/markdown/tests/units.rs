//! Edge cases beyond the Go suites for the helper functions.

use crate::components::markdown::incremental::stable_boundary;
use crate::components::markdown::inline::{find_url_end, render_inline_latex};
use crate::components::markdown::*;

#[test]
fn heading_level_cases() {
    assert_eq!(heading_level("# a"), 1);
    assert_eq!(heading_level("###"), 3);
    assert_eq!(heading_level("######\tx"), 6);
    assert_eq!(heading_level("####### x"), 0);
    assert_eq!(heading_level("#x"), 0);
    assert_eq!(heading_level(""), 0);
}

#[test]
fn list_items() {
    let i = parse_list_item("- [x] done").unwrap();
    assert!(i.task && i.checked && !i.ordered);
    assert_eq!(i.content, "done");
    let i = parse_list_item("12. twelve").unwrap();
    assert!(i.ordered);
    assert_eq!(i.content, "twelve");
    assert!(parse_list_item("1.5 x").is_none());
    assert!(parse_list_item("a. x").is_none());
    assert!(parse_list_item("1234567890. x").is_none());
    assert!(parse_list_item("-").is_none());
    assert!(parse_list_item("-x").is_none());
    assert!(parse_list_item("é. x").is_none());
    assert_eq!(list_source_width("  -   x"), 6);
    assert_eq!(list_source_width("\t1. x"), 7);
}

#[test]
fn indentation_helpers() {
    assert_eq!(indentation_width(" \t"), 4);
    assert_eq!(indentation_width("\t\t"), 8);
    assert_eq!(remove_indentation("    code", 2), "  code");
    assert_eq!(remove_indentation("\tcode", 2), "  code");
    assert_eq!(remove_indentation("x", 2), "x");
    assert_eq!(remove_indentation("  ", 4), "");
    assert_eq!(remove_indentation("abc", 0), "abc");
}

#[test]
fn horizontal_rules() {
    assert!(is_horizontal_rule("- - -"));
    assert!(is_horizontal_rule("  ***  "));
    assert!(!is_horizontal_rule("--"));
    assert!(!is_horizontal_rule("-*-"));
    assert!(!is_horizontal_rule("==="));
}

#[test]
fn fences() {
    assert_eq!(opening_fence("  ```rust "), ("```", "rust"));
    assert_eq!(opening_fence("~~~~"), ("~~~~", ""));
    assert_eq!(opening_fence("``"), ("", ""));
    assert_eq!(opening_fence("~~x"), ("", ""));
}

#[test]
fn url_end() {
    assert_eq!(find_url_end("https://a.b/c."), 13);
    assert_eq!(find_url_end("https://a.b/(x)) y"), 15);
    assert_eq!(find_url_end("https://a.b/c?!"), 13);
    assert_eq!(find_url_end("https://a.b/é d"), 14);
    assert_eq!(find_url_end(""), 0);
}

#[test]
fn inline_latex_rules() {
    assert!(render_inline_latex("$ x$").is_none());
    assert!(render_inline_latex("$x $").is_none());
    assert!(render_inline_latex("$5 and $10").is_none());
    assert!(render_inline_latex("$HOME$x").is_none());
    assert_eq!(render_inline_latex("$x$").unwrap(), ("x".to_string(), 3));
    // Pending math is swallowed while streaming.
    assert_eq!(render_inline_latex("$x^2").unwrap(), ("$x^2".to_string(), 4));
    assert!(render_inline_latex("$**x").is_none());
}

#[test]
fn table_layout_distribution() {
    let l = compute_table_layout(&[5, 5], &[5, 5], 20);
    assert!(!l.needs_wrap);
    assert_eq!(l.col_widths, vec![5, 5]);
    let l = compute_table_layout(&[10, 40], &[3, 8], 30);
    assert!(l.needs_wrap);
    assert_eq!(l.col_widths.iter().sum::<i64>(), 27);
    let l = compute_table_layout(&[3, 3, 3, 3], &[1, 1, 1, 1], 6);
    assert_eq!(l.sep, "│");
    assert_eq!(compute_table_layout(&[], &[], 10), Default::default());
    assert_eq!(distribute_width(&[4, 4], &[9, 9], 2), vec![4, 4]);
}

#[test]
fn stable_boundaries() {
    assert_eq!(stable_boundary(""), 0);
    assert_eq!(stable_boundary("a\n\nb"), 3);
    assert_eq!(stable_boundary("a\n\n"), 0);
    assert_eq!(stable_boundary("```\na\n\nb"), 0);
    assert_eq!(stable_boundary("- a\n\n- b"), 0);
    assert_eq!(stable_boundary("a\n\nb\n\nc"), 6);
}

#[test]
fn wrap_and_break() {
    assert_eq!(wrap_text("", 5), "");
    assert_eq!(wrap_text("abc", 0), "abc");
    assert_eq!(wrap_text("aa bb cc", 5), "aa bb\ncc");
    assert_eq!(break_word("界界界", 4), vec!["界界", "界"]);
    assert_eq!(break_word("x", 0), vec!["x"]);
}

#[test]
fn ansi_style_layering() {
    let base = AnsiStyle {
        prefix: "\x1b[31m".into(),
        suffix: "\x1b[m".into(),
        ..Default::default()
    };
    let b = base.with_bold();
    assert_eq!(b.prefix, "\x1b[1m\x1b[31m");
    assert_eq!(b.suffix, "\x1b[22m\x1b[31m");
    assert!(b.has_bold);
    let plain = AnsiStyle::default().with_italic();
    assert_eq!(plain.prefix, "\x1b[3m");
    assert_eq!(plain.suffix, "\x1b[m");
    assert!(AnsiStyle::default().with_strikethrough().has_strike);
}

#[test]
fn underlined_styles_build_empty_ansi_style() {
    // lipgloss styles each grapheme of an underlined string separately and
    // passes the NUL marker through unstyled.
    let s = crate::lipgloss::new_style().underline(true).bold(true);
    assert_eq!(build_ansi_style(&s), AnsiStyle::default());
}

#[test]
fn renders_with_unicode_and_tiny_widths_without_panicking() {
    let _g = crate::styles::test_lock();
    for w in [0, 1, 2, 5, 9] {
        for input in [
            "# 界界界 heading",
            "| 界 | é\u{301} |\n|-|-|\n| 😀 | x |",
            "- 界界界界界界 list",
            "```\n界界界界界界界界\n```",
            "> 界界界 quote",
            "[^界]: note 界",
            "text\u{a0}with nbsp and $é$",
        ] {
            let _ = FastRenderer::new(w).render(input);
        }
    }
}
