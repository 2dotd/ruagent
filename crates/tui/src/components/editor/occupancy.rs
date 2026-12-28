//! Port of `docker-agent/pkg/tui/components/editor/occupancy.go`.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::ansi;
use crate::lipgloss::Rect;
use crate::styles;

use super::EditorModel;

/// Appends the visible input glyph cells in screen coordinates (`TextOccupancy`).
pub trait TextOccupancy {
    fn append_occupied_text_cells(&mut self, dst: &mut Vec<Rect>, origin_x: i32, origin_y: i32);
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct TextOccupancyKey {
    value: String,
    width: usize,
    height: usize,
    offset: usize,
    row: usize,
    column: usize,
    gutter: usize,
    theme_gen: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TextOccupancyCache {
    key: TextOccupancyKey,
    cells: Vec<Rect>,
    valid: bool,
}

impl TextOccupancy for EditorModel {
    fn append_occupied_text_cells(&mut self, dst: &mut Vec<Rect>, origin_x: i32, origin_y: i32) {
        let mut row_offset = 0i32;
        let cells: Vec<Rect> = if self.history_search.active {
            self.occupancy = TextOccupancyCache::default();
            if !self.search_input.focused() || self.search_input.value().is_empty() {
                return;
            }
            let ta_view = self.textarea.view();
            row_offset = ta_view.lines().count().max(1) as i32;
            let view = self.search_input.view();
            let gutter = ansi::string_width(&self.search_input.prompt);
            let width = ansi::string_width(&view).saturating_sub(gutter);
            occupied_cells_from_view(&view, gutter, width)
        } else {
            self.occupied_text_cells().to_vec()
        };
        if cells.is_empty() {
            return;
        }
        let (tx, ty) = self.textarea_origin();
        let ox = origin_x + tx;
        let oy = origin_y + ty + row_offset;
        dst.reserve(cells.len());
        for cell in cells {
            dst.push(Rect::new(
                cell.min_x + ox,
                cell.min_y + oy,
                cell.max_x + ox,
                cell.max_y + oy,
            ));
        }
    }
}

impl EditorModel {
    pub(crate) fn textarea_origin(&self) -> (i32, i32) {
        let frame = self.frame();
        (
            (frame.get_margin_left() + frame.get_border_left_size() + frame.get_padding()[3]) as i32,
            (frame.get_margin()[0] + frame.get_border_top_size() + frame.get_padding()[0]) as i32,
        )
    }

    pub(crate) fn occupied_text_cells(&mut self) -> &[Rect] {
        if !self.textarea.focused() {
            self.occupancy = TextOccupancyCache::default();
            return &[];
        }
        let value = self.textarea.value();
        if value.is_empty() {
            self.occupancy = TextOccupancyCache::default();
            return &[];
        }
        let key = TextOccupancyKey {
            value,
            width: self.textarea.width(),
            height: self.textarea.height(),
            offset: self.textarea.scroll_y_offset(),
            row: self.textarea.line(),
            column: self.textarea.column(),
            gutter: self.textarea_gutter_width(),
            theme_gen: styles::theme_generation(),
        };
        if self.occupancy.valid && self.occupancy.key == key {
            return &self.occupancy.cells;
        }
        let view = self.textarea.view();
        let cells = occupied_cells_from_view(&view, key.gutter, key.width);
        self.occupancy = TextOccupancyCache {
            key,
            cells,
            valid: true,
        };
        &self.occupancy.cells
    }

    fn textarea_gutter_width(&self) -> usize {
        if self.textarea.prompt.is_empty() && !self.textarea.show_line_numbers {
            return 0;
        }
        let mut gutter = ansi::string_width(&ansi::strip(&self.textarea.prompt));
        if self.textarea.show_line_numbers {
            gutter += self.textarea.max_height.to_string().len() + 2;
        }
        gutter
    }
}

pub(crate) fn occupied_cells_from_view(view: &str, gutter: usize, width: usize) -> Vec<Rect> {
    let mut cells: Vec<Rect> = Vec::new();
    let limit = gutter + width;
    let stripped = ansi::strip(view);
    for (y, row) in stripped.split('\n').enumerate() {
        let mut x = 0usize;
        for cluster in row.graphemes(true) {
            let w = cluster.width();
            let start = x;
            x += w;
            if w == 0 || start < gutter || start >= limit || cluster.trim().is_empty() {
                continue;
            }
            let end = x.min(limit);
            let y_i = y as i32;
            let start_i = start as i32;
            let end_i = end as i32;
            if let Some(last) = cells.last_mut() {
                if last.min_y == y_i && last.max_x == start_i {
                    last.max_x = end_i;
                    continue;
                }
            }
            cells.push(Rect::new(start_i, y_i, end_i, y_i + 1));
        }
    }
    cells
}
