//! Port of `work_compact_preview_test.go`.

use std::time::Duration;

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::ansi;
use crate::core::layout::Model as LayoutModel;
use crate::types::ToolStatus;

use super::super::common::{lock_block, Block};
use super::super::Model;
use super::new_model;
use super::work_order_test::new_compact_parity_model;

pub(super) fn first_work_block(m: &Model) -> Option<Block> {
    m.work.blocks.values().next().cloned()
}

#[test]
fn collapsed_work_preview_follows_streamed_reasoning() {
    let mut m = new_model(100, 80);
    m.set_compact_work_log(true);
    m.add_user_message("request");
    m.append_reasoning("root", "one\n\ntwo\n\nthree");
    let call = ToolCall {
        id: "preview-tool".to_string(),
        function: FunctionCall {
            name: "probe".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    m.add_or_update_tool_call(
        "root",
        call,
        Tool {
            name: "probe".to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    );
    m.append_reasoning("root", "\n\nfour");
    m.work.projection_valid = false;
    m.sync_compact_work();
    let work = first_work_block(&m).expect("work block");
    assert!(!lock_block(&work).expanded());

    let view = ansi::strip(&lock_block(&work).view());
    assert!(view.contains("four"));
    assert!(!view.contains("one"));

    m.append_reasoning("root", "\n\nfive");
    let view = ansi::strip(&lock_block(&work).view());
    assert!(view.contains("five"));
    assert!(!view.contains("two"));
}

#[test]
fn work_preview_keeps_reasoning_through_tools_and_retains_history_after_prose() {
    let mut m = new_compact_parity_model();
    m.set_compact_work_log(true);
    m.add_user_message("request");
    m.set_work_status(true, Duration::ZERO);
    m.append_reasoning_content("s", "one", "root", "private preview");
    let _ = m.view();
    let block = first_work_block(&m).expect("work block");
    assert_eq!(lock_block(&block).height(), 4);
    assert!(lock_block(&block).rows().is_empty());

    let mut call = ToolCall {
        id: "preview-tool".to_string(),
        function: FunctionCall {
            name: "probe".to_string(),
            arguments: "{".to_string(),
        },
        ..Default::default()
    };
    m.add_or_update_tool_call(
        "root",
        call.clone(),
        Tool {
            name: "probe".to_string(),
            ..Default::default()
        },
        ToolStatus::Pending,
    );
    call.function.arguments = r#"{"key":"value"}"#.to_string();
    m.add_or_update_tool_call(
        "root",
        call,
        Tool {
            name: "probe".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    );
    let _ = m.view();
    assert_eq!(lock_block(&block).height(), 4);

    m.append_assistant_content("s", "one", "root", "reply text");
    let frame = ansi::strip(&m.view());
    assert_eq!(lock_block(&block).height(), 2);
    assert!(frame.contains("private preview"));
    assert!(frame.contains("reply text"));

    m.set_work_status(false, Duration::ZERO);
    assert_eq!(lock_block(&block).height(), 2);
    assert!(ansi::strip(&m.view()).contains("private preview"));
}
