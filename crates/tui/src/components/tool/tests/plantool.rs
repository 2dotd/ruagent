//! Ports of `plantool/plantool_test.go`.

use std::sync::{Arc, Mutex};

use ruagent_core::tools::{FunctionCall, Tool, ToolAnnotations, ToolCall};

use crate::ansi;
use crate::animation::Runtime;
use crate::components::tool::plantool::{extract_name, extract_summary};
use crate::service::{SessionStateReader, StaticSessionState};
use crate::types::{Message, MessageType, ToolStatus};

fn plan_message(status: ToolStatus, args: &str, result: &str) -> Message {
    Message {
        kind: MessageType::ToolCall,
        tool_status: status,
        content: result.into(),
        tool_call: ToolCall {
            function: FunctionCall {
                name: "write_plan".into(),
                arguments: args.into(),
            },
            ..Default::default()
        },
        tool_definition: Tool {
            name: "write_plan".into(),
            annotations: ToolAnnotations {
                title: "Write Plan".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    }
}

fn render(msg: Message) -> String {
    let msg = Arc::new(Mutex::new(msg));
    let mut view = crate::components::tool::plantool::new(
        Runtime::new(),
        msg,
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    view.set_size(120, 1);
    ansi::strip(&view.view())
}

/// `TestPlanTool_SurfacesStatusAndTitle`: a completed plan call shows the
/// plan name (from args) and the status and title (from the result) next
/// to each other.
#[test]
fn test_plan_tool_surfaces_status_and_title() {
    let out = render(plan_message(
        ToolStatus::Completed,
        r#"{"name":"release","content":"body"}"#,
        r#"{"name":"release","title":"Release plan","status":"in-progress","revision":3}"#,
    ));

    assert!(out.contains("release"), "plan name should be shown");
    assert!(out.contains("Release plan"), "plan title should be surfaced");
    assert!(out.contains("in-progress"), "plan status should be surfaced");
    assert!(out.contains("rev 3"), "plan revision should be surfaced");
}

/// `TestPlanTool_StatusViewWithoutTitle` covers get_plan_status /
/// set_plan_status, whose lightweight result has a status and revision
/// but no title.
#[test]
fn test_plan_tool_status_view_without_title() {
    let out = render(plan_message(
        ToolStatus::Completed,
        r#"{"name":"release"}"#,
        r#"{"name":"release","status":"done","revision":5}"#,
    ));

    assert!(out.contains("done"));
    assert!(out.contains("rev 5"));
}

/// `TestPlanTool_ShowsConflictError`: a version conflict (or any error)
/// is surfaced verbatim, since that is what the reader must act on.
#[test]
fn test_plan_tool_shows_conflict_error() {
    let out = render(plan_message(
        ToolStatus::Error,
        r#"{"name":"release","content":"x","last_known_revision":1}"#,
        r#"version conflict on plan "release": last_known_revision 1 does not match current revision 4; re-read the plan and retry"#,
    ));

    assert!(out.contains("version conflict"));
    assert!(out.contains("release"));
}

/// `TestExtractName`.
#[test]
fn test_extract_name() {
    assert_eq!(extract_name(r#"{"name":"release","content":"x"}"#), "release");
    assert!(extract_name("not json").is_empty());
    assert!(extract_name(r#"{"other":"field"}"#).is_empty());
}

/// `TestExtractSummary`.
#[test]
fn test_extract_summary() {
    struct Case {
        name: &'static str,
        status: ToolStatus,
        result: &'static str,
        want: &'static str,
    }
    let cases = [
        Case {
            name: "full plan",
            status: ToolStatus::Completed,
            result: r#"{"title":"T","status":"draft","revision":2}"#,
            want: r#""T" [draft] rev 2"#,
        },
        Case {
            name: "status only",
            status: ToolStatus::Completed,
            result: r#"{"status":"done","revision":5}"#,
            want: "[done] rev 5",
        },
        Case {
            name: "no status",
            status: ToolStatus::Completed,
            result: r#"{"title":"T","revision":1}"#,
            want: r#""T" rev 1"#,
        },
        Case {
            name: "empty result",
            status: ToolStatus::Completed,
            result: "{}",
            want: "",
        },
        Case {
            name: "unparseable",
            status: ToolStatus::Completed,
            result: "not json",
            want: "",
        },
        Case {
            name: "error passthrough",
            status: ToolStatus::Error,
            result: "boom",
            want: "boom",
        },
    ];

    for tc in cases {
        let msg = Message {
            tool_status: tc.status,
            content: tc.result.into(),
            ..Default::default()
        };
        assert_eq!(extract_summary(&msg), tc.want, "{}", tc.name);
    }
}
