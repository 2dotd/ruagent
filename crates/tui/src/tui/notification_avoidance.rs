//! Port of `docker-agent/pkg/tui/notification_avoidance.go`.

use std::sync::Arc;

use crate::components::editor::occupancy::TextOccupancy as _;
use crate::tea::Cmd;

use super::model::{AppModel, FocusedPanel};

impl AppModel {
    /// Go `syncNotificationAvoidance`: moves toasts clear of the editor's
    /// occupied text cells while the editor has focus.
    pub(crate) fn sync_notification_avoidance(&mut self) -> Cmd {
        // Lean mode has no overlay compositor: skip the editor scan and
        // release scratch storage once the stack closes.
        if !self.notification.open() || self.lean_mode {
            self.notification_occupied = Vec::new();
            return Cmd::none();
        }
        let mut cells = std::mem::take(&mut self.notification_occupied);
        cells.clear();
        let d = self.composer_dock();
        if self.focused_panel == FocusedPanel::Editor
            && !self.dialog_mgr.open()
            && d.editor_top < self.height
        {
            if let Some(tab) = self.tabs.get_mut(&self.active_tab_id) {
                tab.editor
                    .append_occupied_text_cells(&mut cells, 0, d.editor_top as i32);
            }
        }
        let cmd = self
            .notification
            .set_avoidance(Some(Arc::clone(&self.ar)), &cells);
        self.notification_occupied = cells;
        cmd
    }
}
