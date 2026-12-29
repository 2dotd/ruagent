//! Port of `docker-agent/pkg/tui/dialog/picker.go`.

use std::cmp::Ordering;
use std::time::Instant;

use crate::bubbles::key::Binding;
use crate::components::scrollview;
use crate::core::input::Text;
use crate::core::layout::Sizeable;
use crate::dialog::base::{center_position, BaseDialog};
use crate::lipgloss::Position;
use crate::styles;
use crate::tea::{Cmd, MouseButton, MouseClickMsg, Msg};

pub(crate) const PICKER_WIDTH_PERCENT: i32 = 80;
pub(crate) const PICKER_MIN_WIDTH: i32 = 50;
pub(crate) const PICKER_MAX_WIDTH: i32 = 120;
pub(crate) const PICKER_HEIGHT_PERCENT: i32 = 70;
pub(crate) const PICKER_MAX_HEIGHT: i32 = 150;

pub(crate) const PICKER_DETAILS_LINES: i32 = 4;
pub(crate) const PICKER_LIST_VERTICAL_OVERHEAD: i32 = 10 + PICKER_DETAILS_LINES;
pub(crate) const PICKER_LIST_START_OFFSET: i32 = 7;

pub(crate) const PICKER_HORIZONTAL_CHROME: i32 = 6;
pub(crate) const PICKER_CONTENT_START_X: i32 = 3;

#[derive(Debug, Clone)]
pub(crate) struct PickerKeyMap {
    pub(crate) up: Binding,
    pub(crate) down: Binding,
    pub(crate) enter: Binding,
    pub(crate) escape: Binding,
}

pub(crate) fn default_picker_key_map() -> PickerKeyMap {
    PickerKeyMap {
        up: Binding::new()
            .with_keys(&["up", "ctrl+k"])
            .with_help("↑/ctrl+k", "up"),
        down: Binding::new()
            .with_keys(&["down", "ctrl+j"])
            .with_help("↓/ctrl+j", "down"),
        enter: Binding::new()
            .with_keys(&["enter"])
            .with_help("enter", "execute"),
        escape: Binding::new().with_keys(&["esc"]).with_help("esc", "close"),
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PickerLayout {
    pub(crate) width_percent: i32,
    pub(crate) min_width: i32,
    pub(crate) max_width: i32,
    pub(crate) height_percent: i32,
    pub(crate) max_height: i32,
    pub(crate) list_overhead: i32,
    pub(crate) list_start_offset: i32,
}

pub(crate) struct PickerCore {
    pub(crate) base: BaseDialog,
    pub(crate) text_input: Text,
    pub(crate) scrollview: scrollview::Model,
    pub(crate) key_map: PickerKeyMap,
    pub(crate) layout: PickerLayout,
    pub(crate) selected: usize,
    last_click_time: Option<Instant>,
    last_click_index: Option<usize>,
}

impl PickerCore {
    pub(crate) fn new(layout: PickerLayout, placeholder: &str) -> Self {
        let st = styles::current();
        let mut ti = Text::new_text();
        ti.set_styles(st.dialog_input_style.clone());
        ti.placeholder = placeholder.to_string();
        ti.focus();
        ti.char_limit = 256;
        ti.set_width(50);

        Self {
            base: BaseDialog::new(),
            text_input: ti,
            scrollview: scrollview::Model::new().with_reserve_scrollbar_space(true),
            key_map: default_picker_key_map(),
            layout,
            selected: 0,
            last_click_time: None,
            last_click_index: None,
        }
    }

    pub(crate) fn dialog_size(&self) -> (i32, i32, i32) {
        let l = self.layout;
        let dialog_width = (self.base.width() * l.width_percent / 100)
            .min(l.max_width)
            .max(l.min_width);
        let max_height = (self.base.height() * l.height_percent / 100).min(l.max_height);
        let content_width =
            dialog_width - PICKER_HORIZONTAL_CHROME - self.scrollview.reserved_cols() as i32;
        (dialog_width, max_height, content_width)
    }

    pub(crate) fn refresh_input_styles(&mut self) {
        self.text_input
            .set_styles(styles::current().dialog_input_style.clone());
    }

    pub(crate) fn region_width(&self, content_width: i32) -> i32 {
        content_width + self.scrollview.reserved_cols() as i32
    }

    pub(crate) fn position(&self) -> (i32, i32) {
        let (dialog_width, max_height, _) = self.dialog_size();
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            max_height,
        )
    }

    pub(crate) fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        let cmd = self.base.set_size(width as i32, height as i32);
        let (_, max_height, content_width) = self.dialog_size();
        let vis_lines = (max_height - self.layout.list_overhead).max(1) as usize;
        self.scrollview
            .set_size(self.region_width(content_width).max(0) as usize, vis_lines);
        cmd
    }

    pub(crate) fn update_scrollview_position(&mut self) {
        let (dialog_row, dialog_col) = self.position();
        self.scrollview.set_position(
            dialog_col + PICKER_CONTENT_START_X,
            dialog_row + self.layout.list_start_offset,
        );
    }

    pub(crate) fn update_input(&mut self, msg: &Msg) -> Cmd {
        self.text_input.update(msg)
    }

    pub(crate) fn handle_list_click(
        &mut self,
        msg: &MouseClickMsg,
        line_to_item: Option<&dyn Fn(usize) -> Option<usize>>,
    ) -> (bool, bool) {
        if msg.0.button != MouseButton::Left {
            return (false, false);
        }
        let Some(idx) = self.mouse_list_index(msg.0.y, line_to_item) else {
            return (false, false);
        };
        if self.record_click(idx) {
            self.selected = idx;
            return (true, true);
        }
        let changed = idx != self.selected;
        self.selected = idx;
        (false, changed)
    }

    pub(crate) fn navigate(
        &mut self,
        delta: isize,
        num: usize,
        line_for_selected: Option<&dyn Fn(usize) -> usize>,
    ) -> bool {
        let next = self.selected as isize + delta;
        if next < 0 || next >= num as isize {
            return false;
        }
        self.selected = next as usize;
        let line = match line_for_selected {
            Some(f) => f(self.selected),
            None => self.selected,
        };
        self.scrollview.ensure_line_visible(line);
        true
    }

    fn mouse_list_index(
        &self,
        y: i32,
        line_to_item: Option<&dyn Fn(usize) -> Option<usize>>,
    ) -> Option<usize> {
        let (dialog_row, _) = self.position();
        let list_start_y = dialog_row + self.layout.list_start_offset;
        let vis_lines = self.scrollview.visible_height() as i32;
        if y < list_start_y || y >= list_start_y + vis_lines {
            return None;
        }
        let actual_line = self.scrollview.scroll_offset() + (y - list_start_y) as usize;
        match line_to_item {
            None => Some(actual_line),
            Some(f) => f(actual_line),
        }
    }

    fn record_click(&mut self, idx: usize) -> bool {
        let now = Instant::now();
        if self.last_click_index == Some(idx) {
            if let Some(last) = self.last_click_time {
                if now.duration_since(last) < styles::DOUBLE_CLICK_THRESHOLD {
                    self.last_click_time = None;
                    self.last_click_index = None;
                    return true;
                }
            }
        }
        self.last_click_time = Some(now);
        self.last_click_index = Some(idx);
        false
    }

    pub(crate) fn render_empty_state(&mut self, message: &str, content_width: i32) -> String {
        let st = styles::current();
        let rendered = st
            .dialog_content_style
            .clone()
            .italic(true)
            .align(&[Position::Center])
            .width(content_width.max(0) as usize)
            .render(message);
        self.render_placeholder(rendered)
    }

    #[allow(dead_code)]
    pub(crate) fn render_error_state(&mut self, message: &str, content_width: i32) -> String {
        let st = styles::current();
        let rendered = st
            .error_style
            .clone()
            .align(&[Position::Center])
            .width(content_width.max(0) as usize)
            .render(message);
        self.render_placeholder(rendered)
    }

    fn render_placeholder(&mut self, rendered: String) -> String {
        let vis_lines = self.scrollview.visible_height();
        let mut lines = vec![String::new(), rendered];
        while lines.len() < vis_lines {
            lines.push(String::new());
        }
        self.scrollview.view_with_lines(&lines)
    }
}

impl Sizeable for PickerCore {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        PickerCore::set_size(self, width, height)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PickerSortKeys<'a> {
    pub(crate) section: i32,
    pub(crate) is_current: bool,
    pub(crate) is_default: bool,
    pub(crate) name: &'a str,
    pub(crate) tiebreak: &'a str,
}

pub(crate) fn compare_picker_sort_keys(a: &PickerSortKeys<'_>, b: &PickerSortKeys<'_>) -> Ordering {
    a.section
        .cmp(&b.section)
        .then_with(|| b.is_current.cmp(&a.is_current))
        .then_with(|| b.is_default.cmp(&a.is_default))
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        .then_with(|| a.tiebreak.cmp(b.tiebreak))
}

#[derive(Default)]
pub(crate) struct GroupedList {
    lines: Vec<String>,
    line_to_item: Vec<Option<usize>>,
    item_to_line: Vec<usize>,
}

impl GroupedList {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn add_non_item(&mut self, line: String) {
        self.lines.push(line);
        self.line_to_item.push(None);
    }

    pub(crate) fn add_item(&mut self, line: String) {
        self.item_to_line.push(self.lines.len());
        self.lines.push(line);
        self.line_to_item.push(Some(self.item_to_line.len() - 1));
    }

    pub(crate) fn lines(&self) -> &[String] {
        &self.lines
    }

    pub(crate) fn into_lines(self) -> Vec<String> {
        self.lines
    }

    #[cfg(test)]
    pub(crate) fn line_to_item(&self) -> &[Option<usize>] {
        &self.line_to_item
    }

    pub(crate) fn item_for_line(&self, line: usize) -> Option<usize> {
        self.line_to_item.get(line).copied().flatten()
    }

    pub(crate) fn line_for_item(&self, item: usize) -> usize {
        self.item_to_line.get(item).copied().unwrap_or(0)
    }
}
