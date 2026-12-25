//! Ports of `composite_test.go`, `fade_test.go`, `hooks_test.go`,
//! `context_gauge_test.go` plus checks of the markdown/chroma config.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::ansi;
use crate::chroma::TokenType;
use crate::lipgloss::{color, new_style};
use crate::styles::*;

const RESET_FULL: &str = "\x1b[0m";
const RESET_SHORT: &str = "\x1b[m";

fn trim_reset(s: &str) -> String {
    s.strip_suffix(RESET_FULL)
        .or_else(|| s.strip_suffix(RESET_SHORT))
        .unwrap_or(s)
        .to_string()
}

#[test]
fn render_composite_cascades_colors_only() {
    let parent = new_style()
        .background(color("#0000FF"))
        .foreground(color("#FFFFFF"))
        .bold(true);
    let content = new_style().foreground(color("#FF0000")).render("Hello") + " World";
    let output = render_composite(&parent, &content);
    assert!(output.contains("World"));
    assert!(output.contains("\x1b[1;"), "{output:?}");

    let parts: Vec<&str> = output.split(RESET_FULL).collect();
    assert!(parts.len() >= 2);
    let color_only = parent
        .clone()
        .unset_bold()
        .unset_padding()
        .unset_margins()
        .unset_width()
        .unset_height();
    let expected = trim_reset(&color_only.render(""));
    assert!(parts[1].starts_with(&expected), "{:?}", parts[1]);
    let full = trim_reset(
        &parent
            .clone()
            .unset_padding()
            .unset_margins()
            .unset_width()
            .unset_height()
            .render(""),
    );
    assert_ne!(expected, full);
}

#[test]
fn render_composite_fast_path() {
    let parent = new_style().background(color("#0000FF")).foreground(color("#FFFFFF"));
    let output = render_composite(&parent, "Hello World");
    assert!(output.contains("Hello World"));
    assert!(output.contains("\x1b["));
}

#[test]
fn fade_line_table() {
    let palette = FadePalette::new((20, 40, 60), (220, 240, 200));
    let link = "\x1b]8;;https://example.test\x1b\\";
    let close_link = "\x1b]8;;\x1b\\";
    let hyperlink_in = format!("{link}\x1b[4:3;38:2::100:200:50;58;2;200;80;20m界{close_link}\x1b[59m");
    let hyperlink_want = format!("{link}\x1b[4:3;38;2;60;120;55;58;2;110;60;40m界{close_link}\x1b[59m\x1b[m");
    let cases: Vec<(&str, String, String)> = vec![
        (
            "default foreground",
            "plain 界👩\u{200d}💻".into(),
            "\x1b[38;2;120;140;130mplain 界👩\u{200d}💻\x1b[m".into(),
        ),
        ("blank", "   ".into(), "   ".into()),
        ("control only", "\x1b[?25l".into(), "\x1b[?25l".into()),
        ("incomplete escape", "text\x1b]8;;".into(), "text\x1b]8;;".into()),
        (
            "foreground and background",
            "\x1b[1;31;48;5;22mred\x1b[49;39mdefault".into(),
            "\x1b[1;38;2;112;20;30;48;2;10;67;30mred\x1b[49;38;2;120;140;130mdefault\x1b[m".into(),
        ),
        ("hyperlink, colon colors and underline", hyperlink_in, hyperlink_want),
        (
            "reset then attributes",
            "\x1b[92ma\x1b[0;3mb".into(),
            "\x1b[38;2;10;147;30ma\x1b[0;3m\x1b[38;2;120;140;130mb\x1b[m".into(),
        ),
        ("unsupported color", "\x1b[38;2;0;0mtext".into(), "\x1b[38;2;0;0mtext".into()),
    ];
    for (name, input, want) in cases {
        let got = palette.fade_line(&input, 0.5);
        assert_eq!(got, want, "{name}");
        assert_eq!(ansi::strip(&input), ansi::strip(&got), "{name}");
        assert_eq!(ansi::string_width(&input), ansi::string_width(&got), "{name}");
    }
    assert_eq!(palette.fade_line("x", 1.0), "x");
}

#[test]
fn current_fade_palette_uses_theme() {
    let _g = test_lock();
    apply_theme(None);
    let p = current_fade_palette();
    let t = default_theme();
    assert_eq!(p, FadePalette::new(color(&t.colors.background).rgb(), color(&t.colors.text_primary).rgb()));
}

#[test]
fn apply_theme_ref_falls_back_to_default() {
    let _g = test_lock();
    let original = current_theme();
    let theme = apply_theme_ref(DEFAULT_THEME_REF);
    assert_eq!(theme.r#ref, DEFAULT_THEME_REF);
    assert_eq!(current_theme().r#ref, theme.r#ref);
    let fallback = apply_theme_ref("no-such-theme");
    assert_eq!(fallback.name, default_theme().name);
    apply_theme(Some(original));
}

#[test]
fn on_theme_change_runs_after_each_apply() {
    let _g = test_lock();
    let original = current_theme();
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    {
        let (calls, enabled) = (calls.clone(), enabled.clone());
        on_theme_change(move || {
            if enabled.load(Ordering::SeqCst) {
                calls.fetch_add(1, Ordering::SeqCst);
            }
        });
    }
    apply_theme(Some(Arc::new(default_theme())));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    apply_theme_ref(DEFAULT_THEME_REF);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    enabled.store(false, Ordering::SeqCst);
    apply_theme(Some(original));
}

#[test]
fn context_gauge_level_for_table() {
    use ContextGaugeLevel::*;
    for (name, fill, threshold, want) in [
        ("empty context", 0.0, 0.0, Normal),
        ("below warning band", 0.5, 0.0, Normal),
        ("just below warning band", 0.674, 0.0, Normal),
        ("warning band starts", 0.675, 0.0, Warning),
        ("inside warning band", 0.80, 0.0, Warning),
        ("critical band starts", 0.855, 0.0, Critical),
        ("at threshold", 0.9, 0.0, Critical),
        ("full context", 1.0, 0.0, Critical),
        ("custom threshold normal", 0.3, 0.5, Normal),
        ("custom threshold warning", 0.4, 0.5, Warning),
        ("custom threshold critical", 0.48, 0.5, Critical),
        ("low fill high custom threshold", 0.7, 1.0, Normal),
        ("threshold above one falls back", 0.7, 1.5, Warning),
        ("negative threshold falls back", 0.9, -1.0, Critical),
        ("NaN threshold falls back", 0.7, f64::NAN, Warning),
    ] {
        assert_eq!(context_gauge_level_for(fill, threshold), want, "{name}");
    }
}

#[test]
fn context_percent_formats() {
    assert_eq!(context_percent(50, 100), "50%");
    assert_eq!(context_percent(150, 100), "150%");
    assert_eq!(context_percent(1, 0), "");
    assert_eq!(context_percent(1, -5), "");
}

#[test]
fn star_indicator_renders_glyphs() {
    let s = current();
    assert!(ansi::strip(&s.star_indicator(true)).starts_with('★'));
    assert!(ansi::strip(&s.star_indicator(false)).starts_with('☆'));
}

#[test]
fn markdown_style_follows_theme_with_fallbacks() {
    let _g = test_lock();
    let mut theme = default_theme();
    theme.markdown.heading = String::new();
    theme.colors.accent = "#010203".into();
    apply_theme(Some(Arc::new(theme)));
    let md = markdown_style();
    assert_eq!(md.h1.primitive.color.as_deref(), Some("#010203"));
    assert_eq!(md.h1.primitive.prefix, "## ");
    assert_eq!(md.list.level_indent, 2);
    assert_eq!(md.block_quote.indent, Some(1));
    assert_eq!(md.task.ticked, "[✓] ");
    assert_eq!(
        md.code_block.block.primitive.background_color.as_deref(),
        Some(default_theme().markdown.code_bg.as_str())
    );
    apply_theme(None);
}

#[test]
fn chroma_style_resolves_inheritance() {
    let _g = test_lock();
    apply_theme(None);
    let style = chroma_style();
    let d = default_theme();
    let kw = style.get(TokenType::KeywordConstant);
    assert_eq!(kw.colour, Some(color_rgb(&d.chroma.keyword)));
    let bg = style.get(TokenType::Text);
    assert_eq!(bg.background, Some(color_rgb(&d.chroma.background)));
}

fn color_rgb(hex: &str) -> (u8, u8, u8) {
    color(hex).rgb()
}
