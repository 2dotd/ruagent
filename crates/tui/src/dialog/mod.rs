//! Port of `docker-agent/pkg/tui/dialog`.

mod attention;
pub mod common;
#[allow(clippy::module_inception)]
mod dialog;
mod effort_picker;
mod elicitation;
mod exit_confirmation;
mod interrupt_confirmation;
pub mod internal;
mod max_iterations;
mod oauth_authorization;
mod readonly_scroll_dialog;
mod skills;
mod snapshot;
pub mod toolconfirmation;
mod tour_offer;
mod url_elicitation;

pub mod base;

pub use attention::{new_attention_dialog, new_attention_dialog_with_meta};
pub use dialog::{
    new, new_with_animation, uses_native_text_selection, BroadcastMsg, CloseLoginDialogMsg,
    CloseLogoutDialogMsg, ClosePlanDetailMsg, Manager,
};
pub use effort_picker::new_effort_picker_dialog;
pub use elicitation::{new_elicitation_dialog, ElicitationDialog};
pub use exit_confirmation::{new_exit_confirmation_dialog, ExitConfirmedMsg};
pub use interrupt_confirmation::{
    new_interrupt_confirmation_dialog, InterruptConfirmedMsg,
};
pub use max_iterations::new_max_iterations_dialog;
pub use oauth_authorization::{new_oauth_authorization_dialog, ElicitationResponder};
pub use skills::new_skills_dialog;
pub use snapshot::new_snapshots_dialog;
pub use tour_offer::{new_tour_offer_dialog, TourOfferChoice, TourOfferResultMsg};
pub use url_elicitation::{new_url_elicitation_dialog, UrlElicitationDialog};
