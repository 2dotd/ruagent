//! Expected strings were produced by lipgloss v2.1.1 (`Style.Render` with
//! the same inputs, printed with `%q`), so they pin byte-identical output.

use super::*;

fn cases() -> Vec<(&'static str, Style, &'static str)> {
    let c = color;
    let n = new_style;
    vec![
        ("plain", n(), "a\tb"),
        ("bold fg", n().bold(true).foreground(c("#ff0000")), "hi there"),
        ("basic colors", n().foreground(c("1")).background(c("9")), "x"),
        ("indexed", n().foreground(c("21")).background(c("200")), "x"),
        ("underline", n().underline(true).foreground(c("#00ff00")), "a b"),
        ("strike", n().strikethrough(true), "a b"),
        ("marker underline", n().underline(true), "\x00"),
        (
            "italic faint reverse",
            n().italic(true).faint(true).reverse(true).background(c("#111")),
            "x\nyy",
        ),
        ("padding", n().padding(&[1, 2]).background(c("#123456")), "ab\nc"),
        ("margin", n().margin(&[1, 2]), "ab"),
        (
            "rounded border",
            n().border(rounded_border(), &[])
                .border_foreground(&[c("#abcdef")])
                .padding(&[0, 1]),
            "hey\nyou",
        ),
        (
            "left hidden",
            n().border_left(true).border_style(hidden_border()).padding(&[1, 1]),
            "msg",
        ),
        (
            "thick left",
            n().border_left(true)
                .border_style(thick_border())
                .border_foreground(&[c("#ff00ff")]),
            "a\nb",
        ),
        ("width wrap", n().width(10), "the quick brown fox jumps over"),
        ("width center", n().width(9).align(&[Position::Center]), "abc"),
        (
            "width right",
            n().width(6).align(&[Position::Right]).background(c("#000000")),
            "ab",
        ),
        ("height", n().height(3), "a"),
        ("inline", n().inline(true).padding(&[1]), "a\nb"),
        ("maxwidth", n().max_width(3), "abcdef\nxy"),
        ("wide", n().width(5), "界界界界"),
        ("long word", n().width(4), "abcdefghij"),
        ("styled wrap", n().width(5), "\x1b[1mhello world\x1b[m"),
        ("double", n().border(double_border(), &[]), "x"),
        ("normal partial", n().border(normal_border(), &[true, false]), "x"),
        (
            "margin left icon",
            n().margin_left(2).foreground(c("#808080")).background(c("#ff0000")),
            "✓",
        ),
        ("bad colors", n().foreground(c("#zz0000")).background(c("nope")), "x"),
        ("numeric rgb", n().foreground(c("16711680")), "x"),
        ("hyphen wrap", n().width(6), "foo-bar-baz qux"),
        ("spaces wrap", n().width(5), "a    b     c"),
    ]
}

const WANT: &[(&str, &str)] = &[
    ("plain", "a    b"),
    ("bold fg", "\x1b[1;38;2;255;0;0mhi there\x1b[m"),
    ("basic colors", "\x1b[31;101mx\x1b[m"),
    ("indexed", "\x1b[38;5;21;48;5;200mx\x1b[m"),
    ("underline", "\x1b[4;38;2;0;255;0;4ma\x1b[m\x1b[38;2;0;255;0;4m \x1b[m\x1b[4;38;2;0;255;0;4mb\x1b[m"),
    ("strike", "\x1b[9ma\x1b[m\x1b[9m \x1b[m\x1b[9mb\x1b[m"),
    ("marker underline", "\x00"),
    ("italic faint reverse", "\x1b[3;7;2;48;2;17;17;17mx\x1b[m\x1b[7;48;2;17;17;17m \x1b[m\n\x1b[3;7;2;48;2;17;17;17myy\x1b[m"),
    ("padding", "\x1b[48;2;18;52;86m      \x1b[m\n\x1b[48;2;18;52;86m  \x1b[m\x1b[48;2;18;52;86mab\x1b[m\x1b[48;2;18;52;86m  \x1b[m\n\x1b[48;2;18;52;86m  \x1b[m\x1b[48;2;18;52;86mc\x1b[m\x1b[48;2;18;52;86m  \x1b[m\x1b[48;2;18;52;86m \x1b[m\n\x1b[48;2;18;52;86m      \x1b[m"),
    ("margin", "      \n  ab  \n      "),
    ("rounded border", "\x1b[38;2;171;205;239m╭─────╮\x1b[m\n\x1b[38;2;171;205;239m│\x1b[m hey \x1b[38;2;171;205;239m│\x1b[m\n\x1b[38;2;171;205;239m│\x1b[m you \x1b[38;2;171;205;239m│\x1b[m\n\x1b[38;2;171;205;239m╰─────╯\x1b[m"),
    ("left hidden", "      \n  msg \n      "),
    ("thick left", "\x1b[38;2;255;0;255m┃\x1b[ma\n\x1b[38;2;255;0;255m┃\x1b[mb"),
    ("width wrap", "the quick \nbrown fox \njumps over"),
    ("width center", "   abc   "),
    ("width right", "\x1b[48;2;0;0;0m    \x1b[m\x1b[48;2;0;0;0mab\x1b[m"),
    ("height", "a\n \n "),
    ("inline", "a b"),
    ("maxwidth", "abc\nxy "),
    ("wide", "界界 \n界界 "),
    ("long word", "abcd\nefgh\nij  "),
    ("styled wrap", "\x1b[1mhello\x1b[m\n\x1b[1mworld\x1b[m"),
    ("double", "╔═╗\n║x║\n╚═╝"),
    ("normal partial", "─\nx\n─"),
    ("margin left icon", "  \x1b[38;2;128;128;128;48;2;255;0;0m✓\x1b[m"),
    ("bad colors", "x"),
    ("numeric rgb", "\x1b[38;2;255;0;0mx\x1b[m"),
    ("hyphen wrap", "foo-  \nbar-  \nbaz   \nqux   "),
    ("spaces wrap", "a    \nb    \nc    "),
];

#[test]
fn render_matches_lipgloss() {
    let cases = cases();
    assert_eq!(cases.len(), WANT.len());
    let mut failures = Vec::new();
    for ((name, style, input), (want_name, want)) in cases.iter().zip(WANT) {
        assert_eq!(name, want_name);
        let got = style.render(input);
        if got != *want {
            failures.push(format!("{name}:\n  got  {got:?}\n  want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn color_parsing() {
    assert_eq!(color("#fff"), Color::Rgb(255, 255, 255));
    assert_eq!(color("#0A0b0C"), Color::Rgb(10, 11, 12));
    assert_eq!(color("#12345"), Color::NoColor);
    assert_eq!(color("-3"), Color::Basic(3));
    assert_eq!(color("255"), Color::Indexed(255));
    assert_eq!(color(""), Color::NoColor);
    assert_eq!(Color::Indexed(196).rgb(), (0xff, 0, 0));
    assert_eq!(Color::Indexed(244).rgb(), (128, 128, 128));
    assert_eq!(Color::NoColor.rgb(), (0, 0, 0));
}

#[test]
fn frame_sizes() {
    let s = new_style()
        .border(rounded_border(), &[])
        .padding(&[0, 1])
        .margin(&[0, 2]);
    assert_eq!(s.get_horizontal_frame_size(), 8);
    assert_eq!(new_style().get_horizontal_border_size(), 0);
}

#[test]
fn width_is_max_ansi_stripped_line_width() {
    // lipgloss v2.1.1 size.go: max per-line ansi.StringWidth over \n splits.
    assert_eq!(width(""), 0);
    assert_eq!(width("hello"), 5);
    assert_eq!(width("\x1b[31mred\x1b[0m"), 3);
    assert_eq!(width("ab\ncdef\nx"), 4);
    assert_eq!(width("コンニチハ"), 10);
    assert_eq!(width("a\n😀"), 2);
}
