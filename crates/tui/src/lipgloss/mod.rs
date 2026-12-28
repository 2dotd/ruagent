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

/// `lipgloss.Width`: the cell width of the string — the maximum per-line
/// `ansi.StringWidth` over `\n`-split lines (ANSI sequences are ignored and
/// wide glyphs measure 2 cells).
pub fn width(s: &str) -> usize {
    s.split('\n')
        .map(crate::ansi::string_width)
        .max()
        .unwrap_or(0)
}

/// `lipgloss.Height`: the line count of the string (`\n`-split).
pub fn height(s: &str) -> usize {
    s.split('\n').count()
}

/// `lipgloss.JoinHorizontal`: joins multi-line blocks side by side, aligning
/// shorter blocks vertically according to `pos` (`TOP`, `Center`, `BOTTOM`).
pub fn join_horizontal(pos: Position, strs: &[&str]) -> String {
    if strs.is_empty() {
        return String::new();
    }
    struct Block<'a> {
        lines: Vec<&'a str>,
        max_w: usize,
    }
    let blocks: Vec<Block<'_>> = strs
        .iter()
        .map(|s| {
            let lines: Vec<&str> = s.split('\n').collect();
            let max_w = lines
                .iter()
                .map(|l| crate::ansi::string_width(l))
                .max()
                .unwrap_or(0);
            Block { lines, max_w }
        })
        .collect();
    let max_h = blocks.iter().map(|b| b.lines.len()).max().unwrap_or(0);

    let mut padded_blocks: Vec<Vec<String>> = Vec::with_capacity(blocks.len());
    for b in blocks {
        let extra = max_h.saturating_sub(b.lines.len());
        let top_pad = match pos {
            Position::Left => 0, // Position::TOP
            Position::Center => extra / 2,
            Position::Right => extra, // Position::BOTTOM
        };
        let blank = " ".repeat(b.max_w);
        let mut col = Vec::with_capacity(max_h);
        for _ in 0..top_pad {
            col.push(blank.clone());
        }
        for line in b.lines {
            let pad = b.max_w.saturating_sub(crate::ansi::string_width(line));
            if pad == 0 {
                col.push(line.to_string());
            } else {
                col.push(format!("{line}{}", " ".repeat(pad)));
            }
        }
        while col.len() < max_h {
            col.push(blank.clone());
        }
        padded_blocks.push(col);
    }

    let mut out = Vec::with_capacity(max_h);
    for row in 0..max_h {
        let mut line = String::new();
        for col in &padded_blocks {
            line.push_str(&col[row]);
        }
        out.push(line);
    }
    out.join("\n")
}

/// `lipgloss.JoinVertical`: stacks multi-line blocks vertically, aligning
/// lines horizontally according to `pos` (`Left`, `Center`, `Right`).
pub fn join_vertical(pos: Position, strs: &[&str]) -> String {
    if strs.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = strs.iter().flat_map(|s| s.split('\n')).collect();
    let max_w = lines
        .iter()
        .map(|l| crate::ansi::string_width(l))
        .max()
        .unwrap_or(0);

    lines
        .into_iter()
        .map(|line| {
            let extra = max_w.saturating_sub(crate::ansi::string_width(line));
            if extra == 0 {
                return line.to_string();
            }
            match pos {
                Position::Left => format!("{line}{}", " ".repeat(extra)),
                Position::Center => {
                    let left = extra / 2;
                    let right = extra - left;
                    format!("{}{line}{}", " ".repeat(left), " ".repeat(right))
                }
                Position::Right => format!("{}{line}", " ".repeat(extra)),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `lipgloss.Layer`: positioned overlay layer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layer {
    pub content: String,
    pub x: i32,
    pub y: i32,
}

impl Layer {
    pub fn x(mut self, x: i32) -> Self {
        self.x = x;
        self
    }

    pub fn y(mut self, y: i32) -> Self {
        self.y = y;
        self
    }
}

/// `lipgloss.NewLayer`.
pub fn new_layer(content: impl Into<String>) -> Layer {
    Layer {
        content: content.into(),
        x: 0,
        y: 0,
    }
}

#[cfg(test)]
mod tests;
