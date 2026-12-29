//! Port of `final_answer_test.go`.

use crate::ansi;
use crate::core::layout::Model as LayoutModel;
use crate::messages::StreamCancelledMsg;
use crate::tea;

use super::super::common::lock_msg;
use super::new_model;

#[test]
fn earlier_deferred_tail_keeps_final_answer_geometry() {
    for transition in ["reasoning", "message_group"] {
        for finish in ["stop", "cancel"] {
            let mut m = new_model(60, 8);
            let commentary = "Earlier paragraph\n\n".repeat(12);
            let buffered = "Buffered paragraph\n\n".repeat(8);
            let answer = format!(
                "{}FINAL-ANSWER-END",
                "Final answer paragraph\n\n".repeat(10)
            );
            m.append_to_last_message("root", &commentary);
            let _ = m.view();
            m.scroll_to_top();
            m.append_to_last_message("root", &buffered);
            if transition == "reasoning" {
                m.append_reasoning("root", "Thinking");
            } else {
                m.break_message_group();
            }
            m.append_to_last_message("root", &answer);
            let _ = m.view();
            assert!(!m.deferred_tail.is_empty());
            let start = m.active_segments.as_ref().expect("active_segments").start;

            if finish == "stop" {
                m.finalize_stream();
            } else {
                m.update(tea::msg(StreamCancelledMsg::default()));
            }

            assert!(m.deferred_tail.is_empty());
            assert_eq!(
                lock_msg(&m.messages[0]).content,
                format!("{commentary}{buffered}")
            );
            assert_eq!(lock_msg(m.messages.last().unwrap()).content, answer);
            assert!(m.user_has_scrolled);
            assert_eq!(
                m.scroll_offset, 0,
                "finishing must preserve the scrolled-up viewport"
            );
            let seg = m.active_segments.as_ref().expect("active_segments");
            assert!(seg.start > start);
            assert_eq!(m.rendered_lines.len(), seg.start);
            assert_eq!(m.line_offsets[m.views.len() - 1], seg.start);
            assert_eq!(m.total_height, seg.start + seg.height());

            let total_h = m.total_height as isize;
            m.scroll_by_wheel(total_h);
            let frame = m.view();
            assert!(ansi::strip(&frame).contains("FINAL-ANSWER-END"));
            m.invalidate_all_items();
            assert_eq!(
                frame,
                m.view(),
                "incremental geometry must match a full rebuild"
            );
        }
    }
}
