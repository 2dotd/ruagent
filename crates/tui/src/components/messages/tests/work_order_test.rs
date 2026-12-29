//! Port of `work_order_test.go`.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};

use crate::ansi;
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::types::{self, MessageType, ToolStatus};

use super::super::common::{block_ptr, lock_block, lock_msg, shared_message};
use super::super::Model;
use super::new_model;

pub(super) fn new_compact_parity_model() -> Model {
    new_model(80, 40)
}

pub(super) fn require_work_before(m: &mut Model, label: &str, answers: &[&str]) {
    let text = ansi::strip(&m.view());
    let mut last = text
        .find(label)
        .unwrap_or_else(|| panic!("label {label:?} not found in:\n{text}"));
    for &answer in answers {
        let at = text
            .find(answer)
            .unwrap_or_else(|| panic!("answer {answer:?} not found in:\n{text}"));
        assert!(at > last, "{answer:?} must appear after {label:?}\n{text}");
        assert_eq!(text.matches(answer).count(), 1, "{answer:?} count\n{text}");
        last = at;
    }
}

#[test]
fn work_order_live_prose_before_activity() {
    for kind in ["reasoning", "tool"] {
        let mut m = new_compact_parity_model();
        m.set_size(90, 40);
        m.set_compact_work_log(true);
        m.add_user_message("request");
        m.set_work_status(true, Duration::ZERO);
        m.append_assistant_content("s", "one", "root", "firstanswer");
        require_work_before(&mut m, "Working", &["firstanswer"]);
        let transient = m.work.transient.clone().expect("transient");
        let user_end = m.work.ends[0];
        assert!(ansi::strip(&m.rendered_line(user_end as isize))
            .trim()
            .is_empty());
        assert!(ansi::strip(&m.rendered_line(user_end as isize + 1)).contains("Working"));

        if kind == "reasoning" {
            m.append_reasoning_content("s", "one", "root", "privatework");
        } else {
            m.add_or_update_tool_call(
                "root",
                ToolCall {
                    id: "call".to_string(),
                    function: FunctionCall {
                        name: "probe".to_string(),
                        arguments: "{}".to_string(),
                    },
                    ..Default::default()
                },
                Tool {
                    name: "probe".to_string(),
                    ..Default::default()
                },
                ToolStatus::Running,
            );
        }
        require_work_before(&mut m, "Working", &["firstanswer"]);
        assert_eq!(block_ptr(&transient), block_ptr(&m.work.blocks[&2]));
        assert!(m.work.transient.is_none());
        assert!(m.line_offsets[2] < m.line_offsets[1]);
        assert_eq!(lock_msg(&m.messages[1]).content, "firstanswer");
        let (idx, _) = m.global_line_to_message_line_cached(m.line_offsets[1] as isize + 1);
        assert_eq!(idx, 1);

        m.append_assistant_content("s", "two", "root", "secondanswer");
        require_work_before(&mut m, "Working", &["firstanswer", "secondanswer"]);
        m.set_work_status(false, Duration::ZERO);
        require_work_before(&mut m, "Work", &["firstanswer", "secondanswer"]);
        lock_block(&m.work.blocks[&2]).set_expanded_immediately(true);
        m.invalidate_all_items();
        require_work_before(&mut m, "Work", &["firstanswer", "secondanswer"]);

        m.add_user_message("nextrequest");
        m.append_assistant_content("s", "three", "root", "thirdanswer");
        m.append_reasoning_content("s", "three", "root", "nextwork");
        let sources: Vec<usize> = m
            .messages
            .iter()
            .map(|msg| Arc::as_ptr(msg) as usize)
            .collect();
        let _ = m.view();
        assert!(m.line_offsets[2] < m.line_offsets[1]);
        assert!(m.line_offsets[3] < m.line_offsets[4]);
        assert!(m.line_offsets[6] < m.line_offsets[5]);
        m.set_compact_work_log(false);
        let _ = m.view();
        let after_sources: Vec<usize> = m
            .messages
            .iter()
            .map(|msg| Arc::as_ptr(msg) as usize)
            .collect();
        assert_eq!(sources, after_sources);
        assert!(m.line_offsets[1] < m.line_offsets[2]);
        assert!(m.line_offsets[5] < m.line_offsets[6]);
    }
}

#[test]
fn work_order_plain_only_header_is_transient() {
    let mut m = new_compact_parity_model();
    m.set_compact_work_log(true);
    m.add_user_message("request");
    m.set_work_status(true, Duration::ZERO);
    m.append_assistant_content("s", "one", "root", "plainanswer");
    require_work_before(&mut m, "Working", &["plainanswer"]);
    m.set_work_status(false, Duration::ZERO);
    let frame = ansi::strip(&m.view());
    assert!(m.work.blocks.is_empty());
    assert!(m.work.transient.is_none());
    assert!(frame.contains("plainanswer"));
    assert!(!frame.contains("Working"));
    assert_eq!(m.work.ends[0], m.line_offsets[1]);
}

#[test]
fn work_order_replay_combined_parts() {
    for activity in ["reasoning", "tool"] {
        let mut sess = Session::new();
        sess.id = "s".to_string();
        sess.messages
            .push(Item::message(SessionMessage::user("request")));
        let mut answer = ChatMessage::new(MessageRole::Assistant, "firstanswer");
        if activity == "reasoning" {
            answer.reasoning_content = "privatework".to_string();
        } else {
            answer.tool_calls = vec![ToolCall {
                id: "call".to_string(),
                function: FunctionCall {
                    name: "probe".to_string(),
                    arguments: "{}".to_string(),
                },
                ..Default::default()
            }];
        }
        sess.messages
            .push(Item::message(SessionMessage::agent("root", answer)));
        let mut m = new_compact_parity_model();
        m.set_compact_work_log(true);
        m.load_from_session(&sess, None);
        require_work_before(&mut m, "Work", &["firstanswer"]);
    }
}

#[test]
fn work_order_refresh_preserves_reordered_offsets() {
    let mut m = new_compact_parity_model();
    m.set_size(60, 40);
    m.set_compact_work_log(true);
    m.add_user_message("request");
    m.append_to_last_message("root", "firstanswer");
    m.append_reasoning("root", "privatework");
    let second = shared_message(types::agent(MessageType::Assistant, "root", "secondanswer"));
    let view = m.create_message_view(&second);
    m.messages.push(second);
    m.views.push(view);
    require_work_before(&mut m, "Work", &["firstanswer", "secondanswer"]);
    let anchor = m.line_offsets[2];
    lock_msg(&m.messages[1])
        .content
        .push_str("\n\nadded paragraph");
    m.views[1] = m.create_message_view(&m.messages[1]);
    m.invalidate_item(1);
    require_work_before(
        &mut m,
        "Work",
        &["firstanswer", "added paragraph", "secondanswer"],
    );
    assert_eq!(m.line_offsets[2], anchor);
    let before = m.line_offsets.clone();
    m.hovered_message_index = 1;
    m.refresh_rendered_item(1);
    let _ = m.view();
    assert!(m.refresh_rendered_item(1));
    assert_eq!(m.line_offsets[2], before[2]);
    for index in [1, 3] {
        let (idx, _) = m.global_line_to_message_line_cached(m.line_offsets[index] as isize);
        assert_eq!(idx, index as isize);
    }
}
