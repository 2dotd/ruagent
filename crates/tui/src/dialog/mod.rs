//! Port of `docker-agent/pkg/tui/dialog`.

mod agent_details;
mod attachment_preview;
mod attention;
mod command_palette;
pub mod common;
mod context;
mod cost;
#[allow(clippy::module_inception)]
mod dialog;
mod effort_picker;
mod elicitation;
mod exit_confirmation;
mod file_picker;
mod help;
mod help_search;
mod interrupt_confirmation;
pub mod internal;
mod login;
#[cfg(test)]
mod login_test;
mod logout;
#[cfg(test)]
mod logout_test;
mod max_iterations;
mod mcp_prompt_input;
mod model_picker;
mod oauth_authorization;
mod permissions;
mod picker;
mod plan_browser;
mod plan_detail;
mod readonly_scroll_dialog;
mod session_browser;
mod settings;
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
mod working_dir_picker;

pub mod base;

pub use agent_details::{
    new_agent_details_dialog, AgentCommandInfo, AgentConfigInfo, ExecutionCapabilities,
    ToolsetDetail, ToolsetState,
};
pub use attachment_preview::{new_attachment_preview_dialog, ATTACHMENT_PREVIEW_LAYER_ID};
pub use attention::{new_attention_dialog, new_attention_dialog_with_meta};
pub use command_palette::{is_command_palette, new_command_palette_dialog};
pub use context::{
    new_context_dialog, ContextBreakdown, ContextCategory, ContextFile, LiveSession,
};
pub use cost::new_cost_dialog;
pub use dialog::{
    new, new_with_animation, uses_native_text_selection, BroadcastMsg, CloseLoginDialogMsg,
    CloseLogoutDialogMsg, ClosePlanDetailMsg, Manager,
};
pub use effort_picker::new_effort_picker_dialog;
pub use elicitation::{new_elicitation_dialog, ElicitationDialog};
pub use exit_confirmation::{new_exit_confirmation_dialog, ExitConfirmedMsg};
pub use file_picker::new_file_picker_dialog;
pub use help::{context_help, is_help_dialog, new_help_dialog, HelpSection};
pub use interrupt_confirmation::{
    new_interrupt_confirmation_dialog, InterruptConfirmedMsg,
};
pub use login::{
    discard_auth_dialog, is_auth_dialog, is_login_dialog, new_login_dialog,
    set_auth_discard_command, with_login_clipboard_writer, with_login_success_command, AuthError,
    LoginDialogOption, LoginFlow, LoginOutcome, LoginProvider, LoginStatus,
};
pub use logout::{
    is_logout_dialog, new_logout_dialog, with_logout_success_command, LogoutDialogOption,
};
pub use max_iterations::new_max_iterations_dialog;
pub use mcp_prompt_input::{new_mcp_prompt_input_dialog, McpPromptInputDialog};
pub use model_picker::{
    matches_model_picker_origin, new_model_picker_dialog, new_model_picker_dialog_with_query,
};
pub use oauth_authorization::{new_oauth_authorization_dialog, ElicitationResponder};
pub use permissions::new_permissions_dialog;
pub use plan_browser::{
    is_plan_browser, is_plan_dialog, new_plan_browser_dialog, PlanBrowserDataMsg,
    PlanDetailDataMsg,
};
pub use plan_detail::new_plan_detail_dialog;
pub use self::settings::new_settings_dialog;
pub use session_browser::new_session_browser_dialog;
pub use side_query::{new_side_query_dialog, SideQueryRunner, SideQueryUpdateMsg};
pub use skills::new_skills_dialog;
pub use snapshot::new_snapshots_dialog;
pub use theme_picker::{new_theme_picker_dialog, ThemeChoice};
pub use tools::new_tools_dialog;
pub use tour_offer::{new_tour_offer_dialog, TourOfferChoice, TourOfferResultMsg};
pub use url_elicitation::{new_url_elicitation_dialog, UrlElicitationDialog};
pub use working_dir_picker::new_working_dir_picker_dialog;
