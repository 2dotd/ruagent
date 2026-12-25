//! Ports of `pkg/tui/types/types_test.go`
//! (`TestSetToolStatusRecordsExecutionTimes`,
//! `TestSetToolStatusWithoutExecutionHasNoDuration`) plus edge-case
//! coverage for the constructors and the live-output cap.

use std::time::Duration;

use ruagent_core::tools::ToolCall;

use super::*;

/// `TestSetToolStatusRecordsExecutionTimes`, 1:1.
#[test]
fn set_tool_status_records_execution_times() {
    for terminal in [ToolStatus::Completed, ToolStatus::Error] {
        let mut msg = Message::default();
        msg.set_tool_status(ToolStatus::Pending);
        assert!(msg.started_at.is_none());
        assert!(msg.finished_at.is_none());
        msg.set_tool_status(ToolStatus::Running);
        let started = msg.started_at.expect("started_at set");
        msg.set_tool_status(ToolStatus::Running);
        // Re-entering Running keeps the original stamp (Go: assert.Same).
        assert_eq!(msg.started_at, Some(started));
        msg.set_tool_status(terminal);
        let finished = msg.finished_at.expect("finished_at set");
        assert!(finished >= started, "finished not before started");
        msg.set_tool_status(terminal);
        // Re-entering the terminal status keeps the original stamp.
        assert_eq!(msg.finished_at, Some(finished));
        // Go: assert.WithinDuration(time.Now(), *finished, time.Second).
        assert!(
            finished.elapsed().expect("clock did not step back") < Duration::from_secs(1),
            "finished is recent"
        );
    }
}

/// `TestSetToolStatusWithoutExecutionHasNoDuration`, 1:1.
#[test]
fn set_tool_status_without_execution_has_no_duration() {
    for status in [ToolStatus::Completed, ToolStatus::Error] {
        let mut msg = Message::default();
        msg.set_tool_status(status);
        assert!(msg.started_at.is_none());
        assert!(msg.finished_at.is_none());
    }
}

/// Non-terminal statuses never stamp; transitioning back to Pending after
/// Running leaves both stamps in place (Go only ever stamps, never clears).
#[test]
fn set_tool_status_pending_after_running_keeps_stamps() {
    let mut msg = Message::default();
    msg.set_tool_status(ToolStatus::Running);
    let started = msg.started_at.unwrap();
    msg.set_tool_status(ToolStatus::Confirmation);
    assert_eq!(msg.started_at, Some(started));
    assert!(msg.finished_at.is_none());
    msg.set_tool_status(ToolStatus::Pending);
    assert_eq!(msg.started_at, Some(started));
    assert!(msg.finished_at.is_none());
}

/// Every content-bearing constructor replaces tabs with four spaces; the
/// spinner and the agent-return connectors do not.
#[test]
fn constructors_expand_tabs() {
    let tab = "a\tb";
    for msg in [
        agent(MessageType::Assistant, "x", tab),
        shell_output(tab),
        error(tab),
        user(tab),
        welcome(tab),
        loading(tab),
    ] {
        assert_eq!(msg.content, "a    b", "{:?}", msg.kind);
    }
    // spinner_labeled and agent_return pass content through untouched.
    assert_eq!(spinner_labeled("root", tab).content, tab);
    assert_eq!(agent_return("child", tab).content, tab);
}

/// Constructor field mapping (type, sender, content) and the empty
/// constructors.
#[test]
fn constructors_set_fields() {
    let m = agent(MessageType::Assistant, "worker", "hi");
    assert_eq!(m.kind, MessageType::Assistant);
    assert_eq!(m.sender, "worker");
    assert_eq!(m.content, "hi");
    assert_eq!(m.session_id, "");
    assert_eq!(m.message_id, "");

    assert_eq!(spinner().kind, MessageType::Spinner);
    assert_eq!(spinner().content, "");
    let s = spinner_labeled("root", "root → x");
    assert_eq!(s.kind, MessageType::Spinner);
    assert_eq!(s.sender, "root");
    assert_eq!(s.content, "root → x");

    assert_eq!(cancelled().kind, MessageType::Cancelled);

    let r = agent_return("child", "root");
    assert_eq!(r.kind, MessageType::AgentReturn);
    assert_eq!(r.sender, "child");
    assert_eq!(r.content, "root");

    assert_eq!(error("boom").kind, MessageType::Error);
    assert_eq!(user("hi").kind, MessageType::User);
    assert_eq!(welcome("welcome").kind, MessageType::Welcome);
    assert_eq!(loading("working").kind, MessageType::Loading);
    assert_eq!(shell_output("out").kind, MessageType::ShellOutput);
}

/// `tool_call_message` stamps the running timestamp when built Running.
#[test]
fn tool_call_message_stamps_status() {
    let call = ToolCall::function("call-1", "shell", "{}");
    let m = tool_call_message("root", call, Default::default(), ToolStatus::Running);
    assert_eq!(m.kind, MessageType::ToolCall);
    assert_eq!(m.sender, "root");
    assert_eq!(m.tool_call.id, "call-1");
    assert_eq!(m.tool_status, ToolStatus::Running);
    assert!(m.started_at.is_some());
    assert!(m.finished_at.is_none());

    let m = tool_call_message(
        "root",
        Default::default(),
        Default::default(),
        ToolStatus::Pending,
    );
    assert_eq!(m.tool_status, ToolStatus::Pending);
    assert!(m.started_at.is_none());
}

/// `append_tool_output`: empty output is a no-op; small appends accumulate
/// with tabs expanded; the cap keeps the tail behind the truncation label.
#[test]
fn append_tool_output_accumulates_and_caps() {
    let mut msg = Message::default();
    msg.append_tool_output("");
    assert_eq!(msg.content, "");

    msg.append_tool_output("line1\n");
    msg.append_tool_output("line2\n");
    assert_eq!(msg.content, "line1\nline2\n");
    // Tabs in appended output become four spaces.
    msg.append_tool_output("a\tb");
    assert_eq!(msg.content, "line1\nline2\na    b");

    // Overflow: label + the last MAX_LIVE_TOOL_OUTPUT_SIZE - len(label)
    // bytes of the combined output.
    let mut big = Message::default();
    let chunk = "x".repeat(10_000);
    for _ in 0..12 {
        big.append_tool_output(&chunk);
    }
    assert!(big.content.len() <= MAX_LIVE_TOOL_OUTPUT_SIZE);
    assert!(big.content.starts_with(LIVE_TOOL_OUTPUT_TRUNCATED_LABEL));
    let tail = &big.content[LIVE_TOOL_OUTPUT_TRUNCATED_LABEL.len()..];
    assert_eq!(
        tail.len(),
        MAX_LIVE_TOOL_OUTPUT_SIZE - LIVE_TOOL_OUTPUT_TRUNCATED_LABEL.len()
    );
    assert!(tail.chars().all(|c| c == 'x'));
}

/// The cap rounds the tail start forward to a char boundary: multibyte
/// output stays valid UTF-8 and within the size bound.
#[test]
fn append_tool_output_cap_respects_char_boundaries() {
    let mut msg = Message::default();
    // "é" is 2 bytes; fill past the cap with an odd split.
    let chunk = "é".repeat(60_000); // 120_000 bytes
    msg.append_tool_output(&chunk);
    assert!(msg.content.len() <= MAX_LIVE_TOOL_OUTPUT_SIZE);
    assert!(msg.content.starts_with(LIVE_TOOL_OUTPUT_TRUNCATED_LABEL));
    let tail = &msg.content[LIVE_TOOL_OUTPUT_TRUNCATED_LABEL.len()..];
    assert!(tail.chars().all(|c| c == 'é'));
    assert!(tail.len() <= MAX_LIVE_TOOL_OUTPUT_SIZE - LIVE_TOOL_OUTPUT_TRUNCATED_LABEL.len());
}

/// `AssistantMedia` defaults and the zero-ID "static" convention.
#[test]
fn assistant_media_defaults() {
    let m = AssistantMedia::default();
    assert_eq!(m.id, 0, "zero ID means static");
    assert_eq!(m.key, "");
    assert!(m.image.is_none());
    assert_eq!(m.fallback, "");

    let m = AssistantMedia {
        id: 7,
        key: "manifest-key".into(),
        image: Some(Inline {
            name: "gen".into(),
            ..Default::default()
        }),
        fallback: "a generated chart".into(),
    };
    assert_eq!(m.id, 7);
    assert_eq!(m.image.as_ref().unwrap().name, "gen");
}

/// Message defaults: zero-value kind is User (Go iota), status Pending.
#[test]
fn message_defaults_match_go_zero_value() {
    let m = Message::default();
    assert_eq!(m.kind, MessageType::User);
    assert_eq!(m.kind, MessageType::default());
    assert_eq!(m.tool_status, ToolStatus::Pending);
    assert_eq!(m.tool_status, ToolStatus::default());
    assert!(m.tool_result.is_none());
    assert!(m.images.is_empty());
    assert!(m.assistant_media.is_empty());
    assert!(m.session_position.is_none());
    assert!(!m.compact_only);
    assert!(!m.compact_work_tool);
    assert!(!m.hide_tool_progress);
}

/// The hover-action labels are exact (rendering widths matter).
#[test]
fn action_labels_are_exact() {
    assert_eq!(USER_MESSAGE_EDIT_LABEL, "✎ edit");
    assert_eq!(MESSAGE_COPY_LABEL, "⎘ copy");
    assert_eq!(ERROR_RETRY_LABEL, "↻ retry");
    assert_eq!(AGENT_RETURN_LABEL, "returned control to");
    assert_eq!(MESSAGE_ACTION_SEPARATOR, "  ");
    // Copy label and feedback label share a display width so the swap
    // never shifts the line.
    assert_eq!(
        MESSAGE_COPY_LABEL.chars().count(),
        COPIED_FEEDBACK_LABEL.chars().count()
    );
}

/// Timestamps are monotonic within one message (running before completion).
#[test]
fn timestamps_are_monotonic() {
    let mut msg = Message::default();
    msg.set_tool_status(ToolStatus::Running);
    let started = msg.started_at.unwrap();
    msg.set_tool_status(ToolStatus::Completed);
    let finished = msg.finished_at.unwrap();
    assert!(finished >= started);
}
