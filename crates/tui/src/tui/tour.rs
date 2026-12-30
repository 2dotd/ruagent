//! Port of `docker-agent/pkg/tui/tour.go`: the getting-started tour
//! lifecycle and its two control keys.

use crate::bubbles::key::{self, Binding};
use crate::components::notification;
use crate::dialog::TourOfferChoice;
use crate::tea::{Cmd, KeyPressMsg};

use super::model::{AppModel, FocusedPanel};

impl AppModel {
    /// Go `handleStartTour`: starts the tour and records that it was seen.
    pub(crate) fn handle_start_tour(&mut self) -> Cmd {
        if self.lean_mode {
            return notification::info_cmd(
                "The tour needs the full TUI. Run without --lean to take it",
            );
        }
        if let Err(err) = ruagent_support::tour::mark_done() {
            tracing::warn!(error = %err, "Failed to persist tour state");
        }
        self.tour
            .set_size(self.width, self.height, self.content_height);
        self.tour.start();
        Cmd::none()
    }

    /// Go `handleTourFinished`.
    pub(crate) fn handle_tour_finished(&self, completed: bool) -> Cmd {
        if completed {
            return notification::success_cmd(
                "🎉 Tour complete. Go build something! Replay anytime with /getting-started",
            );
        }
        notification::info_cmd("Tour closed. /getting-started brings it back anytime")
    }

    /// Go `handleTourOfferResult`: "not now" leaves the persisted state
    /// untouched; "never" persists the refusal.
    pub(crate) fn handle_tour_offer_result(&mut self, choice: TourOfferChoice) -> Cmd {
        match choice {
            TourOfferChoice::Accepted => self.handle_start_tour(),
            TourOfferChoice::Never => {
                if let Err(err) = ruagent_support::tour::mark_never() {
                    tracing::warn!(error = %err, "Failed to persist tour state");
                }
                notification::info_cmd(
                    "Got it, never again. /getting-started if you change your mind",
                )
            }
            _ => notification::info_cmd("Maybe later. /getting-started starts the tour anytime"),
        }
    }

    /// Go `handleTourKey`: Esc quits, Enter on an empty editor advances.
    pub(crate) fn handle_tour_key(&mut self, msg: &KeyPressMsg) -> Option<Cmd> {
        if !self.tour.is_active() {
            return None;
        }
        if key::matches(msg, &[&Binding::new().with_keys(&["esc"])]) {
            return Some(self.tour.quit());
        }
        if key::matches(msg, &[&Binding::new().with_keys(&["enter"])])
            && self.focused_panel == FocusedPanel::Editor
            && self
                .active_tab()
                .is_some_and(|t| t.editor.value().trim().is_empty())
        {
            return Some(self.tour.advance());
        }
        None
    }
}
