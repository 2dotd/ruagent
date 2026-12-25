//! Port of `pkg/tui/styles/agent_colors.go`: per-agent badge and accent
//! colors generated from the theme's hue list.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

use super::colorutil::{
    best_foreground_hex, color_to_rgb, generate_accent_palette, generate_badge_palette, rgb_to_hex,
    DEFAULT_AGENT_HUES,
};
use super::{current, current_theme};
use crate::lipgloss::{color, new_style, Color, Style};

/// Resolved foreground and background colors for an agent badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentBadgeColors {
    pub fg: Color,
    pub bg: Color,
}

fn fallback_badge_colors() -> AgentBadgeColors {
    AgentBadgeColors {
        fg: color("#ffffff"),
        bg: color("#1D63ED"),
    }
}

/// Go evaluates the fallbacks at package init, before `ApplyTheme` has set
/// `BaseStyle`, so they start from an empty style.
fn fallback_badge_style() -> Style {
    let c = fallback_badge_colors();
    new_style().foreground(c.fg).background(c.bg).padding(&[0, 1])
}

fn fallback_accent_style() -> Style {
    new_style().foreground(color("#98C379"))
}

#[derive(Clone)]
struct CachedBadgeStyle {
    colors: AgentBadgeColors,
    style: Style,
}

#[derive(Default)]
struct Registry {
    indices: HashMap<String, usize>,
    badge_styles: Vec<CachedBadgeStyle>,
    accent_styles: Vec<Style>,
}

static REGISTRY: RwLock<Option<Registry>> = RwLock::new(None);
static AGENT_COLOR_GENERATION: AtomicU64 = AtomicU64::new(0);

fn with_registry<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    let mut guard = REGISTRY.write().unwrap();
    f(guard.get_or_insert_with(Registry::default))
}

fn read_registry<R>(f: impl FnOnce(&Registry) -> R) -> R {
    let guard = REGISTRY.read().unwrap();
    match guard.as_ref() {
        Some(r) => f(r),
        None => f(&Registry::default()),
    }
}

/// Identifies the agent palette and name order used by cached renders.
pub fn agent_color_generation() -> u64 {
    AGENT_COLOR_GENERATION.load(Ordering::SeqCst)
}

/// Updates the agent name → index mapping and rebuilds the style cache.
pub fn set_agent_order(agent_names: &[&str]) {
    let indices: HashMap<String, usize> = agent_names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.to_string(), i))
        .collect();
    // Building styles reads the current theme, so do it before taking the lock.
    let unchanged = read_registry(|r| !r.badge_styles.is_empty() && r.indices == indices);
    if unchanged {
        return;
    }
    let (badges, accents) = build_cache();
    with_registry(|r| {
        r.indices = indices;
        r.badge_styles = badges;
        r.accent_styles = accents;
    });
    AGENT_COLOR_GENERATION.fetch_add(1, Ordering::SeqCst);
}

fn build_cache() -> (Vec<CachedBadgeStyle>, Vec<Style>) {
    let theme = current_theme();
    let base = current().base_style.clone();
    let hues: &[f64] = if theme.colors.agent_hues.is_empty() {
        &DEFAULT_AGENT_HUES
    } else {
        &theme.colors.agent_hues
    };
    let bg = color(&theme.colors.background);
    let badges = generate_badge_palette(hues, bg)
        .into_iter()
        .map(|bg_color| {
            let (r, g, b) = color_to_rgb(bg_color);
            let fg_hex = best_foreground_hex(
                &rgb_to_hex(r, g, b),
                &[&theme.colors.text_bright, &theme.colors.background, "#000000", "#ffffff"],
            );
            let colors = AgentBadgeColors {
                fg: color(&fg_hex),
                bg: bg_color,
            };
            CachedBadgeStyle {
                colors,
                style: base
                    .clone()
                    .foreground(colors.fg)
                    .background(colors.bg)
                    .padding(&[0, 1]),
            }
        })
        .collect();
    let accents = generate_accent_palette(hues, bg)
        .into_iter()
        .map(|c| base.clone().foreground(c))
        .collect();
    (badges, accents)
}

/// Rebuilds cached agent styles against the current theme.
pub fn invalidate_agent_color_cache() {
    let (badges, accents) = build_cache();
    with_registry(|r| {
        r.badge_styles = badges;
        r.accent_styles = accents;
    });
    AGENT_COLOR_GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// Badge colors for `agent_name`, or the fallback for unknown agents.
pub fn agent_badge_colors_for(agent_name: &str) -> AgentBadgeColors {
    read_registry(|r| match r.indices.get(agent_name) {
        Some(&i) if !r.badge_styles.is_empty() => r.badge_styles[i % r.badge_styles.len()].colors,
        _ => fallback_badge_colors(),
    })
}

/// Badge style for `agent_name`.
pub fn agent_badge_style_for(agent_name: &str) -> Style {
    read_registry(|r| match r.indices.get(agent_name) {
        Some(&i) if !r.badge_styles.is_empty() => r.badge_styles[i % r.badge_styles.len()].style.clone(),
        _ => fallback_badge_style(),
    })
}

/// Foreground-only style for agent names (sidebar).
pub fn agent_accent_style_for(agent_name: &str) -> Style {
    read_registry(|r| match r.indices.get(agent_name) {
        Some(&i) if !r.accent_styles.is_empty() => r.accent_styles[i % r.accent_styles.len()].clone(),
        _ => fallback_accent_style(),
    })
}

#[cfg(test)]
pub(crate) fn badge_cache_len() -> usize {
    read_registry(|r| r.badge_styles.len())
}

#[cfg(test)]
pub(crate) fn reset_agent_registry() {
    *REGISTRY.write().unwrap() = None;
}
