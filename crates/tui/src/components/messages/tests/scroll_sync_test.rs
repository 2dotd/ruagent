//! Port of `scroll_sync_test.go`.

use std::sync::Arc;

use crate::animation::Runtime;
use crate::core::layout::Model as LayoutModel;
use crate::tea::{
    self, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg,
    KEY_UP,
};

use super::super::selection::DebouncedCopyMsg;
use super::super::Model;
use super::{new_model, new_state};

#[test]
fn mouse_release_preserves_scroll_before_view() {
    for (name, initial) in [
        ("short", "start\n\n".to_string()),
        ("long", "history paragraph\n\n".repeat(40)),
    ] {
        let mut m = new_model(80, 12);
        m.append_to_last_message("root", &initial);
        let _ = m.view();

        m.append_to_last_message("root", &"new paragraph\n\n".repeat(40));
        let offset = m.scroll_offset;
        assert!(offset > 0, "{name}");
        assert!(!m.user_has_scrolled, "{name}");

        m.update(tea::msg(MouseReleaseMsg(Mouse {
            x: 20,
            y: 6,
            button: MouseButton::Left,
            ..Default::default()
        })));
        assert_eq!(m.scroll_offset, offset, "{name}");
        assert!(!m.user_has_scrolled, "{name}");
        let _ = m.view();
        assert_eq!(m.scroll_offset, offset, "{name}");
    }
}

#[test]
fn scrollbar_release_ends_interrupted_selection() {
    let mut m = new_model(80, 12);
    m.append_to_last_message("root", &"history paragraph\n\n".repeat(40));
    let _ = m.view();

    m.update(tea::msg(MouseClickMsg(Mouse {
        x: 10,
        y: 6,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(m.is_selecting());

    let x = m.scrollview.scrollbar_x();
    let h = m.height as i32;
    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y: h - 1,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(m.is_scrollbar_dragging());
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x,
        y: h - 3,
        button: MouseButton::Left,
        ..Default::default()
    })));
    m.update(tea::msg(MouseReleaseMsg(Mouse {
        x,
        y: h - 3,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!m.is_scrollbar_dragging());
    assert!(!m.is_selecting());

    let offset = m.scroll_offset;
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 10,
        y: 0,
        ..Default::default()
    })));
    assert_eq!(m.scroll_offset, offset);
}

#[tokio::test]
async fn settled_scrollbar_release_ends_interrupted_selection() {
    let ar = Runtime::new();
    let mut m = Model::new_scrollable_view(Arc::clone(&ar), 80, 12, new_state(), Vec::new());
    m.append_to_last_message("root", &"history paragraph\n\n".repeat(40));
    let _ = m.view();

    m.update(tea::msg(MouseClickMsg(Mouse {
        x: 10,
        y: 6,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(m.is_selecting());

    let x = m.scrollview.scrollbar_x();
    let y = m.height as i32 - 3;
    let mut cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y: m.height as i32 - 1,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(m.is_scrollbar_dragging());
    assert!(!cmd.is_none());

    let motion_cmd = m.update(tea::msg(MouseMotionMsg(Mouse {
        x: x - 5,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(motion_cmd.is_none());

    while !cmd.is_none() {
        if let Some(msg) = cmd.run().await {
            if let Some(raw_tick) = msg.downcast_ref::<crate::animation::TickMsg>() {
                let (accepted, ok) = ar.accept(raw_tick.clone());
                if ok {
                    let _ = m.update(tea::msg(accepted));
                }
            }
        }
        cmd = ar.continue_();
    }
    assert!(!ar.has_active());

    let release_cmd = m.update(tea::msg(MouseReleaseMsg(Mouse {
        x: x - 5,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!m.is_scrollbar_dragging());
    assert!(!release_cmd.is_none());
    assert!(!m.is_selecting());
}

#[test]
fn ignored_scrollbar_click_preserves_scroll_before_view() {
    for button in [MouseButton::Right, MouseButton::Middle] {
        let mut m = new_model(80, 12);
        m.append_to_last_message("root", "start\n\n");
        let _ = m.view();
        m.append_to_last_message("root", &"new paragraph\n\n".repeat(40));
        let offset = m.scroll_offset;
        assert!(offset > 0);

        let x = m.scrollview.scrollbar_x();
        m.update(tea::msg(MouseClickMsg(Mouse {
            x,
            y: 6,
            button,
            ..Default::default()
        })));
        m.update(tea::msg(MouseReleaseMsg(Mouse {
            x,
            y: 6,
            button,
            ..Default::default()
        })));
        assert_eq!(m.scroll_offset, offset);
        assert!(!m.user_has_scrolled);
        assert!(!m.is_scrollbar_dragging());
    }
}

#[test]
fn scrollbar_uses_current_geometry_before_view() {
    for grab_before_stream in [false, true] {
        let mut m = new_model(80, 12);
        m.append_to_last_message("root", &"history paragraph\n\n".repeat(40));
        let _ = m.view();
        let (x, y) = (m.scrollview.scrollbar_x(), m.height as i32 - 1);
        if grab_before_stream {
            m.update(tea::msg(MouseClickMsg(Mouse {
                x,
                y,
                button: MouseButton::Left,
                ..Default::default()
            })));
            assert!(m.is_scrollbar_dragging());
        }
        m.append_to_last_message("root", &"new paragraph\n\n".repeat(40));
        let offset = m.scroll_offset;
        assert!(offset > 0);
        if !grab_before_stream {
            m.update(tea::msg(MouseClickMsg(Mouse {
                x,
                y,
                button: MouseButton::Left,
                ..Default::default()
            })));
            assert!(m.is_scrollbar_dragging());
            assert_eq!(m.scroll_offset, offset);
        }
        m.update(tea::msg(MouseReleaseMsg(Mouse {
            x,
            y,
            button: MouseButton::Left,
            ..Default::default()
        })));
        assert!(!m.is_scrollbar_dragging());
        assert_eq!(m.scroll_offset, offset);
        assert!(!m.user_has_scrolled);
    }
}

#[tokio::test]
async fn scroll_to_bottom_reconciles_dirty_geometry() {
    for hover in [false, true] {
        let mut m = new_model(80, 12);
        m.append_to_last_message(
            "root",
            &format!(
                "START-OF-CONVERSATION\n\n{}",
                "history paragraph\n\n".repeat(40)
            ),
        );
        m.add_assistant_message("root", "");
        let _ = m.view();
        assert!(m.scroll_offset > 0);

        m.append_to_last_message("root", "LATEST-RESPONSE\n\n");
        assert_eq!(m.total_height, 0);
        let msg = m.scroll_to_bottom().run().await.expect("scroll msg");
        m.update(msg);
        assert!(m.scroll_offset > 0);
        if hover {
            m.update(tea::msg(MouseMotionMsg(Mouse {
                x: 20,
                y: 6,
                ..Default::default()
            })));
        }
        let frame = m.view();
        assert!(frame.contains("LATEST-RESPONSE"));
        assert!(!frame.contains("START-OF-CONVERSATION"));
        assert!(!m.user_has_scrolled);
        assert_eq!(m.scroll_offset, m.total_scrollable_height() - m.height);

        m.append_to_last_message(
            "root",
            &format!("{}STILL-FOLLOWING\n\n", "new paragraph\n\n".repeat(20)),
        );
        assert!(m.view().contains("STILL-FOLLOWING"));
    }
}

#[test]
fn interaction_reconciles_dirty_geometry_without_scroll_command() {
    type Interaction = (&'static str, fn(&mut Model));
    let interactions: &[Interaction] = &[
        ("hover", |m| {
            m.update(tea::msg(MouseMotionMsg(Mouse {
                x: 20,
                y: 6,
                ..Default::default()
            })));
        }),
        ("click", |m| {
            m.update(tea::msg(MouseClickMsg(Mouse {
                x: 20,
                y: 6,
                button: MouseButton::Left,
                ..Default::default()
            })));
            assert_eq!(m.selection.start_line, m.scroll_offset + 6);
        }),
        ("copy", |m| {
            m.selection.active = true;
            m.selection.start_line = 5;
            m.selection.start_col = 0;
            m.selection.end_line = 5;
            m.selection.end_col = 30;
            let cmd = m.update(tea::msg(DebouncedCopyMsg {
                click_id: m.selection.pending_copy_id,
            }));
            assert!(!cmd.is_none());
        }),
    ];

    for (name, run) in interactions {
        for scrolled in [false, true] {
            let mut m = new_model(80, 12);
            m.append_to_last_message("root", &"history paragraph\n\n".repeat(40));
            m.add_assistant_message("root", "");
            let _ = m.view();
            if scrolled {
                m.scroll_page_up();
            }
            let offset = m.scroll_offset;
            assert!(offset > 0, "{name}");

            let cmd = m.append_to_last_message(
                "root",
                &format!("{}LATEST-RESPONSE\n\n", "new paragraph\n\n".repeat(40)),
            );
            assert!(cmd.is_none(), "{name}");
            assert!(m.render_dirty);
            run(&mut m);
            let frame = m.view();
            assert_eq!(m.user_has_scrolled, scrolled, "{name}");
            if scrolled {
                assert_eq!(m.scroll_offset, offset, "{name}");
                if *name == "hover" {
                    assert!(!m.deferred_tail.is_empty());
                }
                assert!(!frame.contains("LATEST-RESPONSE"));
            } else {
                assert!(frame.contains("LATEST-RESPONSE"));
                assert_eq!(m.scroll_offset, m.total_scrollable_height() - m.height);
                m.append_to_last_message(
                    "root",
                    &format!("{}STILL-FOLLOWING\n\n", "new paragraph\n\n".repeat(20)),
                );
                assert!(m.view().contains("STILL-FOLLOWING"));
            }
        }
    }
}

#[test]
fn geometry_reconciliation_preserves_keyboard_message_selection() {
    use crate::core::layout::Focusable;
    let mut m = new_model(80, 12);
    m.append_to_last_message(
        "root",
        &format!("EARLIER-MESSAGE\n\n{}", "history paragraph\n\n".repeat(40)),
    );
    m.add_user_message("next question");
    m.append_to_last_message("root", "LATEST-RESPONSE\n\n");
    let _ = m.view();
    m.focus();
    m.update(tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
    assert_eq!(m.selected_message_index, 0);
    assert!(!m.user_has_scrolled);
    let offset = m.scroll_offset;
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 20,
        y: 6,
        ..Default::default()
    })));
    assert!(m.view().contains("EARLIER-MESSAGE"));
    assert_eq!(m.scroll_offset, offset);
}
