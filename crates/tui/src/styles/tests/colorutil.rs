//! Port of `colorutil_test.go`.

use crate::lipgloss::color;
use crate::styles::colorutil::*;

fn near(a: f64, b: f64, d: f64) -> bool {
    (a - b).abs() <= d
}

#[test]
fn parse_hex_rgb_valid_6_digit() {
    let (r, g, b) = parse_hex_rgb("#FF8000").unwrap();
    assert!(near(r, 1.0, 0.01) && near(g, 0.502, 0.01) && near(b, 0.0, 0.01));
}

#[test]
fn parse_hex_rgb_valid_3_digit() {
    let (r, g, b) = parse_hex_rgb("#F00").unwrap();
    assert!(near(r, 1.0, 0.01) && near(g, 0.0, 0.01) && near(b, 0.0, 0.01));
}

#[test]
fn parse_hex_rgb_invalid() {
    for input in ["", "FF0000", "#GG0000", "#FF00", "#FF000000", "#é00"] {
        assert!(parse_hex_rgb(input).is_none(), "expected failure for {input:?}");
    }
}

#[test]
fn rgb_to_hex_roundtrip() {
    let (r, g, b) = parse_hex_rgb(&rgb_to_hex(0.2, 0.4, 0.6)).unwrap();
    assert!(near(r, 0.2, 0.01) && near(g, 0.4, 0.01) && near(b, 0.6, 0.01));
}

#[test]
fn rgb_to_hex_black_white() {
    assert_eq!(rgb_to_hex(0.0, 0.0, 0.0), "#000000");
    assert_eq!(rgb_to_hex(1.0, 1.0, 1.0), "#ffffff");
    assert_eq!(rgb_to_hex(-1.0, 2.0, 0.5), "#00ff80");
}

#[test]
fn linearization_roundtrip() {
    for v in [0.0, 0.1, 0.5, 0.9, 1.0] {
        assert!(near(linear_to_srgb(srgb_to_linear(v)), v, 0.001), "{v}");
    }
}

#[test]
fn relative_luminance_black_white() {
    assert!(near(relative_luminance(0.0, 0.0, 0.0), 0.0, 0.001));
    assert!(near(relative_luminance(1.0, 1.0, 1.0), 1.0, 0.001));
}

#[test]
fn relative_luminance_hex_values() {
    assert!(near(relative_luminance_hex("#ffffff").unwrap(), 1.0, 0.001));
    assert!(near(relative_luminance_hex("#000000").unwrap(), 0.0, 0.001));
}

#[test]
fn contrast_ratio_black_white() {
    assert!(near(contrast_ratio(color("#000000"), color("#ffffff")), 21.0, 0.1));
}

#[test]
fn contrast_ratio_same_color() {
    let c = color("#808080");
    assert!(near(contrast_ratio(c, c), 1.0, 0.001));
}

#[test]
fn contrast_ratio_hex_values() {
    assert!(near(contrast_ratio_hex("#000000", "#ffffff").unwrap(), 21.0, 0.1));
    assert!(contrast_ratio_hex("bad", "#ffffff").is_none());
}

#[test]
fn best_foreground_hex_picks_highest_contrast() {
    assert_eq!(best_foreground_hex("#000000", &["#333333", "#ffffff"]), "#ffffff");
    assert_eq!(best_foreground_hex("#ffffff", &["#000000", "#cccccc"]), "#000000");
    // Edge cases: no candidates, unparsable candidates keep the first.
    assert_eq!(best_foreground_hex("#ffffff", &[]), "");
    assert_eq!(best_foreground_hex("#ffffff", &["nope", "also"]), "nope");
}

#[test]
fn rgb_to_hsl_primaries_and_gray() {
    for ((r, g, b), want_h) in [((1.0, 0.0, 0.0), 0.0), ((0.0, 1.0, 0.0), 120.0), ((0.0, 0.0, 1.0), 240.0)] {
        let (h, s, l) = rgb_to_hsl(r, g, b);
        assert!(near(h, want_h, 0.1) && near(s, 1.0, 0.01) && near(l, 0.5, 0.01));
    }
    let (_, s, l) = rgb_to_hsl(0.5, 0.5, 0.5);
    assert!(near(s, 0.0, 0.01) && near(l, 0.5, 0.01));
}

#[test]
fn hsl_to_rgb_roundtrip() {
    for (r, g, b) in [(1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0), (0.5, 0.5, 0.5), (0.2, 0.6, 0.8)] {
        let (h, s, l) = rgb_to_hsl(r, g, b);
        let (r2, g2, b2) = hsl_to_rgb(h, s, l);
        assert!(near(r, r2, 0.01) && near(g, g2, 0.01) && near(b, b2, 0.01), "{r} {g} {b}");
    }
}

#[test]
fn muted_contrast_fg_dark_and_light_bg() {
    let dark = color("#1C1C22");
    let lum = |c| {
        let (r, g, b) = color_to_rgb(c);
        relative_luminance(r, g, b)
    };
    assert!(lum(muted_contrast_fg(dark)) > lum(dark));
    let light = color("#eff1f5");
    assert!(lum(muted_contrast_fg(light)) < lum(light));
}

#[test]
fn ensure_contrast_already_sufficient() {
    let fg = color("#ffffff");
    assert_eq!(color_to_rgb(ensure_contrast(fg, color("#000000"))), color_to_rgb(fg));
}

#[test]
fn ensure_contrast_boosts_low_contrast() {
    let bg = color("#222222");
    let result = ensure_contrast(color("#333333"), bg);
    assert!(contrast_ratio(result, bg) >= MIN_INDICATOR_CONTRAST);
}

#[test]
fn generate_badge_palette_length_and_distinct() {
    let bg = color("#1C1C22");
    let palette = generate_badge_palette(&DEFAULT_AGENT_HUES, bg);
    assert_eq!(palette.len(), DEFAULT_AGENT_HUES.len());
    let set: std::collections::HashSet<String> = palette
        .iter()
        .map(|c| {
            let (r, g, b) = color_to_rgb(*c);
            rgb_to_hex(r, g, b)
        })
        .collect();
    assert_eq!(set.len(), palette.len());
}

#[test]
fn generate_accent_palette_correct_length() {
    assert_eq!(
        generate_accent_palette(&DEFAULT_AGENT_HUES, color("#1C1C22")).len(),
        DEFAULT_AGENT_HUES.len()
    );
    assert!(generate_accent_palette(&[], color("#1C1C22")).is_empty());
}

#[test]
fn generate_badge_palette_dark_vs_light() {
    let dark = generate_badge_palette(&DEFAULT_AGENT_HUES[..1], color("#1C1C22"));
    let light = generate_badge_palette(&DEFAULT_AGENT_HUES[..1], color("#eff1f5"));
    let lum = |c| {
        let (r, g, b) = color_to_rgb(c);
        relative_luminance(r, g, b)
    };
    assert!((lum(dark[0]) - lum(light[0])).abs() > 0.01);
}

#[test]
fn color_distance_cie76_cases() {
    let red = color("#FF0000");
    assert!(near(color_distance_cie76(red, red), 0.0, 0.001));
    assert!(color_distance_cie76(color("#000000"), color("#ffffff")) > 50.0);
    assert!(color_distance_cie76(red, color("#FF1100")) < 10.0);
}

#[test]
fn color_to_rgb_known_values() {
    let (r, g, b) = color_to_rgb(color("#ff0000"));
    assert!(near(r, 1.0, 0.01) && near(g, 0.0, 0.01) && near(b, 0.0, 0.01));
}

#[test]
fn default_agent_hues_length_and_range() {
    assert_eq!(DEFAULT_AGENT_HUES.len(), 16);
    assert!(DEFAULT_AGENT_HUES.iter().all(|h| (0.0..360.0).contains(h)));
}

#[test]
fn rgb_to_color_has_components() {
    let (r, g, b) = rgb_to_color(0.5, 0.5, 0.5).rgb();
    assert!(r > 0 && g > 0 && b > 0);
}

#[test]
fn lab_f_below_threshold() {
    let v = lab_f(0.001);
    assert!(v.is_finite());
}

#[test]
fn derive_emphasis_bg_passes_through_invalid_and_keeps_hue() {
    assert_eq!(derive_emphasis_bg("nope"), color("nope"));
    let (r, g, b) = color_to_rgb(derive_emphasis_bg("#20303B"));
    let (h0, _, _) = rgb_to_hsl(0x20 as f64 / 255.0, 0x30 as f64 / 255.0, 0x3b as f64 / 255.0);
    let (h1, _, _) = rgb_to_hsl(r, g, b);
    assert!(near(h0, h1, 3.0));
}

#[test]
fn blend_color_endpoints() {
    let (a, b) = (color("#000000"), color("#ffffff"));
    assert_eq!(blend_color(a, b, 0.0), color("#000000"));
    assert_eq!(blend_color(a, b, 1.0), color("#ffffff"));
}
