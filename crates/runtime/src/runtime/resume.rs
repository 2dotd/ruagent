//! Port of docker-agent `pkg/runtime/resume.go` + `runtime/toolexec`
//! `ResumeRequest`/`ResumeType`, and `pkg/tools/elicitation.go` actions.

use serde::{Deserialize, Serialize};

/// Go `toolexec.ResumeType` (wire strings identical, legacy verbs accepted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResumeType {
    #[serde(rename = "approve")]
    Approve,
    #[serde(
        rename = "approve-balanced",
        alias = "approve-safe",
        alias = "approve-safer"
    )]
    ApproveBalanced,
    #[serde(rename = "approve-autonomous", alias = "approve-session")]
    ApproveAutonomous,
    #[serde(rename = "approve-tool")]
    ApproveTool,
    #[serde(rename = "reject")]
    Reject,
}

impl ResumeType {
    /// Go `NormalizeResumeType`.
    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(s.into())).ok()
    }
    pub fn is_approval(self) -> bool {
        !matches!(self, ResumeType::Reject)
    }
}

/// Go `toolexec.ResumeRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRequest {
    pub kind: ResumeType,
    /// Optional; primarily used with `Reject`.
    pub reason: String,
    /// Optional; used with `ApproveTool`.
    pub tool_name: String,
}

impl ResumeRequest {
    fn of(kind: ResumeType) -> Self {
        Self {
            kind,
            reason: String::new(),
            tool_name: String::new(),
        }
    }
    pub fn approve() -> Self {
        Self::of(ResumeType::Approve)
    }
    pub fn approve_balanced() -> Self {
        Self::of(ResumeType::ApproveBalanced)
    }
    pub fn approve_autonomous() -> Self {
        Self::of(ResumeType::ApproveAutonomous)
    }
    pub fn approve_tool(tool_name: impl Into<String>) -> Self {
        Self {
            tool_name: tool_name.into(),
            ..Self::of(ResumeType::ApproveTool)
        }
    }
    pub fn reject(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            ..Self::of(ResumeType::Reject)
        }
    }
}

/// Go `tools.ElicitationAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ElicitationAction {
    Accept,
    Decline,
    Cancel,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_type_wire_and_legacy() {
        for (s, t) in [
            ("approve", ResumeType::Approve),
            ("approve-balanced", ResumeType::ApproveBalanced),
            ("approve-safe", ResumeType::ApproveBalanced),
            ("approve-safer", ResumeType::ApproveBalanced),
            ("approve-autonomous", ResumeType::ApproveAutonomous),
            ("approve-session", ResumeType::ApproveAutonomous),
            ("approve-tool", ResumeType::ApproveTool),
            ("reject", ResumeType::Reject),
        ] {
            assert_eq!(ResumeType::parse(s), Some(t), "{s}");
        }
        assert_eq!(ResumeType::parse("bogus"), None);
        assert_eq!(
            serde_json::to_string(&ResumeType::ApproveBalanced).unwrap(),
            "\"approve-balanced\""
        );
        assert!(!ResumeType::Reject.is_approval());
        assert_eq!(ResumeRequest::approve_tool("shell").tool_name, "shell");
        assert_eq!(
            serde_json::to_string(&ElicitationAction::Decline).unwrap(),
            "\"decline\""
        );
    }
}
