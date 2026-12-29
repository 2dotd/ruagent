//! Port of `resize_test.go`.

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};

use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::styles;

use super::{new_model, sticky_lock};

fn resize_history(turns: usize) -> Session {
    let mut sess = Session::new();
    for i in 0..turns {
        sess.messages
            .push(Item::message(SessionMessage::user(format!(
                "Explain implementation {i} with examples, Unicode 日本語 and tests."
            ))));
        let content = format!(
            "## Implementation {i}\n\n{}\
             - First item\n- Second item\n\n```go\nfunc sum(a, b int) int {{\n    return a + b\n}}\n```\n\n| Case | Result |\n| --- | --- |\n| normal | success |\n| edge | tested |\n",
            "A paragraph with **bold**, *italic*, `inline code` and a [reference](https://example.com). Unicode 日本語 and emoji 🐳 wrap correctly.\n\n".repeat(3)
        );
        sess.messages.push(Item::message(SessionMessage::agent(
            "root",
            ChatMessage::new(MessageRole::Assistant, content),
        )));
    }
    sess
}

#[test]
fn messages_resize_matches_full_invalidation() {
    let _theme = styles::test_lock();
    let _sticky = sticky_lock();
    for scrolled in [false, true] {
        let sess = resize_history(10);
        let make_model = || {
            let mut m = new_model(120, 40);
            m.load_from_session(&sess, None);
            let _ = m.view();
            if scrolled {
                m.scroll_page_up();
            }
            m
        };
        let mut got = make_model();
        let mut want = make_model();
        for (w, h) in [
            (120, 30),
            (120, 50),
            (80, 50),
            (80, 20),
            (80, 0),
            (1, 1),
            (120, 40),
        ] {
            got.set_size(w, h);
            want.set_size(w, h);
            want.invalidate_all_items();
            assert_eq!(
                got.view(),
                want.view(),
                "size ({w}, {h}) scrolled={scrolled}"
            );
            assert_eq!(got.scroll_offset, want.scroll_offset);
            assert_eq!(got.total_height, want.total_height);
            assert_eq!(got.bottom_slack, want.bottom_slack);
            assert_eq!(got.line_offsets, want.line_offsets);
        }
    }
}

#[test]
fn height_resize_retains_message_cache() {
    let mut m = new_model(120, 40);
    m.load_from_session(&resize_history(2), None);
    let _ = m.view();
    let cached = m.rendered_items.len();
    assert!(cached > 0);

    m.set_size(120, 30);
    assert_eq!(m.rendered_items.len(), cached);
    let _ = m.view();
    m.set_size(100, 30);
    assert_eq!(m.rendered_items.len(), 0);
}

#[test]
fn height_resize_during_streaming() {
    for deferred in [false, true] {
        let make_model = || {
            let mut m = new_model(120, 40);
            m.load_from_session(&resize_history(2), None);
            let _ = m.view();
            if deferred {
                m.scroll_page_up();
            }
            m.append_to_last_message("root", "\n\nA streaming paragraph");
            let _ = m.view();
            m
        };
        let mut got = make_model();
        let mut want = make_model();
        for height in [30, 50, 20] {
            got.set_size(120, height);
            want.set_size(120, height);
            want.invalidate_all_items();
            assert_eq!(got.view(), want.view());
            got.append_to_last_message("root", " with **more text**");
            want.append_to_last_message("root", " with **more text**");
            assert_eq!(got.view(), want.view());
        }
        got.scroll_to_bottom_now();
        want.scroll_to_bottom_now();
        assert_eq!(got.view(), want.view());
        assert_eq!(got.total_height, want.total_height);
        assert_eq!(got.scroll_offset, want.scroll_offset);
        assert!(got.deferred_tail.is_empty());
    }
}
