//! Port of `docker-agent/pkg/tui/components/scrollbar/scrollbar.go`:
//! single-column vertical scrollbar with mouse click/drag and memoized rendering.

#[cfg(test)]
mod tests;

use crate::styles;
use crate::tea::{Cmd, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg};

/// Intrinsic width of the scrollbar component in terminal columns.
pub const WIDTH: usize = 1;

#[derive(Debug, Clone, Default)]
struct ViewCache {
    height: usize,
    thumb_top: usize,
    thumb_height: usize,
    track_cell: String,
    thumb_cell: String,
    lines: Option<Vec<String>>,
    result: String,
}

#[derive(Debug, Clone)]
pub struct Model {
    total_height: usize,
    view_height: usize,
    scroll_offset: usize,

    width: usize,
    height: usize,

    x_pos: i32,
    y_pos: i32,

    dragging: bool,
    drag_start_y: i32,
    drag_start_offset: usize,

    track_char: &'static str,
    thumb_char: &'static str,

    cache: ViewCache,
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

impl Model {
    pub fn new() -> Self {
        Self {
            total_height: 0,
            view_height: 0,
            scroll_offset: 0,
            width: WIDTH,
            height: 0,
            x_pos: 0,
            y_pos: 0,
            dragging: false,
            drag_start_y: 0,
            drag_start_offset: 0,
            track_char: "│",
            thumb_char: "│",
            cache: ViewCache::default(),
        }
    }

    pub fn set_dimensions(&mut self, view_height: usize, total_height: usize) {
        self.view_height = view_height;
        self.height = view_height;
        self.total_height = total_height;
        self.scroll_offset = self.scroll_offset.min(self.max_scroll_offset());
    }

    pub fn set_scroll_offset(&mut self, offset: usize) {
        self.scroll_offset = offset.min(self.max_scroll_offset());
    }

    pub fn set_position(&mut self, x: i32, y: i32) {
        self.x_pos = x;
        self.y_pos = y;
    }

    pub fn update(&mut self, msg: &Msg) -> Cmd {
        if let Some(m) = msg.downcast_ref::<MouseClickMsg>() {
            if m.0.button == MouseButton::Left && self.is_mouse_on_scrollbar(m.0.x, m.0.y) {
                return self.handle_click(m.0.y);
            }
            return Cmd::none();
        }
        if let Some(m) = msg.downcast_ref::<MouseMotionMsg>() {
            if self.dragging {
                self.update_scroll_from_drag(m.0.y - self.drag_start_y);
            }
            return Cmd::none();
        }
        if let Some(m) = msg.downcast_ref::<MouseReleaseMsg>() {
            if matches!(m.0.button, MouseButton::Left | MouseButton::None) {
                self.dragging = false;
            }
            return Cmd::none();
        }
        Cmd::none()
    }

    fn handle_click(&mut self, y: i32) -> Cmd {
        let (thumb_top, thumb_height) = self.calculate_thumb_position();
        let relative_y = y - self.y_pos;
        if relative_y >= thumb_top as i32 && relative_y < (thumb_top + thumb_height) as i32 {
            self.dragging = true;
            self.drag_start_y = y;
            self.drag_start_offset = self.scroll_offset;
            Cmd::none()
        } else if relative_y < thumb_top as i32 {
            self.page_up()
        } else {
            self.page_down()
        }
    }

    pub fn view(&mut self) -> String {
        if self.view_lines().is_none() {
            return String::new();
        }
        self.cache.result.clone()
    }

    /// Returns the rendered scrollbar as one string per track line, or `None`
    /// when no scrollbar is needed.
    pub fn view_lines(&mut self) -> Option<&[String]> {
        if self.height == 0 || self.total_height <= self.view_height {
            return None;
        }

        let (thumb_top, thumb_height) = self.calculate_thumb_position();
        let st = styles::current();
        let thumb_style = if self.dragging {
            &st.thumb_active_style
        } else {
            &st.thumb_style
        };
        let track_cell = st.track_style.render(&self.track_char.repeat(self.width));
        let thumb_cell = thumb_style.render(&self.thumb_char.repeat(self.width));

        let cache_hit = self.cache.lines.is_some()
            && self.cache.height == self.height
            && self.cache.thumb_top == thumb_top
            && self.cache.thumb_height == thumb_height
            && self.cache.track_cell == track_cell
            && self.cache.thumb_cell == thumb_cell;
        if !cache_hit {
            let mut lines = Vec::with_capacity(self.height);
            for i in 0..self.height {
                if i >= thumb_top && i < thumb_top + thumb_height {
                    lines.push(thumb_cell.clone());
                } else {
                    lines.push(track_cell.clone());
                }
            }
            let result = lines.join("\n");
            self.cache = ViewCache {
                height: self.height,
                thumb_top,
                thumb_height,
                track_cell,
                thumb_cell,
                lines: Some(lines),
                result,
            };
        }

        self.cache.lines.as_deref()
    }

    pub(crate) fn calculate_thumb_position(&self) -> (usize, usize) {
        if self.total_height <= self.view_height || self.height == 0 {
            return (0, 0);
        }

        let thumb_height = ((self.view_height * self.height) / self.total_height).max(1);
        let max_scroll = self.max_scroll_offset();
        if max_scroll == 0 {
            return (0, thumb_height);
        }

        let scrollable_track_height = self.height.saturating_sub(thumb_height);
        let thumb_top = (self.scroll_offset * scrollable_track_height) / max_scroll;
        (thumb_top, thumb_height)
    }

    fn is_mouse_on_scrollbar(&self, x: i32, y: i32) -> bool {
        x >= self.x_pos
            && x < self.x_pos + self.width as i32
            && y >= self.y_pos
            && y < self.y_pos + self.height as i32
    }

    fn update_scroll_from_drag(&mut self, delta_y: i32) {
        if self.height == 0 {
            return;
        }
        let (_, thumb_height) = self.calculate_thumb_position();
        let scrollable_track_height = self.height.saturating_sub(thumb_height);
        if scrollable_track_height == 0 {
            return;
        }

        let max_scroll = self.max_scroll_offset() as i32;
        let delta_scroll = (delta_y * max_scroll) / scrollable_track_height as i32;
        let new_offset = (self.drag_start_offset as i32 + delta_scroll).clamp(0, max_scroll);
        self.scroll_offset = new_offset as usize;
    }

    fn max_scroll_offset(&self) -> usize {
        self.total_height.saturating_sub(self.view_height)
    }

    pub fn scroll_up(&mut self) -> Cmd {
        self.scroll_offset = self.scroll_offset.saturating_sub(1);
        Cmd::none()
    }

    pub fn scroll_down(&mut self) -> Cmd {
        self.scroll_offset = (self.scroll_offset + 1).min(self.max_scroll_offset());
        Cmd::none()
    }

    pub fn page_up(&mut self) -> Cmd {
        self.scroll_offset = self.scroll_offset.saturating_sub(self.view_height);
        Cmd::none()
    }

    pub fn page_down(&mut self) -> Cmd {
        self.scroll_offset = (self.scroll_offset + self.view_height).min(self.max_scroll_offset());
        Cmd::none()
    }

    pub fn get_scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }
}
