//! Port of `work_integration_test.go`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};

use crate::ansi;
use crate::components::markdown;
use crate::core::layout::{Focusable, Model as LayoutModel, Sizeable};
use crate::messages::{StreamCancelledMsg, VisibleReplies, WheelCoalescedMsg};
use crate::tea::{
    self, Cmd, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, Msg,
    KEY_DOWN, KEY_ENTER, KEY_UP,
};
use crate::types::{self, Message, MessageType, ToolStatus};

use super::super::clipboard::set_clipboard_writer_for_test;
use super::super::common::{
    block_ptr, lock_block, lock_msg, shared_message, with_message_view, with_reasoning_block,
    wrap_view,
};
use super::super::copyfeedback::CopiedFlashExpiredMsg;
use super::super::{Model, ToolCallResponseEvent};
use super::work_compact_preview_test::first_work_block;
use super::work_fresh_test::{expand_work, thinking_line, work_fixture_with};
use super::work_order_test::new_compact_parity_model;
use super::{clipboard_lock, find_label, new_model};

fn work_fixture() -> Model {
    work_fixture_with("final answer").0
}

fn click_at(m: &mut Model, global: usize) {
    let y = (global as isize - m.scroll_offset as isize) as i32;
    m.update(tea::msg(MouseClickMsg(Mouse {
        x: 2,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
}

#[test]
fn compact_work_is_off_by_default_and_transcript_stays_ungrouped() {
    let mut m = work_fixture();
    assert!(!m.compact_work_log());
    let view = ansi::strip(&m.view());
    assert!(!view.contains("Work ["));
    assert!(view.contains("final answer"));
    assert!(m.work.ranges.is_empty());
}

#[test]
fn compact_work_groups_activity_into_one_block_before_the_answer() {
    let mut m = work_fixture();
    assert!(m.set_compact_work_log(true).is_none());
    let view = ansi::strip(&m.view());
    assert!(view.contains("Work ["));
    assert_eq!(m.work.ranges.len(), 1);
    assert_eq!(m.work.ranges[0].anchor, 1);
    assert_eq!(lock_block(&m.work.ranges[0].block).items().len(), 2);
    assert!(view.find("Work [").unwrap() < view.find("final answer").unwrap());
    assert!(!view.contains("Thinking"));

    expand_work(&mut m);
    let view = ansi::strip(&m.view());
    assert!(!view.contains("Thinking"));
    assert_eq!(view.matches("considering the options").count(), 1);
}

#[test]
fn compact_work_header_click_toggles_block_and_child_click_does_not_toggle_hosted_reasoning() {
    let mut m = work_fixture();
    m.set_compact_work_log(true);
    let _ = m.view();
    let block = Arc::clone(&m.work.ranges[0].block);
    let initial = lock_block(&block).is_expanded();

    let start = m.work.ranges[0].start;
    click_at(&mut m, start);
    assert_ne!(lock_block(&block).is_expanded(), initial);
    lock_block(&block).stop_animation();
    m.render_dirty = true;
    m.invalidate_view();
    let _ = m.view();

    let child_before = with_reasoning_block(&m.views[1], |b| b.is_expanded()).unwrap();
    let tl = thinking_line(&mut m);
    click_at(&mut m, tl);
    let child_after = with_reasoning_block(&m.views[1], |b| b.is_expanded()).unwrap();
    assert_eq!(child_before, child_after);
}

#[test]
fn compact_work_rows_route_to_their_own_child_without_hovering_the_anchor() {
    let mut m = work_fixture();
    m.set_compact_work_log(true);
    expand_work(&mut m);
    let block = Arc::clone(&m.work.ranges[0].block);

    let header_row = m
        .compact_work_row_at(m.work.ranges[0].start as isize)
        .expect("header row");
    assert_eq!(header_row.source, -1);

    let child_line = thinking_line(&mut m);
    let row = m
        .compact_work_row_at(child_line as isize)
        .expect("child row");
    assert_eq!(row.source, 1);

    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 4,
        y: (child_line - m.scroll_offset) as i32,
        ..Default::default()
    })));
    assert_eq!(m.hovered_message_index, -1);
    assert_eq!(
        m.work.hover_block.as_ref().map(block_ptr),
        Some(block_ptr(&block))
    );
}

#[test]
fn compact_work_tool_lifecycle_keeps_historical_block_render() {
    let mut m = work_fixture();
    m.set_compact_work_log(true);
    expand_work(&mut m);
    let history = first_work_block(&m).expect("history block");
    let before = lock_block(&history).transcript_lines();
    let generation = lock_block(&history).visual_generation();

    m.add_user_message("another question");
    m.set_work_status(true, Duration::ZERO);
    let call = ToolCall {
        id: "active".to_string(),
        function: FunctionCall {
            name: "read_file".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    };
    m.add_or_update_tool_call(
        "root",
        call.clone(),
        Tool {
            name: "read_file".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    );
    assert!(ansi::strip(&m.view()).contains("Working"));
    m.add_tool_result(
        &ToolCallResponseEvent {
            tool_call_id: call.id,
            response: "done".to_string(),
            result: None,
        },
        ToolStatus::Completed,
    );
    assert!(ansi::strip(&m.view()).contains("(1 tool)"));

    assert_eq!(block_ptr(&history), block_ptr(&m.work.blocks[&1]));
    assert_eq!(lock_block(&history).visual_generation(), generation);
    assert_eq!(lock_block(&history).transcript_lines(), before);
}

#[test]
fn compact_work_status_header_shows_working_and_settled_duration() {
    let mut m = work_fixture();
    m.set_compact_work_log(true);
    m.set_work_status(true, Duration::ZERO);
    assert!(ansi::strip(&m.view()).contains("Working"));
    m.set_work_status(false, Duration::from_secs(3));
    let view = ansi::strip(&m.view());
    assert!(!view.contains("Working"));
    assert!(view.contains("3s"));
    assert!(view.contains("tool"));
}

#[test]
fn compact_work_disabling_restores_the_ungrouped_transcript() {
    let mut m = work_fixture();
    let before = ansi::strip(&m.view());
    m.set_compact_work_log(true);
    let _ = m.view();
    m.set_compact_work_log(false);
    assert_eq!(ansi::strip(&m.view()), before);
    assert!(m.work.ranges.is_empty());
    assert!(m.work.blocks.is_empty());
}

#[test]
fn compact_work_keeps_each_exchange_duration_on_its_own_header() {
    let mut m = work_fixture();
    m.set_compact_work_log(true);
    m.set_work_status(false, Duration::from_secs(3));
    assert!(ansi::strip(&m.view()).contains("· 3s"));

    let u2 = shared_message(Message {
        kind: MessageType::User,
        content: "second question".to_string(),
        ..Default::default()
    });
    let u2_v = m.create_message_view(&u2);
    m.messages.push(u2);
    m.views.push(u2_v);

    let tc2 = shared_message(types::tool_call_message(
        "root",
        ToolCall {
            id: "t2".to_string(),
            function: FunctionCall {
                name: "list_dir".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "list_dir".to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    ));
    let tc2_v = m.create_tool_call_view(&tc2);
    m.messages.push(tc2);
    m.views.push(tc2_v);

    let a2 = shared_message(Message {
        kind: MessageType::Assistant,
        sender: "root".to_string(),
        content: "second answer".to_string(),
        ..Default::default()
    });
    let a2_v = m.create_message_view(&a2);
    m.messages.push(a2);
    m.views.push(a2_v);
    m.set_work_status(false, Duration::from_secs(5));

    let view = ansi::strip(&m.view());
    assert_eq!(m.work.ranges.len(), 2);
    assert!(view.contains("· 3s"));
    assert!(view.contains("· 5s"));
}

#[test]
fn compact_work_wheel_on_grouped_child_body_scrolls_body_and_header_scrolls_transcript() {
    #[derive(Clone)]
    struct WheelChild {
        offset: Arc<Mutex<isize>>,
    }
    impl Sizeable for WheelChild {
        fn set_size(&mut self, _width: usize, _height: usize) -> Cmd {
            Cmd::none()
        }
    }
    impl LayoutModel for WheelChild {
        fn init(&mut self) -> Cmd {
            Cmd::none()
        }
        fn update(&mut self, _msg: Msg) -> Cmd {
            Cmd::none()
        }
        fn view(&mut self) -> String {
            "output row\n".repeat(40)
        }
        fn wheel_at(&mut self, _line: usize, _col: usize, delta: isize) -> bool {
            let mut off = self.offset.lock().unwrap();
            *off = (*off + delta).clamp(0, 20);
            true
        }
    }

    let mut m = new_model(80, 20);
    m.add_user_message("run it");
    let offset = Arc::new(Mutex::new(0isize));
    m.messages.push(shared_message(Message {
        kind: MessageType::ToolCall,
        ..Default::default()
    }));
    m.views.push(wrap_view(WheelChild {
        offset: Arc::clone(&offset),
    }));
    let done = shared_message(types::agent(MessageType::Assistant, "root", "done"));
    let done_view = m.create_message_view(&done);
    m.messages.push(done);
    m.views.push(done_view);
    m.set_compact_work_log(true);
    expand_work(&mut m);
    m.scroll_offset = 0;

    assert!(m.total_height > m.height);
    let x = m.x_pos + 6;
    let y = m.y_pos + (m.work.ranges[0].start + 4) as i32 - m.scroll_offset as i32;
    let row = m
        .compact_work_row_at((m.work.ranges[0].start + 4) as isize)
        .expect("row");
    assert_eq!(row.source, 1);

    let before = *offset.lock().unwrap();
    let transcript = m.scroll_offset;
    m.update(tea::msg(WheelCoalescedMsg { x, y, delta: 1 }));
    let after = *offset.lock().unwrap();
    assert!(after > before);
    assert_eq!(m.scroll_offset, transcript);

    for _ in 0..500 {
        if *offset.lock().unwrap() == 20 {
            break;
        }
        m.update(tea::msg(WheelCoalescedMsg { x, y, delta: 1 }));
    }
    let end = *offset.lock().unwrap();
    assert_eq!(end, 20);
    let transcript = m.scroll_offset;
    m.update(tea::msg(WheelCoalescedMsg { x, y, delta: 1 }));
    assert_eq!(*offset.lock().unwrap(), end);
    assert_eq!(m.scroll_offset, transcript);

    let header_y = m.y_pos + m.work.ranges[0].start as i32 - m.scroll_offset as i32;
    m.update(tea::msg(WheelCoalescedMsg {
        x,
        y: header_y,
        delta: 1,
    }));
    assert!(m.scroll_offset > transcript);
}

#[tokio::test]
async fn compact_work_starts_animating_when_activity_arrives_after_turn_start() {
    let mut m = new_model(80, 40);
    let ar = Arc::clone(&m.ar);
    m.set_compact_work_log(true);
    m.add_user_message("question");
    let cmd = m.set_work_status(true, Duration::ZERO);
    assert!(!cmd.is_none());
    m.append_reasoning("root", "reasoning");
    assert!(ansi::strip(&m.view()).contains("Working"));
    let msg = cmd.run().await.expect("tick");
    let raw = msg
        .downcast_ref::<crate::animation::TickMsg>()
        .expect("TickMsg");
    let (tick, ok) = ar.accept(raw.clone());
    assert!(ok);
    m.update(tea::msg(tick));
    assert!(!ar.continue_().is_none());
    m.stop_animations();
    assert!(!ar.has_active());
}

#[test]
fn compact_work_projection_drops_removed_tool_tail() {
    let mut m = work_fixture();
    m.set_compact_work_log(true);
    m.add_or_update_tool_call(
        "root",
        ToolCall {
            id: "orphan".to_string(),
            function: FunctionCall {
                name: "probe".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool {
            name: "probe".to_string(),
            ..Default::default()
        },
        ToolStatus::Pending,
    );
    let tail = m.messages.len() - 1;
    let _ = m.view();
    assert!(m.compact_work_anchor(tail).is_some_and(|(_, g)| g));
    m.update(tea::msg(StreamCancelledMsg::default()));
    assert_eq!(m.messages.len(), tail);
    m.set_work_status(false, Duration::from_secs(2));
    let _ = m.view();
    assert!(!m.compact_work_anchor(tail).is_some_and(|(_, g)| g));
}

#[test]
fn compact_work_replay_can_toggle_without_replacing_sources() {
    let mut m = work_fixture();
    m.set_compact_work_log(true);
    m.set_work_status(true, Duration::ZERO);
    let _ = m.view();
    let mut sess = Session::new();
    sess.messages
        .push(Item::message(SessionMessage::user("historical request")));
    let mut msg = ChatMessage::new(MessageRole::Assistant, "historical answer");
    msg.reasoning_content = "historical reasoning".to_string();
    sess.messages
        .push(Item::message(SessionMessage::agent("root", msg)));
    m.load_from_session(&sess, None);
    let view = ansi::strip(&m.view());
    assert!(view.contains("Work [+]"));
    assert!(view.contains("historical answer"));
    assert!(!view.contains("Working"));
    assert!(!view.contains("final answer"));
    let original: Vec<usize> = m
        .messages
        .iter()
        .map(|msg| Arc::as_ptr(msg) as usize)
        .collect();
    m.set_compact_work_log(false);
    assert!(!ansi::strip(&m.view()).contains("Work [+]"));
    m.set_compact_work_log(true);
    assert_eq!(ansi::strip(&m.view()), view);
    let after: Vec<usize> = m
        .messages
        .iter()
        .map(|msg| Arc::as_ptr(msg) as usize)
        .collect();
    assert_eq!(original, after);
}

#[test]
fn compact_work_visible_replies_preserves_retained_reply_anchor() {
    for (from, to) in [
        (VisibleReplies::All, VisibleReplies::Latest),
        (VisibleReplies::Latest, VisibleReplies::All),
    ] {
        let (mut m, _) = work_fixture_with(&"Earlier answer paragraph.\n\n".repeat(20));
        let retained = shared_message(Message {
            kind: MessageType::Assistant,
            sender: "root".to_string(),
            message_id: "retained".to_string(),
            content: "Retained answer paragraph.\n\n".repeat(40),
            ..Default::default()
        });
        let retained_view = m.create_message_view(&retained);
        m.messages.push(retained);
        m.views.push(retained_view);
        m.set_size(80, 10);
        m.set_compact_work_log(true);
        m.set_visible_replies(from);
        let _ = m.view();
        let source = m.messages.len() - 1;
        let local = 7usize;
        m.user_has_scrolled = true;
        let off = m.line_offsets[source] + local;
        m.set_scroll_offset(off);
        let before = m.scroll_offset;
        assert_eq!(before - m.line_offsets[source], local);
        assert!(ansi::strip(&m.rendered_line(before as isize)).contains("Retained answer"));

        m.set_visible_replies(to);
        let _ = m.view();
        assert_ne!(m.line_offsets[source] + local, before);
        assert_eq!(m.scroll_offset, m.line_offsets[source] + local);
    }
}

#[test]
fn compact_work_visible_replies_preview_cancel_round_trip() {
    // 1. retained reply round-trip without intermediate render
    {
        let (mut m, _) = work_fixture_with(&"Earlier answer paragraph.\n\n".repeat(20));
        let retained = shared_message(Message {
            kind: MessageType::Assistant,
            sender: "root".to_string(),
            message_id: "retained".to_string(),
            content: "Retained answer paragraph.\n\n".repeat(40),
            ..Default::default()
        });
        let retained_view = m.create_message_view(&retained);
        m.messages.push(retained);
        m.views.push(retained_view);
        m.set_size(80, 10);
        m.set_compact_work_log(true);
        m.set_visible_replies(VisibleReplies::All);
        let _ = m.view();

        let source = m.messages.len() - 1;
        let local = 7usize;
        m.user_has_scrolled = true;
        let off = m.line_offsets[source] + local;
        m.set_scroll_offset(off);
        let original_offset = m.scroll_offset;

        m.set_visible_replies(VisibleReplies::Latest);
        assert_ne!(m.scroll_offset, original_offset);
        assert_eq!(m.scroll_offset, m.line_offsets[source] + local);

        m.set_visible_replies(VisibleReplies::All);
        let _ = m.view();
        assert_eq!(m.scroll_offset, original_offset);
        assert_eq!(m.scroll_offset, m.line_offsets[source] + local);
    }

    // 2. expanded work folds and unfolds anchored reply
    {
        let (mut m, _) = work_fixture_with(&"Earlier answer paragraph.\n\n".repeat(20));
        let earlier_source = 3usize;
        let retained = shared_message(Message {
            kind: MessageType::Assistant,
            sender: "root".to_string(),
            message_id: "retained".to_string(),
            content: "Retained answer paragraph.\n\n".repeat(40),
            ..Default::default()
        });
        let retained_view = m.create_message_view(&retained);
        m.messages.push(retained);
        m.views.push(retained_view);
        m.set_size(80, 10);
        m.set_compact_work_log(true);
        m.set_visible_replies(VisibleReplies::All);
        expand_work(&mut m);

        let local = 5usize;
        m.user_has_scrolled = true;
        let off = m.line_offsets[earlier_source] + local;
        m.set_scroll_offset(off);
        let original_offset = m.scroll_offset;

        m.set_visible_replies(VisibleReplies::Latest);
        let _ = m.view();
        let row = m
            .compact_work_row_at(m.scroll_offset as isize)
            .expect("folded row");
        assert_eq!(row.source, earlier_source as isize);
        assert_eq!(row.child_local, local);

        m.set_visible_replies(VisibleReplies::All);
        let _ = m.view();
        assert_eq!(m.scroll_offset, original_offset);
    }

    // 3. bottom follow stays at bottom across preview and cancel
    {
        let (mut m, _) = work_fixture_with(&"Earlier answer paragraph.\n\n".repeat(20));
        let retained = shared_message(Message {
            kind: MessageType::Assistant,
            sender: "root".to_string(),
            message_id: "retained".to_string(),
            content: "Retained answer paragraph.\n\n".repeat(40),
            ..Default::default()
        });
        let retained_view = m.create_message_view(&retained);
        m.messages.push(retained);
        m.views.push(retained_view);
        m.set_size(80, 10);
        m.set_compact_work_log(true);
        m.set_visible_replies(VisibleReplies::All);
        let _ = m.view();
        assert!(!m.user_has_scrolled);
        assert!(m.is_at_bottom());

        m.set_visible_replies(VisibleReplies::Latest);
        let _ = m.view();
        assert!(!m.user_has_scrolled);
        assert!(m.is_at_bottom());

        m.set_visible_replies(VisibleReplies::All);
        let _ = m.view();
        assert!(!m.user_has_scrolled);
        assert!(m.is_at_bottom());
    }
}

#[tokio::test]
async fn compact_work_copy_code_in_folded_reply() {
    let _clip_lock = clipboard_lock().await;
    let (mut m, _) =
        work_fixture_with("Earlier reply with an example:\n\n```go\nfmt.Println(42)\n```\n");
    let folded_source = 3isize;
    let retained = shared_message(Message {
        kind: MessageType::Assistant,
        sender: "root".to_string(),
        message_id: "retained".to_string(),
        content: "Final reply".to_string(),
        ..Default::default()
    });
    let retained_view = m.create_message_view(&retained);
    m.messages.push(retained);
    m.views.push(retained_view);
    m.set_compact_work_log(true);
    m.set_visible_replies(VisibleReplies::Latest);
    expand_work(&mut m);

    let (line, mut col) = find_label(&m, markdown::CODE_BLOCK_COPY_ICON);
    let row = m.compact_work_row_at(line as isize).expect("row");
    assert_eq!(row.source, folded_source);

    col += ansi::string_width(markdown::CODE_BLOCK_COPY_ICON) - 1;
    let y = line as i32 - m.scroll_offset as i32 + m.sticky_work_inset() as i32;
    let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x: col as i32,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!m.selection.mouse_button_down);
    assert!(!cmd.is_none());

    let copied = Arc::new(Mutex::new(String::new()));
    let copied_clone = Arc::clone(&copied);
    let _restore = set_clipboard_writer_for_test(move |text| {
        *copied_clone.lock().unwrap() = text.to_string();
        Ok(())
    });
    let mut stack = vec![cmd];
    while let Some(c) = stack.pop() {
        if let Some(msg) = c.run().await {
            if let Ok(b) = msg.downcast::<tea::BatchMsg>() {
                stack.extend(b.0);
            }
        }
    }
    assert_eq!(
        copied.lock().unwrap().trim_end_matches('\n'),
        "fmt.Println(42)"
    );

    let view_after = ansi::strip(&m.view());
    let after_line = view_after.split('\n').nth(y as usize).unwrap();
    assert!(after_line.contains(types::COPIED_FEEDBACK_LABEL));

    let seq = m.copied_flash_seq;
    m.update(tea::msg(CopiedFlashExpiredMsg { seq }));
    let view_restored = ansi::strip(&m.view());
    let restored_line = view_restored.split('\n').nth(y as usize).unwrap();
    assert!(restored_line.contains(markdown::CODE_BLOCK_COPY_ICON));
}

#[test]
fn compact_work_keyboard_disclosure() {
    for tool_only in [false, true] {
        let mut m = work_fixture();
        let u2 = shared_message(types::user("second request"));
        let u2_v = m.create_message_view(&u2);
        m.messages.push(u2);
        m.views.push(u2_v);
        if !tool_only {
            m.append_reasoning("root", "second reasoning");
        }
        let tc = shared_message(types::tool_call_message(
            "root",
            ToolCall {
                id: "tool-only".to_string(),
                function: FunctionCall {
                    name: "probe".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: "probe".to_string(),
                ..Default::default()
            },
            ToolStatus::Completed,
        ));
        let tc_v = m.create_tool_call_view(&tc);
        m.messages.push(tc);
        m.views.push(tc_v);

        let a2 = shared_message(Message {
            kind: MessageType::Assistant,
            sender: "root".to_string(),
            content: "second answer".to_string(),
            ..Default::default()
        });
        let a2_v = m.create_message_view(&a2);
        m.messages.push(a2);
        m.views.push(a2_v);

        m.set_compact_work_log(true);
        let _ = m.view();
        assert_eq!(m.work.ranges.len(), 2);
        let first = Arc::clone(&m.work.ranges[0].block);
        let target = Arc::clone(&m.work.ranges[1].block);
        assert!(!lock_block(&target).expanded());

        m.focus();
        m.update(tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
        assert!(!lock_block(&target).expanded());
        m.update(tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
        m.update(tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
        assert!(lock_block(&target).expanded());
        assert!(!lock_block(&first).expanded());
        m.update(tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
        assert!(!lock_block(&target).expanded());
    }
}

#[test]
fn compact_work_keyboard_follows_display_order() {
    let mut m = new_compact_parity_model();
    m.set_compact_work_log(true);
    m.add_user_message("question");
    m.append_to_last_message("root", "reply before activity");
    m.append_reasoning("root", "initial work");
    m.append_reasoning("child", "delegated work");
    let _ = m.view();
    assert_eq!(m.work.ranges.len(), 1);
    let block = Arc::clone(&m.work.ranges[0].block);
    m.focus();
    m.update(tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
    assert!(!lock_block(&block).expanded());
    m.update(tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
    m.update(tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
    assert!(lock_block(&block).expanded());
    m.update(tea::msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
    m.update(tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
    assert!(lock_block(&block).expanded());
}

#[test]
fn compact_work_folding_reply_clears_standalone_hover_and_selection() {
    let mut m = new_compact_parity_model();
    m.set_compact_work_log(true);
    m.set_visible_replies(VisibleReplies::Three);
    m.add_user_message("question");
    m.append_reasoning("root", "step");
    m.append_to_last_message("root", "earlier reply");
    m.append_reasoning("root", "step two");
    m.append_to_last_message("root", "latest reply");
    let _ = m.view();

    let earlier_idx = m
        .messages
        .iter()
        .position(|msg| {
            let g = lock_msg(msg);
            g.kind == MessageType::Assistant && g.content == "earlier reply"
        })
        .expect("earlier reply");

    let before = with_message_view(&m.views[earlier_idx], |mv| {
        mv.set_hovered(true);
        mv.set_selected(true);
        ansi::strip(&mv.view())
    })
    .unwrap();
    assert!(before.contains("⎘ copy"));
    assert!(before.contains('│'));

    m.set_visible_replies(VisibleReplies::Latest);
    expand_work(&mut m);
    let frame = ansi::strip(&m.view());
    assert!(frame.contains("earlier reply"));
    assert!(!frame.contains("⎘ copy"));
    let after_view =
        with_message_view(&m.views[earlier_idx], |mv| ansi::strip(&mv.view())).unwrap();
    assert!(!after_view.contains('│'));
}
