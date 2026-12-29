//! Port of `stream_cancel_boundary_test.go`.

use crate::animation::Runtime;
use crate::components::message::MessageView;
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::messages::StreamCancelledMsg;
use crate::styles;
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg};
use crate::types::{self, MessageType};

use super::super::common::{lock_msg, view_view, with_message_view};
use super::new_model;

fn split_cancellation_chunks(mut s: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    while !s.is_empty() {
        let mut n = 3.min(s.len());
        while n < s.len() && !s.is_char_boundary(n) {
            n += 1;
        }
        chunks.push(&s[..n]);
        s = &s[n..];
    }
    chunks
}

#[test]
fn first_assistant_chunk_advances_visual_generation() {
    let mut m = new_model(60, 8);
    m.add_assistant_message("root", "");
    let _ = m.view();
    let before = m.visual_generation();
    m.append_to_last_message("root", "first chunk");
    assert!(
        m.visual_generation() > before,
        "replacing a spinner with the first chunk must invalidate a pointer-restorable root cache"
    );
}

#[test]
fn cancelled_stream_every_utf8_markdown_boundary_matches_one_shot() {
    let _guard = styles::test_lock();
    let content = "Thinking λ界\n\n- item `inline`\n- [link](https://example.com)\n\n```go\nfmt.Println(\"界\")\n```\n";
    for end in 1..=content.len() {
        if !content.is_char_boundary(end) {
            continue;
        }
        let prefix = &content[..end];
        let mut m = new_model(64, 7);
        m.add_assistant_message("root", "");
        for chunk in split_cancellation_chunks(prefix) {
            m.append_to_last_message("root", chunk);
            let _ = m.view();
        }
        m.scroll_to_top();
        m.update(tea::msg(StreamCancelledMsg::default()));
        m.stop_animations();
        m.finalize_stream();
        m.scroll_to_bottom_now();
        let before_click = m.view();
        let (before_total, before_offset) = (m.total_height, m.scroll_offset);
        let before_content = lock_msg(&m.messages[0]).content.clone();
        let last_idx = m.views.len() - 1;
        let before_rendered = view_view(&m.views[last_idx]);
        let before_blocks = with_message_view(&m.views[last_idx], |mv| mv.code_blocks().to_vec())
            .unwrap_or_default();

        let mut expected = MessageView::new(
            Runtime::new(),
            types::agent(MessageType::Assistant, "root", prefix),
        );
        expected.set_size(m.content_width(), 0);
        let expected_rendered = expected.view();
        let expected_blocks = expected.code_blocks().to_vec();
        assert_eq!(before_content, prefix, "cancel must preserve exact source");
        assert_eq!(
            before_rendered, expected_rendered,
            "cancelled segmented output must equal one-shot at end={end}"
        );
        assert_eq!(
            before_blocks, expected_blocks,
            "cancelled code-block metadata must equal one-shot at end={end}"
        );
        assert!(!before_click.is_empty());

        m.update(tea::msg(MouseClickMsg(Mouse {
            button: MouseButton::Right,
            x: 1,
            y: 1,
            ..Default::default()
        })));
        let after_click = m.view();
        assert_eq!(before_click, after_click);
        assert_eq!(m.total_height, before_total);
        assert_eq!(m.scroll_offset, before_offset);
        assert_eq!(lock_msg(&m.messages[0]).content, before_content);
    }
}
