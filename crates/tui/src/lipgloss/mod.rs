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

/// `lipgloss.Size`: `(width(s), height(s))`.
pub fn size(s: &str) -> (usize, usize) {
    (width(s), height(s))
}

/// Axis-aligned integer rectangle matching Go's `image.Rectangle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub min_x: i32,
    pub min_y: i32,
    pub max_x: i32,
    pub max_y: i32,
}

impl Rect {
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self {
            min_x: x0.min(x1),
            min_y: y0.min(y1),
            max_x: x0.max(x1),
            max_y: y0.max(y1),
        }
    }

    pub fn dx(&self) -> i32 {
        self.max_x - self.min_x
    }

    pub fn dy(&self) -> i32 {
        self.max_y - self.min_y
    }

    pub fn empty(&self) -> bool {
        self.min_x >= self.max_x || self.min_y >= self.max_y
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.min_x <= x && x < self.max_x && self.min_y <= y && y < self.max_y
    }

    pub fn overlaps(&self, other: Self) -> bool {
        !self.empty()
            && !other.empty()
            && self.min_x < other.max_x
            && other.min_x < self.max_x
            && self.min_y < other.max_y
            && other.min_y < self.max_y
    }

    pub fn intersect(&self, other: Self) -> Self {
        let r = Self {
            min_x: self.min_x.max(other.min_x),
            min_y: self.min_y.max(other.min_y),
            max_x: self.max_x.min(other.max_x),
            max_y: self.max_y.min(other.max_y),
        };
        if r.empty() {
            Self::default()
        } else {
            r
        }
    }
}

/// `lipgloss.Compositor`: layer bounds plus a line-splicing `Render`.
#[derive(Debug, Clone, Default)]
pub struct Compositor {
    bounds: Rect,
    layers: Vec<Layer>,
}

impl Compositor {
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// `Compositor.Render`: paints layers in order, each covering its full
    /// `width × height` cell box (spaces included) over what is beneath.
    /// DEVIATION: Go composites through an ultraviolet cell buffer; this
    /// splices ANSI lines with `ansi::cut`, resetting SGR at each seam.
    pub fn render(&self) -> String {
        let mut canvas: Vec<String> = Vec::new();
        for l in &self.layers {
            let (w, _) = size(&l.content);
            if w == 0 || l.x + (w as i32) <= 0 {
                continue;
            }
            for (i, line) in l.content.split('\n').enumerate() {
                let row = l.y + i as i32;
                if row < 0 {
                    continue;
                }
                let row = row as usize;
                if canvas.len() <= row {
                    canvas.resize(row + 1, String::new());
                }
                canvas[row] = splice_line(&canvas[row], line, l.x, w);
            }
        }
        canvas.join("\n")
    }
}

/// Overwrites `width` cells of `base` starting at column `x` with `line`
/// (right-padded to `width`).
fn splice_line(base: &str, line: &str, x: i32, width: usize) -> String {
    let (line, x, width) = if x < 0 {
        let skip = x.unsigned_abs() as usize;
        (
            crate::ansi::truncate_left(line, skip, ""),
            0,
            width.saturating_sub(skip),
        )
    } else {
        (line.to_string(), x as usize, width)
    };
    let base_w = crate::ansi::string_width(base);
    let mut out = String::new();
    if x > 0 {
        let left = crate::ansi::truncate(base, x, "");
        let left_w = crate::ansi::string_width(&left);
        out.push_str(&left);
        out.push_str("\x1b[m");
        out.push_str(&" ".repeat(x - left_w));
    }
    let line_w = crate::ansi::string_width(&line);
    out.push_str(&line);
    out.push_str("\x1b[m");
    out.push_str(&" ".repeat(width.saturating_sub(line_w)));
    let end = x + width.max(line_w);
    if base_w > end {
        out.push_str(&crate::ansi::cut(base, end, base_w));
    }
    out
}

/// `lipgloss.NewCompositor`.
pub fn new_compositor(layers: &[Layer]) -> Compositor {
    let mut bounds: Option<Rect> = None;
    for l in layers {
        let (w, h) = size(&l.content);
        let r = Rect::new(l.x, l.y, l.x + w as i32, l.y + h as i32);
        if r.empty() {
            continue;
        }
        bounds = Some(match bounds {
            None => r,
            Some(b) => Rect {
                min_x: b.min_x.min(r.min_x),
                min_y: b.min_y.min(r.min_y),
                max_x: b.max_x.max(r.max_x),
                max_y: b.max_y.max(r.max_y),
            },
        });
    }
    Compositor {
        bounds: bounds.unwrap_or_default(),
        layers: layers.to_vec(),
    }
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
    pub id: String,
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

    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
}

/// `lipgloss.NewLayer`.
pub fn new_layer(content: impl Into<String>) -> Layer {
    Layer {
        content: content.into(),
        x: 0,
        y: 0,
        id: String::new(),
    }
}

/// `lipgloss.PlaceHorizontal`: places `s` horizontally within `width` cells,
/// filling remaining space with `ws_char` styled by `ws_style` (if provided).
pub fn place_horizontal(
    width: usize,
    pos: Position,
    s: &str,
    ws_char: &str,
    ws_style: Option<&Style>,
) -> String {
    let ws_unit = if ws_char.is_empty() { " " } else { ws_char };
    let unit_w = crate::ansi::string_width(ws_unit).max(1);
    let render_ws = |cells: usize| -> String {
        if cells == 0 {
            return String::new();
        }
        let reps = cells.div_ceil(unit_w);
        let raw = crate::ansi::truncate(&ws_unit.repeat(reps), cells, "");
        match ws_style {
            Some(st) => st.render(&raw),
            None => raw,
        }
    };

    s.split('\n')
        .map(|line| {
            let lw = crate::ansi::string_width(line);
            if lw >= width {
                return line.to_string();
            }
            let gap = width - lw;
            match pos {
                Position::Left => format!("{line}{}", render_ws(gap)),
                Position::Center => {
                    let left = gap / 2;
                    let right = gap - left;
                    format!("{}{line}{}", render_ws(left), render_ws(right))
                }
                Position::Right => format!("{}{line}", render_ws(gap)),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests;
