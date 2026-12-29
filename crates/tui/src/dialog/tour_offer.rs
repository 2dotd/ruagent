//! Port of `docker-agent/pkg/tui/dialog/tour_offer.go`.

use crate::bubbles::key::{self, Binding};
use crate::core::layout::{Model, Sizeable};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

use super::base::{BaseDialog, Content};
use super::common::base::style_with_width;
use super::common::dialog::{CloseDialogMsg, Dialog};

/// `TourOfferChoice` is the user's answer to the first-run tour offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TourOfferChoice {
    /// Starts the tour now.
    Accepted,
    /// Declines for this run; the offer may be shown again.
    Later,
    /// Declines permanently.
    Never,
}

/// `TourOfferResultMsg` reports the user's choice on the tour offer dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TourOfferResultMsg {
    pub choice: TourOfferChoice,
}

#[derive(Debug, Clone)]
struct TourOfferKeyMap {
    yes: Binding,
    later: Binding,
    never: Binding,
}

pub(crate) struct TourOfferDialog {
    base: BaseDialog,
    key_map: TourOfferKeyMap,
    // Folds the first-run telemetry banner into the offer so the two never
    // stack.
    show_telemetry_notice: bool,
}

/// `NewTourOfferDialog` creates the first-run dialog offering the
/// getting-started tour.
pub fn new_tour_offer_dialog(show_telemetry_notice: bool) -> Box<dyn Dialog> {
    Box::new(TourOfferDialog {
        base: BaseDialog::new(),
        key_map: TourOfferKeyMap {
            yes: Binding::new().with_keys(&["enter", "y", "Y"]),
            later: Binding::new().with_keys(&["n", "N", "esc"]),
            never: Binding::new().with_keys(&["d", "D"]),
        },
        show_telemetry_notice,
    })
}

/// `tourOfferClose` closes the dialog and reports the user's choice.
fn tour_offer_close(choice: TourOfferChoice) -> Cmd {
    tea::sequence(vec![
        Cmd::msg(CloseDialogMsg::default()),
        Cmd::msg(TourOfferResultMsg { choice }),
    ])
}

impl TourOfferDialog {
    fn update_dialog(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.base.set_size(ws.width as i32, ws.height as i32);
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            if key::matches(key, &[&self.key_map.yes]) {
                return tour_offer_close(TourOfferChoice::Accepted);
            }
            if key::matches(key, &[&self.key_map.never]) {
                return tour_offer_close(TourOfferChoice::Never);
            }
            if key::matches(key, &[&self.key_map.later]) {
                return tour_offer_close(TourOfferChoice::Later);
            }
        }
        Cmd::none()
    }

    fn view_dialog(&self) -> String {
        let st = styles::current();
        let dialog_width = self.base.compute_dialog_width(50, 46, 60);
        let content_width = self.base.content_width(dialog_width, 2);

        let mut content = Content::new(content_width);
        content
            .add_title("Welcome to docker agent 👋")
            .add_separator()
            .add_space()
            .add_content(
                &style_with_width(st.base_style.clone(), content_width).render(
                    "First time here? Learn docker agent by doing: a hands-on tour, right in \
                     this chat. Takes two minutes, Esc leaves anytime.",
                ),
            );

        if self.show_telemetry_notice {
            content.add_space().add_content(
                &style_with_width(st.muted_style.clone(), content_width).render(
                    "Anonymous usage data helps improve docker agent. Opt out with \
                     TELEMETRY_ENABLED=false.",
                ),
            );
        }

        content.add_space().add_help_keys(&[
            "↵".to_string(),
            "take the tour".to_string(),
            "N".to_string(),
            "not now".to_string(),
            "D".to_string(),
            "never".to_string(),
        ]);
        let body = content.build();

        style_with_width(st.dialog_style.clone(), dialog_width)
            .padding(&[1, 2])
            .render(&body)
    }
}

impl Sizeable for TourOfferDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for TourOfferDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.update_dialog(msg)
    }

    fn view(&mut self) -> String {
        self.view_dialog()
    }
}

impl Dialog for TourOfferDialog {
    fn position(&mut self) -> (i32, i32) {
        let view = self.view_dialog();
        self.base.center_dialog(&view)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
#[path = "tour_offer_test.rs"]
mod tour_offer_test;
