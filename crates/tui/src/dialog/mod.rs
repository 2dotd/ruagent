//! Port of `docker-agent/pkg/tui/dialog`.

mod attention;
mod command_palette;
pub mod common;
mod cost;
#[allow(clippy::module_inception)]
mod dialog;
mod effort_picker;
mod elicitation;
mod exit_confirmation;
mod help;
mod help_search;
mod interrupt_confirmation;
pub mod internal;
mod max_iterations;
mod mcp_prompt_input;
mod oauth_authorization;
mod permissions;
mod picker;
mod readonly_scroll_dialog;
mod side_query;
mod skills;
mod snapshot;
mod theme_picker;
#[cfg(test)]
mod theme_refresh_test;
pub mod toolconfirmation;
mod tools;
mod tour_offer;
mod url_elicitation;

pub mod base;

pub use attention::{new_attention_dialog, new_attention_dialog_with_meta};
pub use command_palette::{is_command_palette, new_command_palette_dialog};
pub use cost::new_cost_dialog;
pub use dialog::{
    new, new_with_animation, uses_native_text_selection, BroadcastMsg, CloseLoginDialogMsg,
    CloseLogoutDialogMsg, ClosePlanDetailMsg, Manager,
};
pub use effort_picker::new_effort_picker_dialog;
pub use elicitation::{new_elicitation_dialog, ElicitationDialog};
pub use exit_confirmation::{new_exit_confirmation_dialog, ExitConfirmedMsg};
pub use help::{context_help, is_help_dialog, new_help_dialog, HelpSection};
pub use interrupt_confirmation::{
    new_interrupt_confirmation_dialog, InterruptConfirmedMsg,
};
pub use max_iterations::new_max_iterations_dialog;
pub use mcp_prompt_input::{new_mcp_prompt_input_dialog, McpPromptInputDialog};
pub use oauth_authorization::{new_oauth_authorization_dialog, ElicitationResponder};
pub use permissions::new_permissions_dialog;
pub use side_query::{new_side_query_dialog, SideQueryRunner, SideQueryUpdateMsg};
pub use skills::new_skills_dialog;
pub use snapshot::new_snapshots_dialog;
pub use theme_picker::{new_theme_picker_dialog, ThemeChoice};
pub use tools::new_tools_dialog;
pub use tour_offer::{new_tour_offer_dialog, TourOfferChoice, TourOfferResultMsg};
pub use url_elicitation::{new_url_elicitation_dialog, UrlElicitationDialog};
