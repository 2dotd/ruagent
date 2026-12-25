//! Port of `pkg/leantui/ui/style.go`: the shared lipgloss style helpers.
//!
//! The helpers are evaluated lazily (on each call) so they always reflect
//! the theme that [`ruagent_tui::styles::apply_theme`] installed before the
//! TUI started.
//!
//! Deviation: Go takes `width int` and clamps negatives to 1; here the
//! parameter is `usize` (negatives are unrepresentable) with the same
//! clamp, so callers passing 0 behave identically.

use ruagent_tui::lipgloss::{new_style, Style};
use ruagent_tui::styles;

pub fn st_accent() -> Style {
    new_style().foreground(styles::current().accent)
}

pub fn st_muted() -> Style {
    new_style().foreground(styles::current().text_muted_gray)
}

pub fn st_secondary() -> Style {
    new_style().foreground(styles::current().text_secondary)
}

pub fn st_primary() -> Style {
    new_style().foreground(styles::current().text_primary)
}

pub fn st_bold() -> Style {
    new_style()
        .foreground(styles::current().text_primary)
        .bold(true)
}

pub fn st_error() -> Style {
    new_style().foreground(styles::current().error)
}

pub fn st_warning() -> Style {
    new_style().foreground(styles::current().warning)
}

pub fn st_success() -> Style {
    new_style().foreground(styles::current().success)
}

pub fn st_placeholder() -> Style {
    new_style().foreground(styles::current().text_muted)
}

pub fn st_reasoning() -> Style {
    new_style()
        .foreground(styles::current().text_muted_gray)
        .italic(true)
}

/// `StUserBox`: the rounded input-box frame, width including padding.
pub fn st_user_box(width: usize) -> Style {
    let width = width.max(1);
    let horizontal_padding = if width < 3 { 0 } else { 1 };
    new_style()
        .foreground(styles::current().agent_badge_fg)
        .background(styles::current().moby_blue)
        .padding(&[1, horizontal_padding])
        .width(width)
}

/// `StToolBox`: the tool-preview frame, width including padding.
pub fn st_tool_box(width: usize) -> Style {
    let width = width.max(1);
    let horizontal_padding = if width < 4 { 0 } else { 1 };
    new_style()
        .foreground(styles::current().text_muted_gray)
        .background(styles::current().background_alt)
        .padding(&[1, horizontal_padding])
        .width(width)
}

pub const PROMPT_TEXT: &str = "❯ ";
pub const PROMPT_WIDTH: usize = 2;
pub const CONTINUATION: &str = "  ";
