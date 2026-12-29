//! Port of `docker-agent/pkg/tui/dialog/base.go`.

use ruagent_runtime::runtime::resume::ElicitationAction;
use serde_json::{Map, Value};

use crate::dialog::common::base;
use crate::dialog::common::dialog::{self, CloseDialogMsg};
use crate::messages::ElicitationResponseMsg;
use crate::tea::{self, Cmd};

pub use base::{
    content_end_row, content_start_row, default_confirm_key_map, handle_confirm_keys, handle_quit,
    help_keys_width, render_group_separator, render_help, render_help_keys, render_separator,
    render_title, BaseDialog, ConfirmKeyMap, Content,
};
pub use dialog::center_position;

pub fn new_content(content_width: i32) -> Content {
    Content::new(content_width)
}

/// `CloseWithElicitationResponse` closes the dialog and sends an elicitation
/// response.
pub fn close_with_elicitation_response(
    action: ElicitationAction,
    content: Map<String, Value>,
    elicitation_id: &str,
) -> Cmd {
    tea::sequence(vec![
        Cmd::msg(CloseDialogMsg {
            elicitation_id: elicitation_id.to_string(),
        }),
        Cmd::msg(ElicitationResponseMsg {
            action,
            content,
            elicitation_id: elicitation_id.to_string(),
        }),
    ])
}

/// `closeDialogCmd` from `picker.go`; shared by every picker dialog.
pub(crate) fn close_dialog_cmd() -> Cmd {
    Cmd::msg(CloseDialogMsg::default())
}
