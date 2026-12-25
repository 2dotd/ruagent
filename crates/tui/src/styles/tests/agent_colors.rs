//! Port of `agent_colors_test.go`. The registry is process-wide, so the
//! tests that mutate it hold the styles test lock.

use crate::lipgloss::color;
use crate::styles::colorutil::*;
use crate::styles::theme::{list_builtin_theme_refs, load_theme};
use crate::styles::*;

struct Reset;

impl Drop for Reset {
    fn drop(&mut self) {
        set_agent_order(&[]);
    }
}

fn order(names: &[&str]) -> Reset {
    set_agent_order(names);
    Reset
}

#[test]
fn agent_badge_style_for_uses_registered_order() {
    let _g = test_lock();
    let _r = order(&["root", "git-agent", "docs-writer"]);
    let r1 = agent_badge_style_for("root").render("x");
    let r2 = agent_badge_style_for("git-agent").render("x");
    let r3 = agent_badge_style_for("docs-writer").render("x");
    assert_ne!(r1, r2);
    assert_ne!(r2, r3);
    assert_ne!(r1, r3);
}

#[test]
fn agent_badge_style_for_unknown_agent_returns_fallback() {
    let _g = test_lock();
    let _r = order(&["root", "git-agent"]);
    let fallback = crate::lipgloss::new_style()
        .foreground(color("#ffffff"))
        .background(color("#1D63ED"))
        .padding(&[0, 1]);
    assert_eq!(agent_badge_style_for("unknown-agent").render("x"), fallback.render("x"));
}

#[test]
fn agent_badge_style_for_wraps_around_palette_size() {
    let _g = test_lock();
    current();
    invalidate_agent_color_cache();
    let size = crate::styles::agent_colors::badge_cache_len();
    assert!(size > 0);
    let agents: Vec<String> = (0..size + 3).map(|i| format!("agent-{i}")).collect();
    let refs: Vec<&str> = agents.iter().map(String::as_str).collect();
    let _r = order(&refs);
    let last = agent_badge_style_for(&agents[agents.len() - 1]).render("x");
    let wrapped = agent_badge_style_for(&agents[(size + 2) % size]).render("x");
    assert_eq!(last, wrapped);
}

#[test]
fn agent_badge_style_for_empty_registry_returns_fallback() {
    let _g = test_lock();
    crate::styles::agent_colors::reset_agent_registry();
    let _r = order(&[]);
    let fallback = crate::lipgloss::new_style()
        .foreground(color("#ffffff"))
        .background(color("#1D63ED"))
        .padding(&[0, 1]);
    assert_eq!(agent_badge_style_for("anything").render("x"), fallback.render("x"));
    assert_eq!(
        agent_accent_style_for("anything").render("x"),
        crate::lipgloss::new_style().foreground(color("#98C379")).render("x")
    );
}

#[test]
fn set_agent_order_updates_registry() {
    let _g = test_lock();
    let _r = order(&["a", "b", "c"]);
    let a1 = agent_badge_style_for("a").render("x");
    let c1 = agent_badge_style_for("c").render("x");
    assert_ne!(a1, c1);
    set_agent_order(&["c", "b", "a"]);
    assert_eq!(a1, agent_badge_style_for("c").render("x"));
    assert_eq!(c1, agent_badge_style_for("a").render("x"));
}

#[test]
fn agent_badge_style_for_produces_different_styles_per_index() {
    let _g = test_lock();
    let _r = order(&["root", "docs-writer"]);
    let r1 = agent_badge_style_for("root").render("root");
    let r2 = agent_badge_style_for("docs-writer").render("docs-writer");
    assert!(!r1.is_empty() && !r2.is_empty());
    assert_ne!(r1, r2);
}

#[test]
fn agent_styles_are_deterministic() {
    let _g = test_lock();
    let _r = order(&["root"]);
    assert_eq!(
        agent_badge_style_for("root").render("root"),
        agent_badge_style_for("root").render("root")
    );
    assert_eq!(
        agent_accent_style_for("root").render("root"),
        agent_accent_style_for("root").render("root")
    );
}

#[test]
fn agent_badge_colors_for_has_fg_and_bg() {
    let _g = test_lock();
    let _r = order(&["root"]);
    let colors = agent_badge_colors_for("root");
    assert!(!colors.fg.is_none());
    assert!(!colors.bg.is_none());
}

#[test]
fn set_agent_order_populates_cache() {
    let _g = test_lock();
    let _r = order(&["root", "docs-writer"]);
    assert!(crate::styles::agent_colors::badge_cache_len() > 0);
}

#[test]
fn set_agent_order_same_order_keeps_generation() {
    let _g = test_lock();
    let _r = order(&["x", "y"]);
    let generation = agent_color_generation();
    set_agent_order(&["x", "y"]);
    assert_eq!(agent_color_generation(), generation);
    set_agent_order(&["y", "x"]);
    assert!(agent_color_generation() > generation);
}

#[test]
fn invalidate_agent_color_cache_rebuilds_cached_styles() {
    let _g = test_lock();
    let _r = order(&["root"]);
    let before = agent_badge_style_for("root").render("root");
    invalidate_agent_color_cache();
    assert_eq!(before, agent_badge_style_for("root").render("root"));
}

#[test]
fn agent_badge_style_for_uses_cached_style() {
    let _g = test_lock();
    let _r = order(&["a", "b"]);
    for _ in 0..100 {
        assert!(!agent_badge_style_for("b").render("b").is_empty());
    }
}

const MIN_BADGE_CONTRAST: f64 = 4.5;
const MIN_ACCENT_CONTRAST: f64 = 3.0;
const MIN_COLOR_DISTANCE: f64 = 10.0;

fn for_each_theme(f: impl Fn(&str, &Theme, &[f64], crate::lipgloss::Color)) {
    let refs = list_builtin_theme_refs().unwrap();
    assert!(!refs.is_empty());
    for r in refs {
        let theme = load_theme(&r).unwrap();
        let hues: Vec<f64> = if theme.colors.agent_hues.is_empty() {
            DEFAULT_AGENT_HUES.to_vec()
        } else {
            theme.colors.agent_hues.clone()
        };
        f(&r, &theme, &hues, color(&theme.colors.background));
    }
}

#[test]
fn all_builtin_themes_agent_badge_contrast() {
    for_each_theme(|r, theme, hues, bg| {
        for (i, badge_bg) in generate_badge_palette(hues, bg).into_iter().enumerate() {
            let (cr, cg, cb) = color_to_rgb(badge_bg);
            let bg_hex = rgb_to_hex(cr, cg, cb);
            let fg_hex = best_foreground_hex(
                &bg_hex,
                &[&theme.colors.text_bright, &theme.colors.background, "#000000", "#ffffff"],
            );
            let ratio = contrast_ratio(color(&fg_hex), badge_bg);
            assert!(ratio >= MIN_BADGE_CONTRAST, "badge {i} ({bg_hex}/{fg_hex}) {ratio:.2} in {r}");
        }
    });
}

#[test]
fn all_builtin_themes_agent_accent_contrast() {
    for_each_theme(|r, _, hues, bg| {
        for (i, accent) in generate_accent_palette(hues, bg).into_iter().enumerate() {
            let ratio = contrast_ratio(accent, bg);
            assert!(ratio >= MIN_ACCENT_CONTRAST, "accent {i} {ratio:.2} in {r}");
        }
    });
}

#[test]
fn all_builtin_themes_agent_badge_distinctness() {
    for_each_theme(|r, _, hues, bg| {
        let p = generate_badge_palette(hues, bg);
        for i in 0..p.len() {
            for j in i + 1..p.len() {
                let d = color_distance_cie76(p[i], p[j]);
                assert!(d >= MIN_COLOR_DISTANCE, "badges {i},{j} ΔE={d:.1} in {r}");
            }
        }
    });
}

#[test]
fn all_builtin_themes_agent_accent_distinctness() {
    for_each_theme(|r, _, hues, bg| {
        let p = generate_accent_palette(hues, bg);
        for i in 0..p.len() {
            for j in i + 1..p.len() {
                let d = color_distance_cie76(p[i], p[j]);
                assert!(d >= MIN_COLOR_DISTANCE, "accents {i},{j} ΔE={d:.1} in {r}");
            }
        }
    });
}

/// Go `TestAgentColorAuditReport` only logs; here it checks the report can be
/// built for every theme and prints it with `--nocapture`.
#[test]
fn agent_color_audit_report() {
    for_each_theme(|r, theme, hues, bg| {
        let badges = generate_badge_palette(hues, bg);
        let accents = generate_accent_palette(hues, bg);
        println!("=== Agent Color Audit: {} (bg: {}) [{r}] ===", theme.name, theme.colors.background);
        for i in 0..hues.len() {
            let (br, bgc, bb) = color_to_rgb(badges[i]);
            let (ar, ag, ab) = color_to_rgb(accents[i]);
            println!(
                "{i:<5} {:<10.0} {:<10} {:<10.2}",
                hues[i],
                rgb_to_hex(br, bgc, bb),
                contrast_ratio(accents[i], bg)
            );
            let _ = rgb_to_hex(ar, ag, ab);
        }
    });
}
