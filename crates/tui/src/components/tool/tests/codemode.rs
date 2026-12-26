//! Ports of `codemode/codemode_test.go`.
//!
//! Deviation: Go's `View() == ExpandedView()` assertion is dropped —
//! `Base::expanded_view` is an inherent method, unreachable through
//! `Box<dyn Model>`, and codemode does not override expansion (Go's
//! `Base.ExpandedView` also just returns the regular view), so the
//! equivalence is structural.

use std::sync::{Arc, Mutex};

use ruagent_core::tools::{FunctionCall, Tool, ToolAnnotations, ToolCall};

use crate::ansi;
use crate::animation::Runtime;
use crate::components::tool::codemode;
use crate::service::{SessionStateReader, StaticSessionState};
use crate::types::{tool_call_message, Message, ToolStatus};

/// `TestRenderJavascript`.
#[test]
fn test_render_javascript() {
    let statuses = [
        (ToolStatus::Pending, "pending"),
        (ToolStatus::Running, "running"),
        (ToolStatus::Completed, "completed"),
        (ToolStatus::Error, "error"),
    ];
    for (status, label) in statuses {
        let msg: Arc<Mutex<Message>> = Arc::new(Mutex::new(tool_call_message(
            "root",
            ToolCall {
                id: "js".into(),
                function: FunctionCall {
                    name: "run_tools_with_javascript".into(),
                    arguments:
                        r#"{"script":"const result = await Echo({});\nreturn result;"}"#.into(),
                },
                ..Default::default()
            },
            Tool {
                name: "run_tools_with_javascript".into(),
                annotations: ToolAnnotations {
                    title: "Run tools with Javascript".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            status,
        )));
        msg.lock().unwrap().content =
            r#"{"value":"script result","stdout":"debug output\n","stderr":"warning\n"}"#.into();
        let mut view = codemode::new(
            Runtime::new(),
            msg,
            Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
        );
        view.set_size(120, 0);
        let text = ansi::strip(&view.view());
        assert!(text.contains("Run tools with Javascript"), "{label}");
        assert!(text.contains("const result = await Echo({});"), "{label}");
        assert!(text.contains("return result;"), "{label}");
        assert!(!text.contains("script result"), "{label}");
        assert!(!text.contains("debug output"), "{label}");
        assert!(!text.contains("warning"), "{label}");
        assert!(!text.contains("stdout"), "{label}");
        assert!(!text.contains("stderr"), "{label}");
        assert!(!text.contains("copy"), "{label}");
        // The syntax styling must separate the keyword from the
        // variable in the raw (unstripped) view.
        assert!(
            !view.view().contains("const result"),
            "{label}: syntax styling should separate the keyword from the variable"
        );
    }
}

/// `TestRenderJavascriptMalformedArguments`.
#[test]
fn test_render_javascript_malformed_arguments() {
    let msg: Arc<Mutex<Message>> = Arc::new(Mutex::new(tool_call_message(
        "root",
        ToolCall {
            function: FunctionCall {
                name: "run_tools_with_javascript".into(),
                arguments: r#"{"script":"#.into(),
            },
            ..Default::default()
        },
        Tool {
            name: "run_tools_with_javascript".into(),
            ..Default::default()
        },
        ToolStatus::Error,
    )));
    msg.lock().unwrap().content = "execution failed".into();
    let mut view = codemode::new(
        Runtime::new(),
        msg,
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    // Go does not call SetSize here; the assertions are width-independent.
    assert!(
        ansi::strip(&view.view()).contains("run_tools_with_javascript"),
        "malformed arguments fall back to the header"
    );
    assert!(
        !view.view().contains("execution failed"),
        "the orchestration output stays hidden"
    );
}

/// `TestRenderJavascriptWrapsScript`.
#[test]
fn test_render_javascript_wraps_script() {
    let msg: Arc<Mutex<Message>> = Arc::new(Mutex::new(tool_call_message(
        "root",
        ToolCall {
            function: FunctionCall {
                name: "javascript".into(),
                arguments: r#"{"script":"const result = await Echo({value: 'a very long argument that needs wrapping'});"}"#.into(),
            },
            ..Default::default()
        },
        Tool {
            name: "javascript".into(),
            ..Default::default()
        },
        ToolStatus::Running,
    )));
    let mut view = codemode::new(
        Runtime::new(),
        msg,
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    for width in [10usize, 40, 80] {
        view.set_size(width, 0);
        let rendered = view.view();
        for line in rendered.split('\n') {
            assert!(
                ansi::string_width(line) <= width,
                "width {width}: {line:?}"
            );
        }
    }
}
