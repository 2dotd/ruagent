//! The subset of `charm.land/bubbles/v2/viewport` the diff dialog uses:
//! a non-wrapping vertical scroller over pre-rendered lines.

use ruagent_tui::ansi;
use ruagent_tui::tea::{KeyPressMsg, MouseButton, MouseWheelMsg, Msg};

/// bubbles `viewport.Model` (`SoftWrap = false`, no frame style).
#[derive(Debug, Clone, Default)]
pub(crate) struct Viewport {
    lines: Vec<String>,
    width: i32,
    height: i32,
    y_offset: i32,
}

/// bubbles `MouseWheelDelta`.
const MOUSE_WHEEL_DELTA: i32 = 3;

impl Viewport {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_width(&mut self, w: i32) {
        self.width = w.max(0);
    }

    pub(crate) fn set_height(&mut self, h: i32) {
        self.height = h.max(0);
    }

    /// `SetContent`: replaces the lines, keeping the offset in range.
    pub(crate) fn set_content(&mut self, s: &str) {
        self.lines = s
            .replace("\r\n", "\n")
            .split('\n')
            .map(str::to_string)
            .collect();
        if self.y_offset > self.max_y_offset() {
            self.goto_bottom();
        }
    }

    pub(crate) fn total_line_count(&self) -> i32 {
        self.lines.len() as i32
    }

    pub(crate) fn y_offset(&self) -> i32 {
        self.y_offset
    }

    fn max_y_offset(&self) -> i32 {
        (self.total_line_count() - self.height).max(0)
    }

    /// `SetYOffset`: clamps to the scrollable range.
    pub(crate) fn set_y_offset(&mut self, n: i32) {
        self.y_offset = n.max(0).min(self.max_y_offset());
    }

    fn goto_bottom(&mut self) {
        self.y_offset = self.max_y_offset();
    }

    fn scroll(&mut self, delta: i32) {
        self.set_y_offset(self.y_offset + delta);
    }

    /// `ScrollPercent`.
    pub(crate) fn scroll_percent(&self) -> f64 {
        if self.height >= self.total_line_count() {
            return 1.0;
        }
        let y = f64::from(self.y_offset);
        let h = f64::from(self.height);
        let t = f64::from(self.total_line_count());
        (y / (t - h)).clamp(0.0, 1.0)
    }

    /// Default viewport key map plus wheel scrolling.
    pub(crate) fn update(&mut self, msg: &Msg) {
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let page = self.height.max(1);
            match k.to_string().as_str() {
                "up" | "k" => self.scroll(-1),
                "down" | "j" => self.scroll(1),
                "pgup" | "b" => self.scroll(-page),
                "pgdown" | "space" | "f" => self.scroll(page),
                "ctrl+u" | "u" => self.scroll(-page / 2),
                "ctrl+d" => self.scroll(page / 2),
                "home" | "g" => self.set_y_offset(0),
                "end" | "G" => self.goto_bottom(),
                _ => {}
            }
        } else if let Some(wheel) = msg.downcast_ref::<MouseWheelMsg>() {
            match wheel.0.button {
                MouseButton::WheelUp => self.scroll(-MOUSE_WHEEL_DELTA),
                MouseButton::WheelDown => self.scroll(MOUSE_WHEEL_DELTA),
                _ => {}
            }
        }
    }

    /// The visible window, each line clipped and padded to the width.
    pub(crate) fn view(&self) -> String {
        let w = self.width.max(0) as usize;
        let h = self.height.max(0) as usize;
        let start = self.y_offset.max(0) as usize;
        (0..h)
            .map(|i| {
                let line = self.lines.get(start + i).map(String::as_str).unwrap_or("");
                let line = ansi::truncate(line, w, "");
                let pad = w.saturating_sub(ansi::string_width(&line));
                line + &" ".repeat(pad)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
