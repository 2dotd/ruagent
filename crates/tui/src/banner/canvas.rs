//! Port of `docker-agent/pkg/tui/banner/canvas.go`:
//! braille dot canvas painted into blank/braille cells of a rendered frame.

use std::collections::HashMap;

use unicode_segmentation::UnicodeSegmentation;

use crate::ansi;
use crate::lipgloss::{self, Color, Rect};

use super::{Point, BRAILLE_BITS};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Ink {
    pub bits: u8,
    pub fg: Option<Color>,
    pub cover: bool,
}

/// Collects braille dots in terminal dot coordinates (2×4 per cell) and paints
/// them into blank cells of a rendered frame in a single pass.
pub struct Canvas {
    base: String,
    viewport: Rect,
    masks: Vec<Rect>,
    pub(crate) cells: HashMap<Point, Ink>,
}

impl Canvas {
    pub fn new(base: impl Into<String>, viewport: Rect, masks: Vec<Rect>) -> Self {
        Self {
            base: base.into(),
            viewport,
            masks,
            cells: HashMap::new(),
        }
    }

    /// Adds one braille dot; the first color painted into a cell wins.
    pub fn dot(&mut self, x: i32, y: i32, fg: Color) {
        self.add(x, y, fg, false);
    }

    /// Adds a dot resting on other dots: it joins braille already in the
    /// frame and its color wins the cell.
    pub fn cover(&mut self, x: i32, y: i32, fg: Color) {
        self.add(x, y, fg, true);
    }

    fn add(&mut self, x: i32, y: i32, fg: Color, cover: bool) {
        if x < 0 || y < 0 {
            return;
        }
        let at = Point::new(x / 2, y / 4);
        if !at.in_rect(self.viewport) || self.masks.iter().any(|m| at.in_rect(*m)) {
            return;
        }
        let cell = self.cells.entry(at).or_insert(Ink {
            bits: 0,
            fg: None,
            cover: false,
        });
        if cell.fg.is_none() || (cover && !cell.cover) {
            cell.fg = Some(fg);
        }
        cell.cover = cell.cover || cover;
        cell.bits |= BRAILLE_BITS[(x % 2) as usize][(y % 4) as usize];
    }

    /// Returns the frame with dots painted in.
    pub fn render(&self) -> String {
        if self.cells.is_empty() || self.viewport.empty() {
            return self.base.clone();
        }
        let w = self.viewport.dx().max(0) as usize;
        let h = self.viewport.dy().max(0) as usize;
        let base_lines: Vec<&str> = self.base.split('\n').collect();
        let mut out_lines = Vec::with_capacity(h);

        for row in 0..h {
            let line = base_lines.get(row).copied().unwrap_or("");
            out_lines.push(self.render_row(line, row as i32, w));
        }
        out_lines.join("\n")
    }

    fn render_row(&self, line: &str, row: i32, width: usize) -> String {
        let mut out = String::new();
        let mut active_sgr = String::new();
        let mut col = 0usize;
        let mut i = 0usize;
        let bytes = line.as_bytes();

        while i < bytes.len() && col < width {
            if bytes[i] == b'\x1b' {
                let seq = read_ansi_seq(line, i);
                if seq.ends_with('m') {
                    if seq == "\x1b[0m" || seq == "\x1b[m" {
                        active_sgr.clear();
                    } else {
                        active_sgr.push_str(seq);
                    }
                }
                out.push_str(seq);
                i += seq.len();
                continue;
            }

            let next_esc = line[i..].find('\x1b').map_or(line.len(), |off| i + off);
            let chunk = &line[i..next_esc];
            for g in chunk.graphemes(true) {
                if col >= width {
                    break;
                }
                let gw = ansi::grapheme_width(g);
                if gw == 1 {
                    let pt = Point::new(col as i32, row);
                    if let Some(ink) = self.cells.get(&pt) {
                        if let Some(painted) = paint_cell(g, ink) {
                            out.push_str(&painted);
                            if !active_sgr.is_empty() {
                                out.push_str(&active_sgr);
                            }
                            col += 1;
                            continue;
                        }
                    }
                }
                out.push_str(g);
                col += gw;
            }
            i = next_esc;
        }

        // Fill trailing columns up to viewport width if any dots sit past line end.
        let mut trailing_dots = false;
        for c in col..width {
            if self.cells.contains_key(&Point::new(c as i32, row)) {
                trailing_dots = true;
                break;
            }
        }
        if trailing_dots {
            for c in col..width {
                let pt = Point::new(c as i32, row);
                if let Some(ink) = self.cells.get(&pt) {
                    if let Some(painted) = paint_cell(" ", ink) {
                        out.push_str(&painted);
                        continue;
                    }
                }
                out.push(' ');
            }
        }

        if i < bytes.len() {
            out.push_str(&line[i..]);
        }
        out
    }
}

fn paint_cell(under: &str, ink: &Ink) -> Option<String> {
    let mut bits = ink.bits;
    if !under.is_empty() && under != " " {
        let glyph = braille_glyph(under)?;
        if !ink.cover {
            return None;
        }
        bits |= glyph;
    }
    let ch = char::from_u32(0x2800 + bits as u32).unwrap();
    let mut st = lipgloss::new_style();
    if let Some(fg) = ink.fg {
        st = st.foreground(fg);
    }
    let mut buf = [0u8; 4];
    Some(st.render(ch.encode_utf8(&mut buf)))
}

fn braille_glyph(s: &str) -> Option<u8> {
    let mut chars = s.chars();
    let ch = chars.next()?;
    if chars.next().is_some() || !('\u{2800}'..='\u{28ff}').contains(&ch) {
        return None;
    }
    Some((ch as u32 - 0x2800) as u8)
}

fn read_ansi_seq(s: &str, start: usize) -> &str {
    let bytes = s.as_bytes();
    if start + 1 >= bytes.len() {
        return &s[start..start + 1];
    }
    if bytes[start + 1] == b'[' {
        let mut end = start + 2;
        while end < bytes.len() {
            let b = bytes[end];
            end += 1;
            if (0x40..=0x7e).contains(&b) {
                break;
            }
        }
        return &s[start..end];
    }
    &s[start..start + 1]
}
