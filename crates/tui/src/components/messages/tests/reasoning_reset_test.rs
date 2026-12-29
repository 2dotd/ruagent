//! Port of `reasoning_reset_test.go`.

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::ansi;
use crate::core::layout::Model as LayoutModel;
use crate::types::ToolStatus;

use super::super::common::{lock_msg, with_reasoning_block};
use super::new_model;

#[test]
fn reasoning_reset_preserves_tools_text_and_other_messages() {
    let mut m = new_model(100, 40);
    m.append_reasoning_content("other-session", "answer", "root", "OTHER-SESSION");
    m.append_reasoning_content("s", "other-message", "root", "OTHER-MESSAGE");
    m.append_reasoning_content("s", "answer", "root", "DECLINED-IN-BLOCK");
    let call = ToolCall {
        id: "kept-tool".to_string(),
        function: FunctionCall {
            name: "shell".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    m.add_or_update_tool_call("root", call, Tool::default(), ToolStatus::Pending);
    with_reasoning_block(&m.views[2], |b| b.set_expanded(true));
    m.append_assistant_content("s", "answer", "root", "KEPT-TEXT");
    m.append_reasoning_content("s", "answer", "root", "DECLINED-SEGMENT");
    m.break_message_group();
    m.append_assistant_content("s", "next", "root", "NEXT");
    assert_eq!(m.group_start, 5);

    m.reset_reasoning_content("s", "answer", "root");
    assert_eq!(m.group_start, 4);
    assert_eq!(m.messages.len(), 5);
    assert_eq!(m.views.len(), 5);
    assert!(
        lock_msg(&m.messages[2]).content.is_empty(),
        "copy_selected_message_to_clipboard reads this backing field"
    );
    m.selected_message_index = 2;
    assert!(
        m.copy_selected_message_to_clipboard().is_none(),
        "no declined text is copied from a tool-only block"
    );

    let (reasoning, has_tool, tool_count, block_view) = with_reasoning_block(&m.views[2], |b| {
        (
            b.reasoning(),
            b.has_tool_call("kept-tool"),
            b.tool_count(),
            LayoutModel::view(b),
        )
    })
    .unwrap();
    assert!(reasoning.is_empty());
    assert!(has_tool);
    assert_eq!(tool_count, 1);
    assert!(!block_view.contains("DECLINED"));

    assert_eq!(lock_msg(&m.messages[0]).content, "OTHER-SESSION");
    assert_eq!(lock_msg(&m.messages[1]).content, "OTHER-MESSAGE");
    assert_eq!(lock_msg(&m.messages[3]).content, "KEPT-TEXT");
    m.append_to_last_message("root", "-CONTINUED");
    assert_eq!(lock_msg(&m.messages[4]).content, "NEXT-CONTINUED");
    m.append_reasoning_content("s", "answer", "root", "FALLBACK");
    assert_eq!(lock_msg(&m.last_message().unwrap()).content, "FALLBACK");
    assert!(!ansi::strip(&m.view()).contains("DECLINED"));
}

#[test]
fn reasoning_reset_removes_pure_blocks_and_accepts_new_deltas() {
    let mut m = new_model(100, 40);
    m.append_reasoning_content("s", "answer", "root", "DECLINED");
    m.reset_reasoning_content("s", "answer", "root");
    assert!(m.messages.is_empty());
    assert!(m.views.is_empty());
    m.reset_reasoning_content("s", "answer", "root");
    m.append_reasoning_content("s", "answer", "root", "FALLBACK");
    assert_eq!(lock_msg(&m.messages[0]).content, "FALLBACK");
    let reasoning = with_reasoning_block(&m.views[0], |b| b.reasoning()).unwrap();
    assert_eq!(reasoning, "FALLBACK");
}
