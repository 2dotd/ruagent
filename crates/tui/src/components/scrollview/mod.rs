//! Port of `docker-agent/pkg/tui/components/scrollview/scrollview.go`:
//! composable scrollable view pairing content with a fixed-position scrollbar.

mod fade;
#[cfg(test)]
mod tests;
mod visibility;

use std::sync::atomic::Ordering;

use crate::ansi;
use crate::bubbles::key::{self, Binding};
use crate::components::scrollbar;
use crate::messages::WheelCoalescedMsg;
use crate::tea::{
    self, Cmd, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg,
    MouseWheelMsg, Msg,
};

pub use fade::set_edge_fade_enabled;
use fade::{EdgeFade, EDGE_FADE_DISABLED};
use visibility::ScrollbarVisibility;

/// Key bindings that trigger scroll actions.
#[derive(Debug, Clone)]
pub struct ScrollKeyMap {
    pub up: Binding,
    pub down: Binding,
    pub page_up: Binding,
    pub page_down: Binding,
    pub top: Binding,
    pub bottom: Binding,
}

pub fn default_scroll_key_map() -> ScrollKeyMap {
    ScrollKeyMap {
        up: Binding::new(),
        down: Binding::new(),
        page_up: Binding::new().with_keys(&["pgup"]),
        page_down: Binding::new().with_keys(&["pgdown"]),
        top: Binding::new().with_keys(&["home"]),
        bottom: Binding::new().with_keys(&["end"]),
    }
}

pub fn read_only_scroll_key_map() -> ScrollKeyMap {
    ScrollKeyMap {
        up: Binding::new().with_keys(&["up", "k"]),
        down: Binding::new().with_keys(&["down", "j"]),
        page_up: Binding::new().with_keys(&["pgup"]),
        page_down: Binding::new().with_keys(&["pgdown"]),
        top: Binding::new().with_keys(&["home"]),
        bottom: Binding::new().with_keys(&["end"]),
    }
}

/// Composable scrollable view that owns a scrollbar and ensures fixed-width rendering.
pub struct Model {
    pub(crate) sb: scrollbar::Model,
    pub(crate) x_pos: i32,
    pub(crate) y_pos: i32,
    pub(crate) width: usize,
    pub(crate) height: usize,

    pub(crate) visibility: ScrollbarVisibility,

    pub(crate) gap_width: usize,
    pub(crate) reserve_scrollbar_space: bool,
    pub(crate) wheel_step: isize,
    pub(crate) key_map: Option<ScrollKeyMap>,

    pub(crate) lines: Vec<String>,
    pub(crate) content_height: usize,
    pub(crate) total_height: usize,
    pub(crate) fade: Option<EdgeFade>,

    line_widths: Option<Vec<Option<usize>>>,
    pub(crate) scroll_offset: usize,
    pinned_top: String,
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

impl Model {
    pub fn new() -> Self {
        Self {
            sb: scrollbar::Model::new(),
            x_pos: 0,
            y_pos: 0,
            width: 0,
            height: 0,
            visibility: ScrollbarVisibility::default(),
            gap_width: 1,
            reserve_scrollbar_space: false,
            wheel_step: 2,
            key_map: Some(default_scroll_key_map()),
            lines: Vec::new(),
            content_height: 0,
            total_height: 0,
            fade: None,
            line_widths: None,
            scroll_offset: 0,
            pinned_top: String::new(),
        }
    }

    pub fn with_reserve_scrollbar_space(mut self, v: bool) -> Self {
        self.reserve_scrollbar_space = v;
        self
    }

    pub fn with_wheel_step(mut self, n: isize) -> Self {
        self.wheel_step = n;
        self
    }

    pub fn with_key_map(mut self, km: Option<ScrollKeyMap>) -> Self {
        self.key_map = km;
        self
    }

    pub fn set_size(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        self.update_scrollbar_position();
        self.reconcile_scrollbar_visibility();
    }

    pub fn set_position(&mut self, x: i32, y: i32) {
        self.x_pos = x;
        self.y_pos = y;
        self.update_scrollbar_position();
        self.reconcile_scrollbar_visibility();
    }

    pub fn set_content(&mut self, lines: Vec<String>, total_height: usize) {
        self.set_content_with_trailing_slack(lines, total_height, 0);
    }

    pub fn set_content_with_trailing_slack(
        &mut self,
        lines: Vec<String>,
        content_height: usize,
        trailing_slack: usize,
    ) {
        self.line_widths = None;
        self.lines = lines;
        self.content_height = content_height.max(self.lines.len());
        self.total_height = self.content_height + trailing_slack;
        self.sb.set_dimensions(self.height, self.total_height);
        self.reconcile_scrollbar_visibility();
    }

    pub fn set_pinned_top(&mut self, line: impl Into<String>) {
        self.pinned_top = line.into();
    }

    pub(crate) fn line_width(&mut self, i: usize) -> usize {
        let widths = self
            .line_widths
            .get_or_insert_with(|| vec![None; self.lines.len()]);
        if widths.len() != self.lines.len() {
            *widths = vec![None; self.lines.len()];
        }
        if let Some(w) = widths[i] {
            return w;
        }
        let w = ansi::string_width(&self.lines[i]);
        widths[i] = Some(w);
        w
    }

    pub fn needs_scrollbar(&self) -> bool {
        self.total_height > self.height
    }

    pub fn content_width(&self) -> usize {
        if self.reserve_scrollbar_space || self.needs_scrollbar() {
            self.width
                .saturating_sub(self.gap_width + scrollbar::WIDTH)
                .max(1)
        } else {
            self.width.max(1)
        }
    }

    pub fn reserved_cols(&self) -> usize {
        self.gap_width + scrollbar::WIDTH
    }

    pub fn visible_height(&self) -> usize {
        self.height
    }

    pub fn scrollbar_x(&self) -> i32 {
        self.x_pos + self.width as i32 - scrollbar::WIDTH as i32
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn set_scroll_offset(&mut self, offset: usize) {
        self.scroll_offset = offset;
        if self.total_height > 0 && self.height > 0 {
            self.scroll_offset = self
                .scroll_offset
                .min(self.total_height.saturating_sub(self.height));
        }
        self.sb.set_scroll_offset(self.scroll_offset);
    }

    pub fn scroll_by(&mut self, delta: isize) {
        let next = (self.scroll_offset as isize + delta).max(0) as usize;
        self.set_scroll_offset(next);
    }

    pub fn line_up(&mut self) {
        self.scroll_by(-1);
    }

    pub fn line_down(&mut self) {
        self.scroll_by(1);
    }

    pub fn page_up(&mut self) {
        self.scroll_by(-(self.height as isize));
    }

    pub fn page_down(&mut self) {
        self.scroll_by(self.height as isize);
    }

    pub fn scroll_to_top(&mut self) {
        self.set_scroll_offset(0);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.set_scroll_offset(self.total_height);
    }

    pub fn ensure_line_visible(&mut self, line: usize) {
        self.ensure_range_visible(line, line);
    }

    pub fn ensure_range_visible(&mut self, start_line: usize, end_line: usize) {
        let end_line = end_line.max(start_line);
        if end_line >= self.scroll_offset + self.height {
            self.set_scroll_offset((end_line + 1).saturating_sub(self.height));
        }
        if start_line < self.scroll_offset {
            self.set_scroll_offset(start_line);
        }
    }

    pub fn update(&mut self, msg: &Msg) -> (bool, Cmd) {
        self.update_scrollbar_position();
        if msg.downcast_ref::<MouseClickMsg>().is_some()
            || msg.downcast_ref::<MouseMotionMsg>().is_some()
            || msg.downcast_ref::<MouseReleaseMsg>().is_some()
        {
            return self.update_mouse(msg);
        }

        let before = self.scroll_offset;
        let mut handled = false;
        let mut cmd = Cmd::none();

        if let Some(m) = msg.downcast_ref::<WheelCoalescedMsg>() {
            cmd = self.set_scrollbar_pointer(m.x, m.y);
            if m.delta != 0 {
                self.scroll_by(m.delta as isize * self.wheel_step);
                handled = true;
            }
        } else if let Some(m) = msg.downcast_ref::<MouseWheelMsg>() {
            cmd = self.set_scrollbar_pointer(m.0.x, m.0.y);
            match m.0.button {
                MouseButton::WheelUp => {
                    self.scroll_by(-self.wheel_step);
                    handled = true;
                }
                MouseButton::WheelDown => {
                    self.scroll_by(self.wheel_step);
                    handled = true;
                }
                _ => {}
            }
        } else if let Some(m) = msg.downcast_ref::<KeyPressMsg>() {
            if let Some(km) = self.key_map.clone() {
                if km.up.enabled() && key::matches(m, &[&km.up]) {
                    self.line_up();
                    handled = true;
                } else if km.down.enabled() && key::matches(m, &[&km.down]) {
                    self.line_down();
                    handled = true;
                } else if key::matches(m, &[&km.page_up]) {
                    self.page_up();
                    handled = true;
                } else if key::matches(m, &[&km.page_down]) {
                    self.page_down();
                    handled = true;
                } else if key::matches(m, &[&km.top]) {
                    self.scroll_to_top();
                    handled = true;
                } else if key::matches(m, &[&km.bottom]) {
                    self.scroll_to_bottom();
                    handled = true;
                }
            }
        }

        if before != self.scroll_offset {
            let rev = self.reveal_scrollbar();
            cmd = tea::batch(vec![cmd, rev]);
        }
        (handled, cmd)
    }

    pub fn update_mouse(&mut self, msg: &Msg) -> (bool, Cmd) {
        let (mouse, clicked): (Mouse, bool) = if let Some(m) = msg.downcast_ref::<MouseClickMsg>()
        {
            (m.0, true)
        } else if let Some(m) = msg.downcast_ref::<MouseMotionMsg>() {
            (m.0, false)
        } else if let Some(m) = msg.downcast_ref::<MouseReleaseMsg>() {
            (m.0, false)
        } else {
            return (false, Cmd::none());
        };

        let mut cmd = self.set_scrollbar_pointer(mouse.x, mouse.y);
        if !self.is_dragging() && !self.on_scrollbar(mouse.x, mouse.y) {
            return (false, cmd);
        }
        let prev = self.scroll_offset;
        let was_dragging = self.is_dragging();
        self.sb.update(msg);
        self.scroll_offset = self.sb.get_scroll_offset();
        if prev != self.scroll_offset || (was_dragging && !self.is_dragging()) {
            let rev = self.reveal_scrollbar();
            cmd = tea::batch(vec![cmd, rev]);
        } else if was_dragging != self.is_dragging() {
            let sync = self.sync_scrollbar_animation();
            cmd = tea::batch(vec![cmd, sync]);
        }
        let consumed = prev != self.scroll_offset
            || was_dragging
            || self.is_dragging()
            || (clicked && mouse.button == MouseButton::Left);
        (consumed, cmd)
    }

    pub fn is_dragging(&self) -> bool {
        self.sb.is_dragging()
    }

    pub fn view(&mut self) -> String {
        if self.width == 0 || self.height == 0 {
            return String::new();
        }
        self.sync_scrollbar();

        let n_lines = if !self.needs_scrollbar() {
            self.height
                .min(self.lines.len().saturating_sub(self.scroll_offset))
        } else {
            self.height
        };
        let mut visible = Vec::with_capacity(n_lines);
        for i in 0..n_lines {
            let idx = self.scroll_offset + i;
            visible.push(self.lines.get(idx).cloned().unwrap_or_default());
        }
        self.compose(&visible, Some(self.scroll_offset))
    }

    pub fn view_with_lines(&mut self, visible_lines: &[String]) -> String {
        self.view_with_lines_internal(visible_lines, None)
    }

    pub fn view_with_padded_lines(&mut self, visible_lines: &[String]) -> String {
        if self.width == 0 || self.height == 0 {
            return String::new();
        }
        self.sync_scrollbar();
        let mut owned;
        let lines = if self.needs_scrollbar() && visible_lines.len() < self.height {
            owned = visible_lines.to_vec();
            let blank = " ".repeat(self.content_width());
            owned.resize(self.height, blank);
            &owned
        } else {
            visible_lines
        };
        self.compose_lines(lines, None, true)
    }

    pub fn view_with_restyled_lines(&mut self, visible_lines: &[String]) -> String {
        self.view_with_lines_internal(visible_lines, Some(self.scroll_offset))
    }

    fn view_with_lines_internal(
        &mut self,
        visible_lines: &[String],
        base_line: Option<usize>,
    ) -> String {
        if self.width == 0 || self.height == 0 {
            return String::new();
        }
        self.sync_scrollbar();
        if self.needs_scrollbar() && visible_lines.len() < self.height {
            let mut result = visible_lines.to_vec();
            result.resize(self.height, String::new());
            return self.compose(&result, base_line);
        }
        self.compose(visible_lines, base_line)
    }

    pub(crate) fn sync_scrollbar(&mut self) {
        self.sb.set_dimensions(self.height, self.total_height);
        self.sb.set_scroll_offset(self.scroll_offset);
        self.scroll_offset = self.sb.get_scroll_offset();
    }

    pub(crate) fn compose(&mut self, lines: &[String], base_line: Option<usize>) -> String {
        self.compose_lines(lines, base_line, false)
    }

    fn compose_lines(
        &mut self,
        lines: &[String],
        base_line: Option<usize>,
        padded: bool,
    ) -> String {
        let content_width = self.content_width();
        let (top, bottom) = if !EDGE_FADE_DISABLED.load(Ordering::Relaxed) {
            self.fade_edges(lines.len())
        } else {
            (0, 0)
        };
        let fade = top != 0 || bottom != 0;

        let needs_scrollbar = self.needs_scrollbar();
        let (bar, gap) = if needs_scrollbar {
            (self.scrollbar_lines(), " ".repeat(self.gap_width))
        } else if self.reserve_scrollbar_space {
            (Vec::new(), " ".repeat(self.reserved_cols()))
        } else {
            (Vec::new(), String::new())
        };

        let mut out = String::with_capacity(lines.len() * (self.width + 1));
        for (i, orig) in lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let mut line = if padded {
                orig.clone()
            } else {
                let w = match base_line {
                    Some(bl) if bl + i < self.lines.len() && *orig == self.lines[bl + i] => {
                        self.line_width(bl + i)
                    }
                    _ => ansi::string_width(orig),
                };
                if w > content_width {
                    ansi::truncate(orig, content_width, "")
                } else if w < content_width {
                    format!("{orig}{}", " ".repeat(content_width - w))
                } else {
                    orig.clone()
                }
            };
            if fade {
                if let Some(f) = self.fade.as_mut() {
                    line = f.line(&line, lines.len(), i, top, bottom);
                }
            }
            if i == 0 && !self.pinned_top.is_empty() {
                line = self.pinned_top.clone();
            }
            out.push_str(&line);
            out.push_str(&gap);
            if i < bar.len() {
                out.push_str(&bar[i]);
            } else if needs_scrollbar {
                out.push_str(&" ".repeat(scrollbar::WIDTH));
            }
        }
        out
    }

    fn update_scrollbar_position(&mut self) {
        self.sb.set_position(self.scrollbar_x(), self.y_pos);
    }
}
