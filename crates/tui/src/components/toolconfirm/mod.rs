//! Port of `docker-agent/pkg/tui/components/toolconfirm`:
//! tool-confirmation policy shared by the dialog and embedders: the decision
//! set and its runtime resume semantics, the "always allow" permission-pattern
//! construction, key bindings, and user-facing strings.

use ruagent_core::tools::ToolCall;
use ruagent_runtime::runtime::ResumeRequest;
use ruagent_tools::permissions;

use crate::bubbles::key::{self, Binding};
use crate::tea::KeyPressMsg;

pub const TITLE: &str = "Tool Confirmation";
pub const QUESTION: &str = "Do you want to allow this tool call?";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approve,
    ApproveTool,
    ApproveBalanced,
    ApproveSession,
    Reject,
}

impl Decision {
    pub fn resume(self, pattern: &str, reason: &str) -> ResumeRequest {
        match self {
            Decision::ApproveTool => ResumeRequest::approve_tool(pattern),
            Decision::ApproveBalanced => ResumeRequest::approve_balanced(),
            Decision::ApproveSession => ResumeRequest::approve_autonomous(),
            Decision::Reject => ResumeRequest::reject(reason),
            Decision::Approve => ResumeRequest::approve(),
        }
    }
}

pub fn build_permission_pattern(call: &ToolCall) -> String {
    permissions::build_permission_pattern(call)
}

pub fn always_allow_label(pattern: &str) -> String {
    permissions::always_allow_label(pattern)
}

pub const ACTION_KEYS: &str = "YNTBA";

pub fn decision_for_action(action: &str) -> Option<Decision> {
    Some(match action {
        "Y" => Decision::Approve,
        "N" => Decision::Reject,
        "T" => Decision::ApproveTool,
        "B" => Decision::ApproveBalanced,
        "A" => Decision::ApproveSession,
        _ => return None,
    })
}

pub fn options_help(pattern: &str) -> Vec<String> {
    vec![
        "Y".into(),
        "yes".into(),
        "N".into(),
        "no".into(),
        "T".into(),
        always_allow_label(pattern),
        "B".into(),
        "balanced".into(),
        "A".into(),
        "all tools".into(),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMap {
    pub yes: Binding,
    pub no: Binding,
    pub all: Binding,
    pub balanced: Binding,
    pub this_tool: Binding,
}

impl KeyMap {
    pub fn decision_for(&self, msg: &KeyPressMsg) -> Option<Decision> {
        if key::matches(msg, &[&self.yes]) {
            Some(Decision::Approve)
        } else if key::matches(msg, &[&self.no]) {
            Some(Decision::Reject)
        } else if key::matches(msg, &[&self.this_tool]) {
            Some(Decision::ApproveTool)
        } else if key::matches(msg, &[&self.balanced]) {
            Some(Decision::ApproveBalanced)
        } else if key::matches(msg, &[&self.all]) {
            Some(Decision::ApproveSession)
        } else {
            None
        }
    }
}

impl Default for KeyMap {
    fn default() -> Self {
        default_key_map()
    }
}

pub fn default_key_map() -> KeyMap {
    KeyMap {
        yes: Binding::new()
            .with_keys(&["y", "Y"])
            .with_help("Y", "approve"),
        no: Binding::new()
            .with_keys(&["n", "N"])
            .with_help("N", "reject"),
        all: Binding::new()
            .with_keys(&["a", "A"])
            .with_help("A", "approve all"),
        balanced: Binding::new()
            .with_keys(&["b", "B"])
            .with_help("B", "auto-approve safe"),
        this_tool: Binding::new()
            .with_keys(&["t", "T"])
            .with_help("T", "always allow this tool"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RejectionReason {
    pub id: &'static str,
    pub label: &'static str,
    pub value: &'static str,
}

pub fn rejection_reasons() -> Vec<RejectionReason> {
    vec![
        RejectionReason {
            id: "bad_args",
            label: "Bad arguments",
            value: "The arguments provided are incorrect or invalid.",
        },
        RejectionReason {
            id: "wrong_tool",
            label: "Wrong tool",
            value: "This is the wrong tool for this task.",
        },
        RejectionReason {
            id: "unsafe",
            label: "Unsafe",
            value: "This action could be unsafe or destructive.",
        },
        RejectionReason {
            id: "clarify",
            label: "Clarify first",
            value: "Please clarify what you're trying to accomplish.",
        },
    ]
}

#[cfg(test)]
mod tests;
