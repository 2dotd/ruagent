//! Port of `docker-agent/pkg/leantui/view.go`.

use std::sync::Arc;

use ruagent_tui::service::SessionStateReader;

use crate::leantui::Model;

impl Model {
    /// Produces the entire frame and cursor position (`buildLines`).
    pub(crate) fn build_lines(&mut self) -> (Vec<String>, usize, usize) {
        self.ev.screen.status = self.ev.status.clone();
        let state: Option<Arc<dyn SessionStateReader>> = Some(self.ev.session_state.clone());
        self.ev.screen.frame(
            self.width,
            self.height,
            self.spinner_elapsed,
            self.ev.busy,
            state,
            &self.ev.pending_users,
        )
    }
}
