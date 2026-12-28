//! Port of `docker-agent/pkg/tui/dialog/toolconfirmation`.

mod scroll_view;
mod tool_confirmation;
mod tool_rejection_reason;

#[cfg(test)]
mod test_support;

pub use tool_confirmation::{
    new_tool_confirmation_dialog, ConfirmationSessionState, Response, RuntimeResumeMsg,
    ToolCallConfirmationEvent,
};
pub use tool_rejection_reason::{
    handle_tool_rejection_result, new_tool_rejection_reason_dialog, TOOL_REJECTION_DIALOG_ID,
};
