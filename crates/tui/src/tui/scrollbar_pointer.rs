//! Port of `docker-agent/pkg/tui/scrollbar_pointer.go`.

use crate::messages::WheelCoalescedMsg;
use crate::tea::{BlurMsg, Cmd, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, Msg};

use super::model::AppModel;

impl AppModel {
    /// Go `updateScrollbarPointer`: tracks the pointer for scrollbar hover;
    /// pointers outside the content region clear it (`-1, -1`).
    pub(crate) fn update_scrollbar_pointer(&mut self, msg: &Msg) -> Cmd {
        if msg.is::<BlurMsg>() {
            self.dialog_mgr.clear_scrollbar_pointer();
            if let Some(page) = self.active_chat_page_mut() {
                page.clear_scrollbar_pointer();
            }
            return Cmd::none();
        }
        if self.dialog_mgr.open() {
            return Cmd::none();
        }
        let (x, y) = if let Some(m) = msg.downcast_ref::<MouseClickMsg>() {
            (m.0.x, m.0.y)
        } else if let Some(m) = msg.downcast_ref::<MouseMotionMsg>() {
            (m.0.x, m.0.y)
        } else if let Some(m) = msg.downcast_ref::<MouseReleaseMsg>() {
            (m.0.x, m.0.y)
        } else if let Some(m) = msg.downcast_ref::<WheelCoalescedMsg>() {
            (m.x, m.y)
        } else {
            return Cmd::none();
        };
        let in_content = y >= 0 && (y as usize) < self.composer_dock().banner_top;
        let (x, y) = if in_content { (x, y) } else { (-1, -1) };
        match self.active_chat_page_mut() {
            Some(page) => page.set_scrollbar_pointer(x, y),
            None => Cmd::none(),
        }
    }

    /// Go `clearInactiveScrollbarPointer`: a tab that lost focus (or is now
    /// covered by a dialog) must not keep a hovered scrollbar.
    pub(crate) fn clear_inactive_scrollbar_pointer(&mut self, previous_tab_id: &str) {
        if previous_tab_id != self.active_tab_id || self.dialog_mgr.open() {
            if let Some(page) = self
                .tabs
                .get_mut(previous_tab_id)
                .and_then(|t| t.chat_page.as_chat_page_mut())
            {
                page.clear_scrollbar_pointer();
            }
        }
    }

    fn active_chat_page_mut(&mut self) -> Option<&mut crate::page::chat::ChatPage> {
        self.tabs
            .get_mut(&self.active_tab_id)
            .and_then(|t| t.chat_page.as_chat_page_mut())
    }
}
