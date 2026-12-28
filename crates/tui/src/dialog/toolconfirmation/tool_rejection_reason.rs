//! Port of `docker-agent/pkg/tui/dialog/toolconfirmation/tool_rejection_reason.go`.

use crate::components::toolconfirm;
use crate::dialog::common::dialog::Dialog;
use crate::dialog::common::multi_choice::{
    new_multi_choice_dialog, MultiChoiceConfig, MultiChoiceOption, MultiChoiceResult,
};

use super::tool_confirmation::RuntimeResumeMsg;

/// Unique identifier for the tool rejection reason dialog.
pub const TOOL_REJECTION_DIALOG_ID: &str = "tool-rejection-reason";

fn tool_rejection_options() -> Vec<MultiChoiceOption> {
    toolconfirm::rejection_reasons()
        .into_iter()
        .map(|r| MultiChoiceOption {
            id: r.id.to_string(),
            label: r.label.to_string(),
            value: r.value.to_string(),
        })
        .collect()
}

pub fn new_tool_rejection_reason_dialog() -> Box<dyn Dialog> {
    new_multi_choice_dialog(MultiChoiceConfig {
        dialog_id: TOOL_REJECTION_DIALOG_ID.to_string(),
        title: "Why reject this tool call?".to_string(),
        options: tool_rejection_options(),
        allow_custom: true,
        allow_secondary: true,
        secondary_label: "Skip".to_string(),
        primary_label: "Reject".to_string(),
        custom_placeholder: "Other reason...".to_string(),
    })
}

pub fn handle_tool_rejection_result(result: MultiChoiceResult) -> Option<RuntimeResumeMsg> {
    if result.is_cancelled {
        return None;
    }
    let reason = if result.is_skipped {
        String::new()
    } else {
        result.value
    };
    Some(RuntimeResumeMsg {
        request: toolconfirm::Decision::Reject.resume("", &reason),
    })
}
