//! Port of `safer_shell_test.go`.

use ruagent_support::safety::{
    BACKGROUND_JOB_TOOL_NAME, META_BLAST_RADIUS, META_REASON, META_SAFETY_LABEL, SHELL_TOOL_NAME,
};
use serde_json::json;

use super::support::*;
use crate::builtins::safer_shell::safer_shell;
use crate::types::{EventType, Input, Output};

fn pre_tool(tool: &str, tool_input: serde_json::Value) -> Input {
    Input {
        hook_event_name: EventType::PRE_TOOL_USE,
        tool_name: tool.into(),
        tool_input: obj(tool_input),
        ..Default::default()
    }
}

fn run(input: &Input) -> Option<Output> {
    safer_shell(&ctx(), input, &[]).unwrap()
}

fn label(out: Option<Output>) -> String {
    out.unwrap().hook_specific_output.unwrap().metadata.unwrap()[META_SAFETY_LABEL].clone()
}

#[test]
fn safer_shell_labels_without_verdict() {
    for (name, cmd, safety_label, blast_radius) in [
        ("destructive", "rm -rf /tmp/foo", "destructive", "high"),
        ("safe", "git status", "safe", "safe"),
        ("unknown", "./deploy.sh", "unknown", "unknown"),
    ] {
        let out = run(&pre_tool(SHELL_TOOL_NAME, json!({"cmd": cmd}))).unwrap_or_else(|| panic!("{name}"));
        let hso = out.hook_specific_output.unwrap();
        assert!(
            hso.permission_decision.is_empty(),
            "{name}: labeller must not emit a permission decision"
        );
        let meta = hso.metadata.unwrap();
        assert_eq!(meta[META_SAFETY_LABEL], safety_label, "{name}");
        assert_eq!(meta[META_BLAST_RADIUS], blast_radius, "{name}");
        if safety_label != "unknown" {
            assert!(!meta[META_REASON].is_empty(), "{name}");
        }
    }
}

#[test]
fn safer_shell_accepts_command_alias_key() {
    let out = run(&pre_tool(SHELL_TOOL_NAME, json!({"command": "rm -rf /tmp/x"})));
    assert_eq!(label(out), "destructive");
}

#[test]
fn safer_shell_labels_background_job_command() {
    let out = run(&pre_tool(BACKGROUND_JOB_TOOL_NAME, json!({"cmd": "rm -rf /tmp/x"})));
    assert_eq!(label(out), "destructive");
}

#[test]
fn safer_shell_no_op_for_non_shell_tool() {
    assert!(run(&pre_tool("read_file", json!({"path": "/tmp/x"}))).is_none());
}

#[test]
fn safer_shell_no_op_under_wrong_event() {
    let mut input = pre_tool(SHELL_TOOL_NAME, json!({"cmd": "rm -rf /"}));
    input.hook_event_name = EventType::POST_TOOL_USE;
    assert!(run(&input).is_none());
}

// Go `TestSaferShell_NilInputIsNoOp`: a nil *Input is not representable;
// the empty input (no event) is the closest equivalent.
#[test]
fn safer_shell_nil_input_is_no_op() {
    assert!(run(&Input::default()).is_none());
}

#[test]
fn safer_shell_missing_command_labels_unknown() {
    let out = run(&pre_tool(SHELL_TOOL_NAME, json!({})));
    assert_eq!(label(out), "unknown");
}
