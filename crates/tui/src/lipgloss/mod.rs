//! Subset of `charm.land/lipgloss/v2` (v2.1.1) needed by the ported styles
//! and renderers. `Style::render` follows lipgloss' `Style.Render` step by
//! step so SGR output is byte-identical for the supported properties:
//! text attributes, colors, padding, margins, borders (without gradient
//! blends), width/height, alignment, inline and max width/height.
//!
//! Not covered: transforms, hyperlinks, border gradients, custom padding or
//! margin characters, tab width overrides and `lipgloss.Wrap`'s pen tracking
//! across ANSI styles that span wrapped lines (see docs/port/tui.md).

mod color;
mod style;
mod wrap;

pub use color::{ansi_to_rgb, color, Color};
pub use style::{Border, Position, Style};
pub use wrap::wrap;

/// `lipgloss.NewStyle`.
pub fn new_style() -> Style {
    Style::default()
}

/// `lipgloss.NormalBorder`.
pub fn normal_border() -> Border {
    Border::new("─", "─", "│", "│", "┌", "┐", "└", "┘")
}

/// `lipgloss.RoundedBorder`.
pub fn rounded_border() -> Border {
    Border::new("─", "─", "│", "│", "╭", "╮", "╰", "╯")
}

/// `lipgloss.ThickBorder`.
pub fn thick_border() -> Border {
    Border::new("━", "━", "┃", "┃", "┏", "┓", "┗", "┛")
}

/// `lipgloss.DoubleBorder`.
pub fn double_border() -> Border {
    Border::new("═", "═", "║", "║", "╔", "╗", "╚", "╝")
}

/// `lipgloss.HiddenBorder`.
pub fn hidden_border() -> Border {
    Border::new(" ", " ", " ", " ", " ", " ", " ", " ")
}

#[cfg(test)]
mod tests;
