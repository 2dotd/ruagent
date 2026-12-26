//! Ports of `transfertask/transfertask_test.go`.
//!
//! Deviation: Go's `renderCard` passes a nil session state; Rust uses
//! `StaticSessionState::default()` (the `Arc` receiver is never nil —
//! Deviation 24 precedent).

use std::sync::{Arc, Mutex};

use regex::Regex;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_tools::builtin::transfertask::TOOL_NAME_TRANSFER_TASK;

use crate::ansi;
use crate::animation::Runtime;
use crate::components::tool::transfertask;
use crate::service::{SessionStateReader, StaticSessionState};
use crate::types::{tool_call_message, Message, ToolStatus};

// spinnerGlyph is the first frame of the shared braille spinner. An
// in-flight delegation must show it instead of a success/error glyph.
const SPINNER_GLYPH: &str = "⠋";

fn transfer_message(status: ToolStatus) -> Message {
    tool_call_message(
        "root",
        ToolCall {
            function: FunctionCall {
                name: TOOL_NAME_TRANSFER_TASK.into(),
                arguments:
                    r#"{"agent":"researcher","task":"Investigate the flaky test"}"#.into(),
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_TRANSFER_TASK.into(),
            ..Default::default()
        },
        status,
    )
}

fn render_card(status: ToolStatus) -> String {
    let msg: Arc<Mutex<Message>> = Arc::new(Mutex::new(transfer_message(status)));
    let mut view = transfertask::new(
        Runtime::new(),
        msg,
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    view.set_size(80, 1);
    ansi::strip(&view.view())
}

/// `TestTransferTaskCard_StatusIcon`: a running or pending delegation
/// animates the spinner (never showing a premature ✓), while
/// completed/error terminal states show ✓/✗. The parent→child header
/// and the task text must render in every state.
#[test]
fn test_transfer_task_card_status_icon() {
    struct Case {
        name: &'static str,
        status: ToolStatus,
        want: &'static str,
        not_want: &'static [&'static str],
    }
    let cases = [
        Case {
            name: "running animates spinner",
            status: ToolStatus::Running,
            want: SPINNER_GLYPH,
            not_want: &["✓", "✗"],
        },
        Case {
            name: "pending animates spinner",
            status: ToolStatus::Pending,
            want: SPINNER_GLYPH,
            not_want: &["✓", "✗"],
        },
        Case {
            name: "completed shows check",
            status: ToolStatus::Completed,
            want: "✓",
            not_want: &[SPINNER_GLYPH, "✗"],
        },
        Case {
            name: "error shows cross",
            status: ToolStatus::Error,
            want: "✗",
            not_want: &[SPINNER_GLYPH, "✓"],
        },
    ];

    let header_re = Regex::new(r"root\s+calls\s+researcher").unwrap();

    for tc in cases {
        let out = render_card(tc.status);
        assert!(
            header_re.is_match(&out),
            "{}: header should name parent and child agents",
            tc.name
        );
        assert!(
            out.contains("Investigate the flaky test"),
            "{}: task text should always render",
            tc.name
        );
        assert!(
            out.contains(tc.want),
            "{}: expected status glyph missing",
            tc.name
        );
        for glyph in tc.not_want {
            assert!(
                !out.contains(glyph),
                "{}: unexpected glyph {glyph:?} present",
                tc.name
            );
        }
    }
}

/// `TestTransferTaskFallsBackToToolHeaderWhenArgumentsCannotParse`.
#[test]
fn test_transfer_task_falls_back_to_tool_header_when_arguments_cannot_parse() {
    let msg: Arc<Mutex<Message>> = Arc::new(Mutex::new(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".into(),
            function: FunctionCall {
                name: TOOL_NAME_TRANSFER_TASK.into(),
                arguments: r#"{"agent":#"#.into(),
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_TRANSFER_TASK.into(),
            ..Default::default()
        },
        ToolStatus::Pending,
    )));

    let mut view = transfertask::new(
        Runtime::new(),
        msg,
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    view.set_size(80, 0);

    assert!(
        ansi::strip(&view.view()).contains(TOOL_NAME_TRANSFER_TASK),
        "the unparseable-arguments view falls back to the tool header"
    );
}

/// `TestTransferTaskCard_IconWidthIsStable`: the icon stays a single
/// glyph with no elapsed-time suffix, so the wrapped task text keeps
/// the same indent across statuses.
#[test]
fn test_transfer_task_card_icon_width_is_stable() {
    let task_column = |status: ToolStatus| -> isize {
        // Layout is "header\n\n<icon> task", so the task block is the
        // 3rd part.
        let out = render_card(status);
        let parts: Vec<&str> = out.splitn(3, '\n').collect();
        parts
            .last()
            .expect("rendered card has at least one line")
            .find("Investigate")
            .map(|i| i as isize)
            .expect("task text should be indented past the icon")
    };

    let running = task_column(ToolStatus::Running);
    assert!(running > 0, "task text should be indented past the icon");
    assert_eq!(running, task_column(ToolStatus::Pending));
    assert_eq!(running, task_column(ToolStatus::Completed));
    assert_eq!(running, task_column(ToolStatus::Error));
}
