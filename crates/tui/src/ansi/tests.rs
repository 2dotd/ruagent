//! Rows adapted from `x/ansi` `method_test.go` (GraphemeWidth column) plus
//! edge cases used by the renderers.

use super::*;

#[test]
fn string_width_matches_grapheme_width_method() {
    for (name, input, want) in [
        ("empty", "", 0),
        ("ascii", "hello", 5),
        ("ansi", "\x1b[31mred\x1b[0m", 3),
        ("wide chars", "コンニチハ", 10),
        ("emoji", "😀", 2),
        ("flag emoji", "🏳\u{FE0F}\u{200D}🌈", 2),
        ("zwj family", "👨\u{200D}👩\u{200D}👧\u{200D}👦", 2),
        ("skin tone", "👍🏽", 2),
        ("combining mark", "e\u{0301}", 1),
        ("vs16", "⚠\u{FE0F}", 2),
        ("text presentation", "⚙", 1),
        ("box drawing", "╭──╮", 4),
        ("osc hyperlink", "\x1b]8;;http://x\x07link\x1b]8;;\x07", 4),
        ("control", "a\nb\t", 2),
    ] {
        assert_eq!(string_width(input), want, "{name}");
    }
}

#[test]
fn strip_removes_csi_and_osc() {
    assert_eq!(strip("\x1b[1;31mhi\x1b[0m"), "hi");
    assert_eq!(strip("\x1b]8;;http://x\x1b\\a\x1b]8;;\x1b\\"), "a");
    assert_eq!(strip("plain\n"), "plain\n");
    assert_eq!(strip("\x1b"), "");
}

#[test]
fn truncate_cases() {
    assert_eq!(truncate("hello", 10, "…"), "hello");
    assert_eq!(truncate("hello world", 5, "…"), "hell…");
    assert_eq!(truncate("界界界", 4, "…"), "界…");
    assert_eq!(truncate("abc", 0, "…"), "");
    assert_eq!(truncate("\x1b[31mhello\x1b[0m", 3, ""), "\x1b[31mhel\x1b[0m");
}

#[test]
fn first_cluster_keeps_emoji_sequence() {
    let (c, w) = first_grapheme_cluster("⚙\u{FE0F}X");
    assert_eq!(c, "⚙\u{FE0F}");
    assert_eq!(w, 2);
    assert_eq!(first_grapheme_cluster(""), ("", 0));
}

#[test]
fn hyperlink_sequences_match_x_ansi() {
    // x/ansi v0.12.0 hyperlink.go: "\x1b]8;" + strings.Join(params, ":") + ";" + uri + "\x07"
    assert_eq!(set_hyperlink("https://example.com", &[]), "\x1b]8;;https://example.com\x07");
    assert_eq!(
        set_hyperlink("https://example.com", &["id=1", "anchor"]),
        "\x1b]8;id=1:anchor;https://example.com\x07"
    );
    // ResetHyperlink == SetHyperlink("", params...).
    assert_eq!(reset_hyperlink(&[]), "\x1b]8;;\x07");
    assert_eq!(reset_hyperlink(&["id=1"]), "\x1b]8;id=1;\x07");
}
