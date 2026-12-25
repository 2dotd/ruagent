//! Port of `pkg/tui/styles/colorutil.go`: hex parsing, WCAG contrast, HSL,
//! CIELAB distance and palette generation.

use super::theme::ThemeColors;
use crate::lipgloss::{color, Color};

/// Parses "#RGB" or "#RRGGBB" into normalized [0,1] sRGB components.
pub fn parse_hex_rgb(hex: &str) -> Option<(f64, f64, f64)> {
    let h = hex.strip_prefix('#')?;
    let h: String = if h.len() == 3 {
        h.chars().flat_map(|c| [c, c]).collect()
    } else {
        h.to_string()
    };
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let p = |s: &str| u8::from_str_radix(s, 16).ok().map(|v| v as f64 / 255.0);
    Some((p(&h[0..2])?, p(&h[2..4])?, p(&h[4..6])?))
}

/// Normalized [0,1] sRGB components of a color.
pub fn color_to_rgb(c: Color) -> (f64, f64, f64) {
    let (r, g, b) = c.rgb();
    // Go divides the 16-bit channel (v*257) by 65535, which equals v/255.
    (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)
}

/// Formats normalized sRGB as "#rrggbb".
pub fn rgb_to_hex(r: f64, g: f64, b: f64) -> String {
    format!("#{:02x}{:02x}{:02x}", clamp8(r), clamp8(g), clamp8(b))
}

pub fn rgb_to_color(r: f64, g: f64, b: f64) -> Color {
    color(&rgb_to_hex(r, g, b))
}

/// Mixes two colors by `ratio` (0 = a, 1 = b).
pub fn blend_color(a: Color, b: Color, ratio: f64) -> Color {
    let (ar, ag, ab) = color_to_rgb(a);
    let (br, bg, bb) = color_to_rgb(b);
    rgb_to_color(ar + (br - ar) * ratio, ag + (bg - ag) * ratio, ab + (bb - ab) * ratio)
}

fn clamp8(v: f64) -> u8 {
    if v < 0.0 {
        0
    } else if v > 1.0 {
        255
    } else {
        (v * 255.0 + 0.5) as u8
    }
}

pub(crate) fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.03928 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
pub(crate) fn linear_to_srgb(c: f64) -> f64 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// WCAG 2.x relative luminance.
pub(crate) fn relative_luminance(r: f64, g: f64, b: f64) -> f64 {
    0.2126 * srgb_to_linear(r) + 0.7152 * srgb_to_linear(g) + 0.0722 * srgb_to_linear(b)
}

pub(crate) fn relative_luminance_hex(hex: &str) -> Option<f64> {
    let (r, g, b) = parse_hex_rgb(hex)?;
    Some(relative_luminance(r, g, b))
}

fn relative_luminance_color(c: Color) -> f64 {
    let (r, g, b) = color_to_rgb(c);
    relative_luminance(r, g, b)
}

/// WCAG 2.x contrast ratio.
pub(crate) fn contrast_ratio(fg: Color, bg: Color) -> f64 {
    let (l1, l2) = (relative_luminance_color(fg), relative_luminance_color(bg));
    (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
}

pub(crate) fn contrast_ratio_hex(fg: &str, bg: &str) -> Option<f64> {
    let (l1, l2) = (relative_luminance_hex(fg)?, relative_luminance_hex(bg)?);
    Some((l1.max(l2) + 0.05) / (l1.min(l2) + 0.05))
}

/// The candidate with the highest contrast against `bg`; unparsable
/// candidates are skipped, and the first candidate wins when none parse.
pub(crate) fn best_foreground_hex(bg: &str, candidates: &[&str]) -> String {
    let Some(first) = candidates.first() else {
        return String::new();
    };
    let mut best = *first;
    let mut best_ratio = -1.0;
    for cand in candidates {
        if let Some(ratio) = contrast_ratio_hex(cand, bg) {
            if ratio > best_ratio {
                best_ratio = ratio;
                best = cand;
            }
        }
    }
    best.to_string()
}

const MUTED_CONTRAST_STRENGTH: f64 = 0.45;
pub(crate) const MIN_INDICATOR_CONTRAST: f64 = 4.5;
const MAX_BOOST_STEPS: u32 = 20;

/// A subtle but visible foreground for `bg`.
pub fn muted_contrast_fg(bg: Color) -> Color {
    let (rf, gf, bf) = color_to_rgb(bg);
    let lum = 0.299 * rf + 0.587 * gf + 0.114 * bf;
    let tgt = if lum > 0.5 { 0.0 } else { 1.0 };
    let s = MUTED_CONTRAST_STRENGTH;
    rgb_to_color(rf + (tgt - rf) * s, gf + (tgt - gf) * s, bf + (tgt - bf) * s)
}

/// Returns `fg` if it meets [`MIN_INDICATOR_CONTRAST`] against `bg`,
/// otherwise blends it toward white/black until it does.
pub fn ensure_contrast(fg: Color, bg: Color) -> Color {
    if contrast_ratio(fg, bg) >= MIN_INDICATOR_CONTRAST {
        return fg;
    }
    let (rf, gf, bf) = color_to_rgb(fg);
    let (br, bgc, bb) = color_to_rgb(bg);
    let t = if relative_luminance(br, bgc, bb) > 0.5 { 0.0 } else { 1.0 };
    for step in 1..=MAX_BOOST_STEPS {
        let k = step as f64 / MAX_BOOST_STEPS as f64;
        let candidate = rgb_to_color(rf + (t - rf) * k, gf + (t - gf) * k, bf + (t - bf) * k);
        if contrast_ratio(candidate, bg) >= MIN_INDICATOR_CONTRAST {
            return candidate;
        }
    }
    rgb_to_color(t, t, t)
}

/// sRGB → HSL with H in [0,360) and S, L in [0,1].
pub(crate) fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max_c = r.max(g.max(b));
    let min_c = r.min(g.min(b));
    let l = (max_c + min_c) / 2.0;
    if max_c == min_c {
        return (0.0, 0.0, l);
    }
    let d = max_c - min_c;
    let s = if l > 0.5 {
        d / (2.0 - max_c - min_c)
    } else {
        d / (max_c + min_c)
    };
    #[allow(clippy::float_cmp)]
    let mut h = if max_c == r {
        let mut h = (g - b) / d;
        if g < b {
            h += 6.0;
        }
        h
    } else if max_c == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    (h, s, l)
}

/// HSL → sRGB.
pub(crate) fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let h = h / 360.0;
    (
        hue_to_rgb(p, q, h + 1.0 / 3.0),
        hue_to_rgb(p, q, h),
        hue_to_rgb(p, q, h - 1.0 / 3.0),
    )
}

fn hue_to_rgb(p: f64, q: f64, mut t: f64) -> f64 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

/// 16 well-spaced default agent hues.
pub(crate) const DEFAULT_AGENT_HUES: [f64; 16] = [
    220.0, 280.0, 170.0, 30.0, 330.0, 140.0, 200.0, 260.0, 50.0, 0.0, 185.0, 20.0, 235.0, 295.0,
    155.0, 340.0,
];

fn is_dark(bg: Color) -> bool {
    let (r, g, b) = color_to_rgb(bg);
    relative_luminance(r, g, b) < 0.5
}

/// Badge backgrounds adapted to the theme background.
pub(crate) fn generate_badge_palette(hues: &[f64], bg: Color) -> Vec<Color> {
    let dark = is_dark(bg);
    hues.iter()
        .enumerate()
        .map(|(i, &hue)| {
            let i = i as f64;
            let (s, l) = if dark {
                (0.65 + 0.10 * (i * 0.7).sin(), 0.42 + 0.06 * (i * 0.9).cos())
            } else {
                (0.60 + 0.10 * (i * 0.7).sin(), 0.38 + 0.06 * (i * 0.9).cos())
            };
            let (r, g, b) = hsl_to_rgb(hue, s, l);
            color(&rgb_to_hex(r, g, b))
        })
        .collect()
}

/// Sidebar accent foregrounds adapted to the theme background.
pub(crate) fn generate_accent_palette(hues: &[f64], bg: Color) -> Vec<Color> {
    let dark = is_dark(bg);
    hues.iter()
        .enumerate()
        .map(|(i, &hue)| {
            let i = i as f64;
            let (s, l) = if dark {
                (0.55 + 0.15 * (i * 0.5).sin(), 0.68 + 0.08 * (i * 0.7).cos())
            } else {
                (0.70 + 0.15 * (i * 0.5).sin(), 0.30 + 0.06 * (i * 0.7).cos())
            };
            let (r, g, b) = hsl_to_rgb(hue, s, l);
            color(&rgb_to_hex(r, g, b))
        })
        .collect()
}

/// Euclidean distance in CIELAB (below ~25 is hard to tell apart).
#[cfg(test)]
pub(crate) fn color_distance_cie76(c1: Color, c2: Color) -> f64 {
    let (l1, a1, b1) = color_to_lab(c1);
    let (l2, a2, b2) = color_to_lab(c2);
    ((l1 - l2).powi(2) + (a1 - a2).powi(2) + (b1 - b2).powi(2)).sqrt()
}

#[cfg(test)]
fn color_to_lab(c: Color) -> (f64, f64, f64) {
    let (r, g, bl) = color_to_rgb(c);
    let (rl, gl, bll) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(bl));
    let x = (0.4124564 * rl + 0.3575761 * gl + 0.1804375 * bll) / 0.95047;
    let y = 0.2126729 * rl + 0.7151522 * gl + 0.0721750 * bll;
    let z = (0.0193339 * rl + 0.1191920 * gl + 0.9503041 * bll) / 1.08883;
    let (x, y, z) = (lab_f(x), lab_f(y), lab_f(z));
    (116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z))
}

#[cfg(test)]
pub(crate) fn lab_f(t: f64) -> f64 {
    if t > 0.008856 {
        t.cbrt()
    } else {
        7.787 * t + 16.0 / 116.0
    }
}

/// A gentler-saturated, slightly lifted (dark themes) or lowered (light
/// themes) variant of `hex` that keeps its hue; unparsable input passes through.
pub(crate) fn derive_emphasis_bg(hex: &str) -> Color {
    let Some((r, g, b)) = parse_hex_rgb(hex) else {
        return color(hex);
    };
    let (h, mut s, mut l) = rgb_to_hsl(r, g, b);
    if l < 0.5 {
        s = (s * 1.35).max(0.30).min(0.45);
        l = (l + 0.08).min(0.34);
    } else {
        s = (s * 1.35).max(0.35).min(0.55);
        l = (l - 0.09).max(0.72);
    }
    let (nr, ng, nb) = hsl_to_rgb(h, s, l);
    color(&rgb_to_hex(nr, ng, nb))
}

/// Gives the input its own surface in themes predating `editor_bg`.
pub(crate) fn raised_editor_color(colors: &ThemeColors) -> Color {
    if !colors.editor_bg.is_empty() {
        return color(&colors.editor_bg);
    }
    let (r, g, b) = color_to_rgb(color(&colors.background));
    let target = if relative_luminance(r, g, b) > 0.5 { 0.0 } else { 1.0 };
    const LIFT: f64 = 0.05;
    rgb_to_color(r + (target - r) * LIFT, g + (target - g) * LIFT, b + (target - b) * LIFT)
}
