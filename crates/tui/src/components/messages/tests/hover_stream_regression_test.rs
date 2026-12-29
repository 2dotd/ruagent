//! Port of `hover_stream_regression_test.go`.

use crate::ansi;
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::tea::{
    self, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg,
};
use crate::types::{self, MessageType};

use super::super::common::{lock_msg, shared_message};
use super::super::Model;
use super::new_model;

pub(super) fn active_hover_stream(paragraphs: usize) -> Model {
    let mut m = new_model(80, 12);
    m.set_size(80, 12);
    let content = format!(
        "## stream\n\n{}```go\nfmt.Println(\"tail\")\n```\n",
        "paragraph **bold** [link](https://example.com) λ界\n\n".repeat(paragraphs)
    );
    let msg = shared_message(types::agent(MessageType::Assistant, "root", &content));
    let view = m.create_message_view(&msg);
    m.messages.push(msg);
    m.views.push(view);
    let _ = m.view();
    m.scroll_to_bottom_now();
    let _ = m.view();
    m
}

fn line_widths(s: &str) -> Vec<usize> {
    s.strip_suffix('\n')
        .unwrap_or(s)
        .split('\n')
        .map(ansi::string_width)
        .collect()
}

#[test]
fn virtual_active_suffix_content_intersects_flattened_prefix_boundary() {
    let mut m = active_hover_stream(160);
    assert!(m.active_segments.is_some());
    m.scroll_offset = m.rendered_lines.len().saturating_sub(m.height / 2);
    let frame = m.view();
    let plain = ansi::strip(&frame);
    assert!(
        !plain.trim().is_empty(),
        "viewport intersecting virtual suffix blanked"
    );
    assert!(
        plain.contains("paragraph"),
        "stable active prefix disappeared"
    );
    assert_eq!(frame.matches('\n').count(), m.height - 1);
}

#[test]
fn virtual_active_suffix_movement_matrix_never_blanks() {
    type Move = (&'static str, fn(&mut Model));
    let moves: &[Move] = &[
        ("wheel-up-down", |m| {
            m.scroll_by_wheel(-1);
            m.scroll_by_wheel(1);
        }),
        ("page-up-down", |m| {
            m.scroll_page_up();
            m.scroll_page_down();
        }),
        ("key-home-end", |m| {
            m.update(tea::msg(KeyPressMsg::rune('g')));
            m.update(tea::msg(KeyPressMsg::rune('G')));
        }),
        ("line-up-down", |m| {
            m.scroll_up();
            m.scroll_down();
        }),
        ("scrollbar-drag", |m| {
            let x = m.scrollview.scrollbar_x();
            let h = m.height as i32;
            let y_pos = m.y_pos;
            m.update(tea::msg(MouseClickMsg(Mouse {
                x,
                y: y_pos + h - 1,
                button: MouseButton::Left,
                ..Default::default()
            })));
            m.update(tea::msg(MouseMotionMsg(Mouse {
                x,
                y: y_pos,
                ..Default::default()
            })));
            m.update(tea::msg(MouseMotionMsg(Mouse {
                x,
                y: y_pos + h - 1,
                ..Default::default()
            })));
            m.update(tea::msg(MouseReleaseMsg(Mouse {
                x,
                y: y_pos + h - 1,
                button: MouseButton::Left,
                ..Default::default()
            })));
        }),
    ];

    for (name, move_fn) in moves {
        let mut m = active_hover_stream(160);
        move_fn(&mut m);
        m.scroll_to_bottom_now();
        let frame = m.view();
        let plain = ansi::strip(&frame);
        assert!(
            !plain.trim().is_empty(),
            "{name}: intersecting virtual suffix viewport blanked"
        );
        assert!(
            plain.contains("fmt.Println(\"tail\")"),
            "{name}: exact bottom dropped active tail"
        );
        assert_eq!(
            frame.matches('\n').count(),
            m.height - 1,
            "{name}: viewport height"
        );
        for w in line_widths(&frame) {
            assert_eq!(w, m.width, "{name}: viewport width");
        }
        assert_eq!(
            m.scroll_offset,
            m.total_height - m.height,
            "{name}: exact bottom offset"
        );
        let seg = m.active_segments.as_ref().unwrap();
        assert_eq!(
            m.total_height,
            seg.start + seg.height(),
            "{name}: active segment boundary"
        );
    }
}

#[test]
fn pending_assistant_hover_does_not_change_frame_geometry() {
    let mut m = new_model(48, 6);
    m.set_size(48, 6);
    let msg = shared_message(types::agent(MessageType::Assistant, "root", ""));
    let view = m.create_message_view(&msg);
    m.messages.push(msg);
    m.views.push(view);
    let before = m.view();
    let (before_total, before_offset, before_deferred) =
        (m.total_height, m.scroll_offset, m.deferred_tail.len());

    for _ in 0..20 {
        m.update(tea::msg(MouseMotionMsg(Mouse {
            x: 12,
            y: 0,
            ..Default::default()
        })));
        let hovered = m.view();
        assert_eq!(line_widths(&before), line_widths(&hovered));
        assert_eq!(before.matches('\n').count(), hovered.matches('\n').count());
        assert!(
            !ansi::strip(&hovered).trim().is_empty(),
            "pending spinner must remain visible"
        );
        m.update(tea::msg(MouseMotionMsg(Mouse {
            x: 12,
            y: m.height as i32 + 2,
            ..Default::default()
        })));
        assert_eq!(m.view(), before);
        assert_eq!(m.total_height, before_total);
        assert_eq!(m.scroll_offset, before_offset);
        assert_eq!(m.deferred_tail.len(), before_deferred);
    }
}

#[test]
fn active_stream_hover_preserves_follow_geometry() {
    let mut m = active_hover_stream(160);
    assert!(!m.user_has_scrolled);
    let (before_total, before_offset) = (m.total_height, m.scroll_offset);
    let before_max = m.total_scrollable_height().saturating_sub(m.height);
    let before_viewport = m.view();
    let v0 = m.views[0].clone();
    let before_item = m.render_item(0, &v0);
    let before_seg = before_item.segments.as_ref().expect("segments");

    let line = m.total_height - 2;
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 20,
        y: (line - m.scroll_offset) as i32,
        ..Default::default()
    })));
    let after_viewport = m.view();
    let after_item = m.render_item(0, &v0);
    let after_seg = after_item.segments.as_ref().expect("segments");

    assert_eq!(m.hovered_message_index, 0);
    assert_eq!(after_item.height, before_item.height);
    assert_eq!(line_widths(&after_viewport), line_widths(&before_viewport));
    assert_eq!(
        after_viewport.matches('\n').count(),
        before_viewport.matches('\n').count()
    );
    assert_eq!(m.total_height, before_total);
    assert_eq!(m.scroll_offset, before_offset);
    assert_eq!(
        m.total_scrollable_height().saturating_sub(m.height),
        before_max
    );
    assert!(!m.user_has_scrolled);
    assert_ne!(after_seg.header.join("\n"), before_seg.header.join("\n"));
    assert_eq!(
        line_widths(&after_seg.header.join("\n")),
        line_widths(&before_seg.header.join("\n"))
    );
    assert!(ansi::strip(&after_seg.header.join("\n")).contains("copy"));
}

#[test]
fn deferred_tail_bottom_reentry_materializes_and_refreshes_once() {
    for paragraphs in [40, 400] {
        let mut m = active_hover_stream(paragraphs);
        m.update(tea::msg(MouseMotionMsg(Mouse {
            x: 20,
            y: m.height as i32 - 2,
            ..Default::default()
        })));
        let _ = m.view();
        m.scroll_page_up();
        assert!(m.user_has_scrolled);
        let mut deferred = String::new();
        for i in 0..100 {
            let chunk = format!("deferred-{i:03} **bold** [link](https://example.com) λ界\n\n");
            deferred.push_str(&chunk);
            m.append_to_last_message("root", &chunk);
        }
        assert!(!m.deferred_tail.is_empty());

        m.scroll_to_bottom_now();
        let _ = m.view();
        assert!(m.deferred_tail.is_empty());
        assert_eq!(m.deferred_tail_index, -1);
        assert!(m.active_segments.is_some());
        assert!(!m.user_has_scrolled);
        assert!(lock_msg(&m.messages[0]).content.ends_with(&deferred));

        let stable_len = m.active_segments.as_ref().unwrap().stable.len();
        for i in 0..20 {
            m.append_to_last_message("root", &format!("follow-{i:03} `code`\n\n"));
            let _ = m.view();
        }
        assert!(m.deferred_tail.is_empty());
        let seg = m.active_segments.as_ref().unwrap();
        assert!(seg.stable.len() >= stable_len);
        assert!(seg.tail.len() <= 32);
        assert!(!m.user_has_scrolled);
    }
}
