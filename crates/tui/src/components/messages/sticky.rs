//! Port of `sticky.go`: pinned user-message header row.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::ansi;
use crate::styles;
use crate::types;

use super::Model;

const STICKY_MARKER: &str = " ↑ ";
const STICKY_ELLIPSIS: &str = "…";

static STICKY_USER_MESSAGE_DISABLED: AtomicBool = AtomicBool::new(false);

pub fn set_sticky_user_message_enabled(enabled: bool) {
    STICKY_USER_MESSAGE_DISABLED.store(!enabled, Ordering::SeqCst);
}

impl Model {
    pub(crate) fn sticky_user_message_row(&self, start_line: usize) -> String {
        let idx = self.sticky_user_message_index(start_line);
        if idx < 0 {
            return String::new();
        }
        let idx = idx as usize;
        let text = {
            let msg = super::common::lock_msg(&self.messages[idx]);
            first_non_empty_line(&msg.content)
        };
        if text.is_empty() {
            return String::new();
        }
        let width = self.content_width();
        let marker_width = ansi::string_width(STICKY_MARKER);
        if width <= marker_width + 1 {
            return String::new();
        }
        let text = ansi::truncate(&text, width - marker_width, STICKY_ELLIPSIS);
        let padding = " ".repeat(width.saturating_sub(marker_width + ansi::string_width(&text)));
        let s = styles::current();
        format!(
            "{}{}",
            s.sticky_user_message_marker_style.render(STICKY_MARKER),
            s.sticky_user_message_style.render(&(text + &padding))
        )
    }

    pub(crate) fn sticky_user_message_index(&self, start_line: usize) -> isize {
        if STICKY_USER_MESSAGE_DISABLED.load(Ordering::SeqCst) || start_line == 0 || self.height < 2 {
            return -1;
        }
        if self.line_offsets.is_empty() || self.messages.len() != self.line_offsets.len() {
            return -1;
        }
        if let Some(rows) = self.sticky_work_at_offset(start_line) {
            if rows.inset > 0 {
                return -1;
            }
        }
        if let Some(item) = self.compact_work_range_at(start_line) {
            if item.start == start_line {
                return -1;
            }
        }
        let offsets = self.display_offsets();
        let first_below = offsets.partition_point(|&o| o < start_line);

        let mut idx: isize = -1;
        for pos in (0..first_below).rev() {
            let i = self.display_source(pos);
            if super::common::lock_msg(&self.messages[i]).kind == types::MessageType::User {
                idx = i as isize;
                break;
            }
        }
        if idx < 0 || self.compact_work_source_end(idx as usize) > start_line {
            return -1;
        }

        for pos in first_below..self.messages.len() {
            let i = self.display_source(pos);
            if super::common::lock_msg(&self.messages[i]).kind == types::MessageType::User {
                if self.line_offsets[i] <= start_line + 1 {
                    return -1;
                }
                break;
            }
        }
        idx
    }

    pub(crate) fn jump_to_sticky_user_message(&mut self, x: i32, y: i32) -> bool {
        if y != self.y_pos || x < self.x_pos || x >= self.x_pos + self.content_width() as i32 {
            return false;
        }
        let idx = self.sticky_user_message_index(self.scroll_offset);
        if idx < 0 || self.sticky_user_message_row(self.scroll_offset).is_empty() {
            return false;
        }
        self.user_has_scrolled = true;
        self.bottom_slack = 0;
        let offset = self.line_offsets[idx as usize];
        self.set_scroll_offset(offset);
        true
    }
}

pub(crate) fn first_non_empty_line(s: &str) -> String {
    for line in s.split('\n') {
        let line = line.trim();
        if !line.is_empty() {
            return line.to_string();
        }
    }
    String::new()
}
