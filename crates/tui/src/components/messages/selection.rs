//! Port of `selection.go`: mouse text selection state and helpers.

use std::time::{Duration, Instant};

use crate::ansi;
use crate::styles;
use crate::tea::{self, Cmd};

use super::clipboard::box_drawing_char;
use super::lineutil::{line_graphemes, style_line_segment};
use super::Model;

#[derive(Debug, Clone, Default)]
pub(crate) struct SelectionState {
    pub active: bool,
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub mouse_button_down: bool,
    pub dragged: bool,
    pub mouse_y: i32,

    pub anchored: bool,
    pub anchor_start_line: usize,
    pub anchor_start_col: usize,
    pub anchor_end_line: usize,
    pub anchor_end_col: usize,

    pub last_click_time: Option<Instant>,
    pub last_click_line: usize,
    pub last_click_col: usize,
    pub click_count: usize,

    pub pending_copy_id: usize,
}

impl SelectionState {
    pub(crate) fn start(&mut self, line: usize, col: usize) {
        self.active = true;
        self.mouse_button_down = true;
        self.anchored = false;
        self.start_line = line;
        self.start_col = col;
        self.end_line = line;
        self.end_col = col;
    }

    pub(crate) fn update(&mut self, line: usize, col: usize) {
        if self.anchored {
            let before = line < self.anchor_start_line
                || (line == self.anchor_start_line && col < self.anchor_start_col);
            let after = line > self.anchor_end_line
                || (line == self.anchor_end_line && col > self.anchor_end_col);
            if before {
                self.start_line = self.anchor_end_line;
                self.start_col = self.anchor_end_col;
                self.end_line = line;
                self.end_col = col;
            } else if after {
                self.start_line = self.anchor_start_line;
                self.start_col = self.anchor_start_col;
                self.end_line = line;
                self.end_col = col;
            } else {
                self.start_line = self.anchor_start_line;
                self.start_col = self.anchor_start_col;
                self.end_line = self.anchor_end_line;
                self.end_col = self.anchor_end_col;
            }
            return;
        }
        self.end_line = line;
        self.end_col = col;
    }

    pub(crate) fn anchor_to(&mut self) {
        self.anchored = true;
        self.anchor_start_line = self.start_line;
        self.anchor_start_col = self.start_col;
        self.anchor_end_line = self.end_line;
        self.anchor_end_col = self.end_col;
    }

    pub(crate) fn end(&mut self) {
        self.mouse_button_down = false;
    }

    pub(crate) fn clear(&mut self) {
        self.active = false;
        self.mouse_button_down = false;
        self.anchored = false;
        self.start_line = 0;
        self.start_col = 0;
        self.end_line = 0;
        self.end_col = 0;
        self.mouse_y = 0;
    }

    pub(crate) fn has_range(&self) -> bool {
        self.active && (self.start_line != self.end_line || self.start_col != self.end_col)
    }

    pub(crate) fn reset_click_tracking(&mut self) {
        self.last_click_time = None;
        self.click_count = 0;
    }

    pub(crate) fn normalized(&self) -> (usize, usize, usize, usize) {
        let (mut start_line, mut start_col) = (self.start_line, self.start_col);
        let (mut end_line, mut end_col) = (self.end_line, self.end_col);
        if start_line > end_line || (start_line == end_line && start_col > end_col) {
            std::mem::swap(&mut start_line, &mut end_line);
            std::mem::swap(&mut start_col, &mut end_col);
        }
        (start_line, start_col, end_line, end_col)
    }

    pub(crate) fn detect_click_type(&mut self, line: usize, col: usize) -> usize {
        self.dragged = false;
        let now = Instant::now();
        let col_diff = col as isize - self.last_click_col as isize;
        let is_consecutive = self.last_click_time.is_some_and(|t| {
            now.duration_since(t) < styles::DOUBLE_CLICK_THRESHOLD
                && line == self.last_click_line
                && (-1..=1).contains(&col_diff)
        });
        if is_consecutive {
            self.click_count += 1;
            if self.click_count > 3 {
                self.click_count = 1;
            }
        } else {
            self.click_count = 1;
        }
        self.last_click_time = Some(now);
        self.last_click_line = line;
        self.last_click_col = col;
        self.click_count
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoScrollTickMsg {
    pub direction: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebouncedCopyMsg {
    pub click_id: usize,
}

impl Model {
    pub(crate) fn auto_scroll(&mut self) -> Cmd {
        const SCROLL_THRESHOLD: i32 = 2;
        let mut direction = 0;
        let mut scroll_cmd = Cmd::none();

        let mut viewport_y = (self.selection.mouse_y - 2).max(0);
        if self.work.enabled {
            viewport_y =
                (self.selection.mouse_y - self.y_pos - self.sticky_work_inset() as i32).max(0);
        }

        if viewport_y < SCROLL_THRESHOLD && self.scroll_offset > 0 {
            direction = -1;
            self.scroll_up();
            self.selection.end_line = self.selection.end_line.saturating_sub(1);
        } else if viewport_y >= self.body_height() as i32 - SCROLL_THRESHOLD {
            let max_scroll_offset = self.total_scrollable_height().saturating_sub(self.height);
            if self.scroll_offset < max_scroll_offset {
                direction = 1;
                scroll_cmd = self.scroll_down();
                self.selection.end_line += 1;
            }
        }

        if direction == 0 {
            return Cmd::none();
        }
        tea::batch(vec![
            scroll_cmd,
            tea::tick(Duration::from_millis(20), move |_| {
                tea::msg(AutoScrollTickMsg { direction })
            }),
        ])
    }

    pub(crate) fn select_word_at(&mut self, line: isize, col: usize) -> bool {
        self.update_scroll_state();
        if line < 0 || line as usize >= self.total_height {
            return false;
        }
        let line = line as usize;
        let clusters = line_graphemes(&ansi::strip(&self.rendered_line(line as isize)));
        if clusters.is_empty() {
            return false;
        }
        let mut idx = 0;
        while idx < clusters.len() - 1 && col >= clusters[idx].end_col {
            idx += 1;
        }
        let r = clusters[idx].text.chars().next().unwrap_or('\0');
        if box_drawing_char(r) {
            return false;
        }
        let on_word = is_word_char(r);
        let on_space = r.is_whitespace();
        let same_class = |cluster: &super::lineutil::LineGrapheme| {
            let r = cluster.text.chars().next().unwrap_or('\0');
            !box_drawing_char(r) && is_word_char(r) == on_word && r.is_whitespace() == on_space
        };
        let mut start_idx = idx;
        let mut end_idx = idx;
        while start_idx > 0 && same_class(&clusters[start_idx - 1]) {
            start_idx -= 1;
        }
        while end_idx < clusters.len() - 1 && same_class(&clusters[end_idx + 1]) {
            end_idx += 1;
        }
        let start_col = clusters[start_idx].start_col;
        let end_col = clusters[end_idx].end_col;

        self.selection.active = true;
        self.selection.anchored = false;
        self.selection.start_line = line;
        self.selection.start_col = start_col;
        self.selection.end_line = line;
        self.selection.end_col = end_col;
        self.selection.mouse_button_down = false;
        true
    }

    pub(crate) fn select_line_at(&mut self, line: isize) -> bool {
        self.update_scroll_state();
        if line < 0 || line as usize >= self.total_height {
            return false;
        }
        let line = line as usize;
        let original_line = self.rendered_line(line as isize);
        let plain_line = ansi::strip(&original_line);
        if plain_line.trim().is_empty() {
            return false;
        }
        let start_col = ansi::string_width(&plain_line)
            - ansi::string_width(plain_line.trim_start_matches([' ', '\t']));
        let end_col = ansi::string_width(plain_line.trim_end_matches([' ', '\t']));
        self.selection.active = true;
        self.selection.anchored = false;
        self.selection.start_line = line;
        self.selection.start_col = start_col;
        self.selection.end_line = line;
        self.selection.end_col = end_col;
        self.selection.mouse_button_down = false;
        true
    }

    pub(crate) fn apply_selection_highlight(
        &self,
        lines: &[String],
        viewport_start_line: usize,
    ) -> Vec<String> {
        let (start_line, start_col, end_line, end_col) = self.selection.normalized();
        let mut highlighted = vec![String::new(); lines.len()];
        for (i, line) in lines.iter().enumerate() {
            let absolute_line = viewport_start_line + i;
            if absolute_line < start_line || absolute_line > end_line {
                highlighted[i] = line.clone();
                continue;
            }
            let plain_line = ansi::strip(line);
            let text_start = ansi::string_width(&plain_line)
                - ansi::string_width(plain_line.trim_start_matches([' ', '\t']));
            let text_end = ansi::string_width(plain_line.trim_end_matches([' ', '\t']));
            highlighted[i] = if start_line == end_line && absolute_line == start_line {
                self.highlight_line(line, start_col, text_end.min(end_col))
            } else if absolute_line == start_line {
                self.highlight_line(line, start_col, text_end)
            } else if absolute_line == end_line {
                self.highlight_line(line, text_start, text_end.min(end_col))
            } else {
                self.highlight_line(line, text_start, text_end)
            };
        }
        highlighted
    }

    pub(crate) fn highlight_line(&self, line: &str, start_col: usize, end_col: usize) -> String {
        style_line_segment(line, start_col, end_col, &styles::current().selection_style)
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection.clear();
    }
}

pub(crate) fn is_word_char(r: char) -> bool {
    r.is_alphabetic() || r.is_numeric() || is_mark(r) || r == '_'
}

fn is_mark(r: char) -> bool {
    matches!(r as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}
