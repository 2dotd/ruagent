//! Port of `pkg/tui/components/toolcommon/effort_gauge.go`: the fixed
//! six-cell thinking-effort gauge and its marker vocabulary.

use ruagent_support::effort::{self, Level};

use crate::lipgloss::{new_style, Style};
use crate::styles::{self, GAUGE_EMPTY, GAUGE_FILLED, TOKEN_GLYPH};

/// Go's `EffortGaugeCells`: the fixed cell width of the effort gauge. The
/// six cells map one-to-one onto the six selectable effort levels, so the
/// gauge is lossless: the filled-cell count alone identifies the level,
/// and the color ramp is a secondary cue.
pub const EFFORT_GAUGE_CELLS: usize = 6;

/// Go's `effortCells`: maps each selectable effort level to its
/// filled-cell count. The mapping is lossless (six levels onto six
/// cells). Go's map lookup yields 0 for a level without an entry
/// (`None`), mirrored here.
fn effort_cells(level: Level) -> usize {
    match level {
        Level::None => 0,
        Level::Minimal => 1,
        Level::Low => 2,
        Level::Medium => 3,
        Level::High => 4,
        Level::XHigh => 5,
        Level::Max => 6,
    }
}

/// Go's `EffortFillStyle`: returns the foreground style for a level's
/// filled cells — a low-to-high ramp (muted → accent → highlight →
/// success → warning) kept as a secondary cue on top of the now-lossless
/// cell count. Colors come from the active theme so the gauge stays
/// theme-aware.
pub fn effort_fill_style(level: Level) -> Style {
    let current = styles::current();
    let c = match level {
        Level::Minimal => current.text_muted,
        Level::Low => current.accent,
        Level::Medium => current.highlight,
        Level::High | Level::XHigh => current.success,
        Level::Max => current.warning,
        // Go's `default` arm (levels without a ramp entry).
        Level::None => current.text_muted,
    };
    new_style().foreground(c)
}

/// Go's `effortEmptyStyle`: the faint style used for unfilled gauge cells.
fn effort_empty_style() -> Style {
    let current = styles::current();
    new_style().foreground(current.text_muted).faint(true)
}

/// Go's `EffortGauge`: renders the fixed-width six-cell gauge for an
/// effort level — the filled cells take the level's ramp color, the rest
/// are faint. The width is constant across levels so the badge column
/// stays aligned wherever the gauge is shown (roster rows, focus card,
/// agent-details dialog).
pub fn effort_gauge(level: Level) -> String {
    let filled = effort_cells(level);
    let fill_style = effort_fill_style(level);
    let empty_style = effort_empty_style();
    let mut out = String::new();
    for i in 0..EFFORT_GAUGE_CELLS {
        if i < filled {
            out.push_str(&fill_style.render(GAUGE_FILLED));
        } else {
            out.push_str(&empty_style.render(GAUGE_EMPTY));
        }
    }
    out
}

/// Go's `EffortGaugeEmpty`: renders a fully empty, faint six-cell gauge.
/// It marks a model that is capable of thinking but has it switched off
/// ("off"), reading as "capable but disabled" — distinct from a
/// non-capable model, which shows no gauge at all.
pub fn effort_gauge_empty() -> String {
    let cell = effort_empty_style().render(GAUGE_EMPTY);
    cell.repeat(EFFORT_GAUGE_CELLS)
}

/// Go's `ThinkingMarker`: returns the compact visual marker for a
/// thinking wire label, used in the gauge column of the focus card and
/// the agent-details dialog:
///
/// - an effort level → the six-cell effort gauge (colored)
/// - "off"           → a dim empty gauge
/// - "adaptive"      → the muted word "auto"
/// - a token budget  → the token glyph "◉"
/// - an empty label  → "" (no marker)
///
/// Unknown/future level words yield "" so the descriptive value still
/// carries the meaning.
pub fn thinking_marker(label: &str) -> String {
    match label {
        "" => return String::new(),
        "off" => return effort_gauge_empty(),
        "adaptive" => return styles::current().muted_style.render("auto"),
        _ => {}
    }
    if super::thinking::is_all_digits(label) {
        return styles::current().muted_style.render(TOKEN_GLYPH);
    }
    if let Some(level) = effort::parse(label) {
        return effort_gauge(level);
    }
    String::new()
}

/// Go's `ThinkingGaugeValue`: renders the shared "<marker> <description>"
/// thinking summary used by the sidebar focus card and the agent-details
/// dialog — the effort gauge (or compact marker) followed by the
/// human-readable description from [`super::thinking::thinking_description`].
/// Returns "" when the label carries no thinking configuration. The "off"
/// description is rendered faint to read as disabled.
pub fn thinking_gauge_value(label: &str) -> String {
    let desc = super::thinking::thinking_description(label);
    if desc.is_empty() {
        return String::new();
    }
    let mut word_style = styles::current().muted_style.clone();
    if label == "off" {
        word_style = word_style.faint(true);
    }
    let word = word_style.render(&desc);

    let marker = thinking_marker(label);
    if marker.is_empty() {
        return word;
    }
    format!("{marker} {word}")
}