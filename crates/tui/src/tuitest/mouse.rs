//! Port of `tuitest/mouse.go`.

use super::Driver;
use crate::ansi::string_width;
use crate::tea::{msg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg};

impl Driver {
    /// Sends a mouse-motion event at screen coordinates x,y.
    pub fn move_mouse(&self, x: i32, y: i32) -> &Self {
        self.send_sync(msg(MouseMotionMsg(Mouse::at(x, y, MouseButton::None))));
        self
    }

    /// Sends a left-click followed by a release at x,y.
    pub fn click(&self, x: i32, y: i32) -> &Self {
        self.send_sync(msg(MouseClickMsg(Mouse::at(x, y, MouseButton::Left))));
        self.send_sync(msg(MouseReleaseMsg(Mouse::at(x, y, MouseButton::Left))));
        self
    }

    /// Presses at (from_x, from_y), moves through a midpoint, and releases
    /// at (to_x, to_y).
    pub fn drag(&self, from_x: i32, from_y: i32, to_x: i32, to_y: i32) -> &Self {
        self.send_sync(msg(MouseClickMsg(Mouse::at(
            from_x,
            from_y,
            MouseButton::Left,
        ))));
        self.send_sync(msg(MouseMotionMsg(Mouse::at(
            (from_x + to_x) / 2,
            (from_y + to_y) / 2,
            MouseButton::Left,
        ))));
        self.send_sync(msg(MouseMotionMsg(Mouse::at(
            to_x,
            to_y,
            MouseButton::Left,
        ))));
        self.send_sync(msg(MouseReleaseMsg(Mouse::at(
            to_x,
            to_y,
            MouseButton::Left,
        ))));
        self
    }

    /// Cell position of the first occurrence of `text` in the frame. x is
    /// display width, so wide Unicode before the match is handled.
    pub fn find_text(&self, text: &str) -> Option<(i32, i32)> {
        if text.is_empty() {
            return None;
        }
        self.frame().split('\n').enumerate().find_map(|(y, l)| {
            l.find(text)
                .map(|i| (string_width(&l[..i]) as i32, y as i32))
        })
    }

    /// Like [Driver::find_text] but panics when `text` is not visible.
    pub fn must_find_text(&self, text: &str) -> (i32, i32) {
        self.find_text(text).unwrap_or_else(|| {
            panic!(
                "tuitest: could not find {text:?} in frame\n--- frame ---\n{}",
                self.frame()
            )
        })
    }

    /// Clicks the first visible occurrence of `text`.
    pub fn click_text(&self, text: &str) -> &Self {
        let (x, y) = self.must_find_text(text);
        self.click(x, y)
    }

    /// Moves the mouse to the first visible occurrence of `text`.
    pub fn move_mouse_to_text(&self, text: &str) -> &Self {
        let (x, y) = self.must_find_text(text);
        self.move_mouse(x, y)
    }
}
