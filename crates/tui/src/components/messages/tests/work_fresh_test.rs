//! Port of `work_fresh_test.go`.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::animation::Runtime;
use crate::ansi;
use crate::components::reasoningblock::ReasoningBlock;
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::messages::{ThemeChangedMsg, VisibleReplies};
use crate::styles;
use crate::tea;
use crate::types::{self, Message, MessageType, ToolStatus};

use super::super::common::{lock_block, lock_msg, shared_message, with_message_view, wrap_view};
use super::super::Model;
use super::new_state;

pub(super) fn work_fixture_with(answer: &str) -> (Model, Arc<Runtime>) {
    let ar = Runtime::new();
    let mut m = Model::new_scrollable_view(Arc::clone(&ar), 80, 40, new_state(), Vec::new());
    let user = shared_message(Message {
        kind: MessageType::User,
        content: "ask about it".to_string(),
        ..Default::default()
    });
    let user_view = m.create_message_view(&user);
    m.messages.push(user);
    m.views.push(user_view);

    let mut reasoning = ReasoningBlock::new(
        Arc::clone(&ar),
        "thinking".to_string(),
        "root".to_string(),
        Arc::clone(&m.session_reader),
    );
    reasoning.set_reasoning("considering the options");
    reasoning.add_tool_call(types::tool_call_message(
        "root",
        ToolCall {
            id: "nested".to_string(),
            function: FunctionCall {
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "read_file".to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    ));
    m.messages.push(shared_message(Message {
        kind: MessageType::AssistantReasoningBlock,
        content: "considering the options".to_string(),
        ..Default::default()
    }));
    m.views.push(wrap_view(reasoning));

    let tc = shared_message(types::tool_call_message(
        "root",
        ToolCall {
            id: "t1".to_string(),
            function: FunctionCall {
                name: "write_file".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "write_file".to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    ));
    let tc_view = m.create_tool_call_view(&tc);
    m.messages.push(tc);
    m.views.push(tc_view);

    let ans = shared_message(Message {
        kind: MessageType::Assistant,
        sender: "root".to_string(),
        content: answer.to_string(),
        ..Default::default()
    });
    let ans_view = m.create_message_view(&ans);
    m.messages.push(ans);
    m.views.push(ans_view);
    (m, ar)
}

pub(super) fn expand_work(m: &mut Model) {
    let _ = m.view();
    assert!(!m.work.ranges.is_empty());
    lock_block(&m.work.ranges[0].block).set_expanded_immediately(true);
    m.render_dirty = true;
    m.invalidate_view();
    let _ = m.view();
}

pub(super) fn thinking_line(m: &mut Model) -> usize {
    let view = ansi::strip(&m.view());
    for (i, line) in view.split('\n').enumerate() {
        if line.contains("considering the options") {
            return m.scroll_offset + i;
        }
    }
    panic!("the reasoning line is not rendered");
}

fn fresh_work_view(answer: &str, width: usize) -> String {
    let (mut m, _) = work_fixture_with(answer);
    m.set_compact_work_log(true);
    m.set_size(width, 40);
    ansi::strip(&m.view())
}

#[test]
fn compact_work_content_append_matches_fresh_render() {
    let (mut m, _) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    let _ = m.view();
    let idx = m.messages.len() - 1;
    let updated = {
        let mut guard = lock_msg(&m.messages[idx]);
        guard.content.push_str(" and more");
        guard.clone()
    };
    with_message_view(&m.views[idx], |mv| mv.set_message(updated));
    m.invalidate_item(idx);
    assert_eq!(
        ansi::strip(&m.view()),
        fresh_work_view("final answer and more", 80)
    );
}

#[test]
fn compact_work_tool_output_change_matches_fresh_render() {
    let (mut m, _) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    let _ = m.view();
    assert_eq!(lock_msg(&m.messages[2]).kind, MessageType::ToolCall);
    lock_msg(&m.messages[2]).tool_status = ToolStatus::Error;
    m.invalidate_item(2);
    m.set_work_status(false, Duration::ZERO);

    let (mut fresh, _) = work_fixture_with("final answer");
    lock_msg(&fresh.messages[2]).tool_status = ToolStatus::Error;
    fresh.invalidate_item(2);
    fresh.set_compact_work_log(true);
    fresh.set_work_status(false, Duration::ZERO);
    assert_eq!(ansi::strip(&m.view()), ansi::strip(&fresh.view()));
}

#[test]
fn compact_work_resize_matches_fresh_render() {
    let (mut m, _) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    let _ = m.view();
    m.set_size(50, 40);
    assert_eq!(ansi::strip(&m.view()), fresh_work_view("final answer", 50));
}

#[test]
fn compact_work_theme_change_matches_fresh_render() {
    let _guard = styles::test_lock();
    let original = styles::current_theme();
    struct Reset(Option<Arc<styles::Theme>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            styles::apply_theme(self.0.clone());
        }
    }
    let _reset = Reset(Some(original));

    let (mut m, _) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    let _ = m.view();
    let mut theme = styles::default_theme();
    theme.colors.accent = "#e719a5".to_string();
    styles::apply_theme(Some(Arc::new(theme)));
    m.update(tea::msg(ThemeChangedMsg));

    let (mut fresh, _) = work_fixture_with("final answer");
    fresh.set_compact_work_log(true);
    assert_eq!(ansi::strip(&m.view()), ansi::strip(&fresh.view()));
    assert_eq!(m.view(), fresh.view());
}

#[test]
fn compact_work_hover_adds_and_removes_only_the_hover_state() {
    let (mut m, _) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    expand_work(&mut m);
    let before = m.view();
    let child_line = thinking_line(&mut m);
    let y = (child_line - m.scroll_offset) as i32;
    m.update(tea::msg(tea::MouseMotionMsg(tea::Mouse {
        x: 4,
        y,
        ..Default::default()
    })));
    let _ = m.view();
    m.update(tea::msg(tea::MouseMotionMsg(tea::Mouse {
        x: 79,
        y: m.y_pos + m.height as i32 - 1,
        ..Default::default()
    })));
    assert_eq!(m.view(), before);
}

#[tokio::test]
async fn compact_work_spinner_ticks_leave_the_cached_answer_intact() {
    let (mut m, ar) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    let _ = m.view();
    let answer_row = m.messages.len() - 1;
    let cached = m.rendered_items.get(&answer_row).is_some();
    let mut cmd = m.set_work_status(true, Duration::ZERO);
    let first = ansi::strip(&m.view());
    for _ in 0..30 {
        assert!(!cmd.is_none());
        let msg = cmd.run().await.expect("tick");
        let raw = msg
            .downcast_ref::<crate::animation::TickMsg>()
            .expect("TickMsg");
        let (tick, ok) = ar.accept(raw.clone());
        assert!(ok);
        m.update(tea::msg(tick));
        cmd = ar.continue_();
    }
    let later = ansi::strip(&m.view());
    assert_ne!(first, later);
    assert!(later.contains("final answer"));
    let still_cached = m.rendered_items.get(&answer_row).is_some();
    assert_eq!(cached, still_cached);
}

#[test]
fn compact_work_steady_frames_and_hover_do_not_rebuild_the_projection() {
    let (mut m, _) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    let _ = m.view();
    let rebuilds = m.work.rebuilds;
    expand_work(&mut m);
    for i in 0..20 {
        let max_off = m.total_height.saturating_sub(m.height).max(1);
        m.scroll_offset = i % max_off;
        m.invalidate_view();
        let _ = m.view();
    }
    let tl = thinking_line(&mut m);
    let y = (tl - m.scroll_offset) as i32;
    m.update(tea::msg(tea::MouseMotionMsg(tea::Mouse {
        x: 4,
        y,
        ..Default::default()
    })));
    let _ = m.view();
    assert_eq!(m.work.rebuilds, rebuilds);

    let idx = m.messages.len() - 1;
    lock_msg(&m.messages[idx]).content.clear();
    m.invalidate_item(idx);
    let _ = m.view();
    assert!(m.work.rebuilds > rebuilds);
}

#[test]
fn compact_work_visible_replies_policy_changes_the_fold() {
    let (mut m, _) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    assert_eq!(m.visible_replies(), VisibleReplies::Three);
    m.set_visible_replies(VisibleReplies::parse("latest"));
    assert_eq!(m.visible_replies(), VisibleReplies::Latest);
    m.set_visible_replies(VisibleReplies::parse("future"));
    assert_eq!(m.visible_replies(), VisibleReplies::Three);
    assert!(!ansi::strip(&m.view()).trim().is_empty());
}

#[test]
fn compact_work_agent_color_change_matches_fresh_render() {
    let _guard = styles::test_lock();
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            styles::set_agent_order(&[]);
        }
    }
    let _reset = Reset;

    styles::set_agent_order(&["root"]);
    let gen = styles::agent_color_generation();
    styles::set_agent_order(&["root"]);
    assert_eq!(styles::agent_color_generation(), gen);

    let (mut m, _) = work_fixture_with("final answer");
    m.set_compact_work_log(true);
    let _ = m.view();
    styles::set_agent_order(&["other", "root"]);
    assert!(styles::agent_color_generation() > gen);

    let (mut fresh, _) = work_fixture_with("final answer");
    fresh.set_compact_work_log(true);
    assert_eq!(m.view(), fresh.view());
}
