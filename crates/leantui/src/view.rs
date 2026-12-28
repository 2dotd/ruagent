//! Port of `docker-agent/pkg/leantui/view.go`.

use crate::leantui::Model;

impl Model {
    /// Produces the entire frame and cursor position (`buildLines`).
    pub(crate) fn build_lines(&mut self) -> (Vec<String>, usize, usize) {
        self.screen.status = self.status.clone();
        self.screen.frame(
            self.width,
            self.height,
            self.spinner_elapsed,
            self.busy,
            self.session_state
                .clone()
                .map(|s| s as std::sync::Arc<dyn ruagent_tui::service::SessionStateReader>),
            &self.pending_users,
        )
    }
}
