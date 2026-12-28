//! Port of `docker-agent/pkg/tui/components/editor/content_height.go`.

use crate::core::input::Area;
use crate::styles;

/// Measures draft rows at the requested input width (`ContentLineCounter`).
pub trait ContentLineCounter {
    fn content_line_count(&mut self, width: usize) -> usize;
}

pub(crate) struct ContentHeight {
    measure: Area,
    value: String,
    width: usize,
}

impl Default for ContentHeight {
    fn default() -> Self {
        let mut measure = Area::new_area();
        measure.dynamic_height = true;
        measure.prompt = String::new();
        measure.show_line_numbers = false;
        measure.char_limit = 0;
        measure.max_height = 0;
        measure.max_width = 0;
        Self {
            measure,
            value: String::new(),
            width: 0,
        }
    }
}

impl ContentHeight {
    pub fn measure(&mut self, textarea: &Area, width: usize) -> usize {
        let value = textarea.value();
        if value.is_empty() {
            return 1;
        }
        let mut width = width;
        if super::compact_input(width) {
            width += styles::current().editor_style.get_horizontal_frame_size();
        }
        if textarea.max_width > 0 {
            width = width.min(textarea.max_width);
        }
        let frame_w = textarea.styles.blurred.base.get_horizontal_frame_size();
        let prompt_w = crate::ansi::string_width(&textarea.prompt);
        let inner_w = width.saturating_sub(frame_w + prompt_w).max(1);
        if self.width != inner_w {
            self.measure.set_width(inner_w);
            self.width = inner_w;
        }
        if self.value != value {
            self.measure.set_value(&value);
            self.value = value;
        }
        self.measure.height()
    }
}
