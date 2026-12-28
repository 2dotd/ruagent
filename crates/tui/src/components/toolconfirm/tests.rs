use ruagent_core::tools::{FunctionCall, ToolCall};
use ruagent_runtime::runtime::ResumeRequest;
use ruagent_tools::permissions;

use super::*;

fn key_press(ch: char) -> KeyPressMsg {
    KeyPressMsg::rune(ch)
}

#[test]
fn test_permission_helpers_delegate() {
    let call = ToolCall {
        function: FunctionCall {
            name: "shell".into(),
            arguments: r#"{"cmd":"ls -la"}"#.into(),
        },
        ..Default::default()
    };
    assert_eq!(
        permissions::build_permission_pattern(&call),
        build_permission_pattern(&call)
    );
    assert_eq!(
        permissions::always_allow_label("shell:cmd=ls*"),
        always_allow_label("shell:cmd=ls*")
    );
}

#[test]
fn test_options_help_uses_the_pattern() {
    let opts = options_help("shell:cmd=rm*");
    assert_eq!(opts.len(), 10);
    assert_eq!(
        opts,
        vec![
            "Y",
            "yes",
            "N",
            "no",
            "T",
            "always allow rm*",
            "B",
            "balanced",
            "A",
            "all tools"
        ]
    );
}

#[test]
fn test_decision_resume() {
    assert_eq!(ResumeRequest::approve(), Decision::Approve.resume("", ""));
    assert_eq!(
        ResumeRequest::approve_tool("shell:cmd=ls*"),
        Decision::ApproveTool.resume("shell:cmd=ls*", "")
    );
    assert_eq!(
        ResumeRequest::approve_balanced(),
        Decision::ApproveBalanced.resume("", "")
    );
    assert_eq!(
        ResumeRequest::approve_autonomous(),
        Decision::ApproveSession.resume("", "")
    );
    assert_eq!(
        ResumeRequest::reject("too risky"),
        Decision::Reject.resume("", "too risky")
    );
}

#[test]
fn test_rejection_reasons_are_stable() {
    let reasons = rejection_reasons();
    assert_eq!(reasons.len(), 4);
    let mut ids = Vec::with_capacity(reasons.len());
    for r in &reasons {
        assert!(!r.label.is_empty());
        assert!(!r.value.is_empty());
        ids.push(r.id);
    }
    assert_eq!(ids, vec!["bad_args", "wrong_tool", "unsafe", "clarify"]);
}

#[test]
fn test_key_map_decision_for() {
    let key_map = default_key_map();
    for (key, decision) in [
        ('y', Decision::Approve),
        ('Y', Decision::Approve),
        ('n', Decision::Reject),
        ('N', Decision::Reject),
        ('t', Decision::ApproveTool),
        ('T', Decision::ApproveTool),
        ('a', Decision::ApproveSession),
        ('A', Decision::ApproveSession),
    ] {
        assert_eq!(
            key_map.decision_for(&key_press(key)),
            Some(decision),
            "key {key:?}"
        );
    }
    assert_eq!(key_map.decision_for(&key_press('x')), None);
}

#[test]
fn test_decision_for_action() {
    for (i, want) in [
        Decision::Approve,
        Decision::Reject,
        Decision::ApproveTool,
        Decision::ApproveBalanced,
        Decision::ApproveSession,
    ]
    .into_iter()
    .enumerate()
    {
        let action = &ACTION_KEYS[i..i + 1];
        assert_eq!(decision_for_action(action), Some(want), "action {action:?}");
    }
    assert_eq!(decision_for_action("x"), None);
}
