//! Port of `deferred_tail_reentry_test.go`.

use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::image as tuiimage;
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg};
use crate::types::{self, MessageType};

use super::super::common::{lock_msg, shared_message, view_view};
use super::super::Model;
use super::new_model;

pub(super) fn test_deferred_tail_image_uri() -> String {
    // Minimal valid 2x1 PNG (same header structure used in message::tests).
    let png_bytes: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, b'I', b'D', b'A', b'T', 0x08, 0xd7, 0x63, 0xf8,
        0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00,
        0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ];
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::with_capacity(png_bytes.len().div_ceil(3) * 4);
    for chunk in png_bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        b64.push(TABLE[(triple >> 18) & 0x3f] as char);
        b64.push(TABLE[(triple >> 12) & 0x3f] as char);
        b64.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) & 0x3f] as char
        } else {
            '='
        });
        b64.push(if chunk.len() > 2 {
            TABLE[triple & 0x3f] as char
        } else {
            '='
        });
    }
    format!("data:image/png;base64,{b64}")
}

pub(super) fn deferred_tail_fixture() -> (Model, String) {
    tuiimage::set_rendering_enabled(true);
    let mut m = new_model(60, 8);
    m.set_size(60, 8);
    let msg = shared_message(types::agent(
        MessageType::Assistant,
        "root",
        &format!("{}tail-start\n", "history line\n".repeat(40)),
    ));
    let view = m.create_message_view(&msg);
    m.messages.push(msg);
    m.views.push(view);
    let _ = m.view();
    m.scroll_to_top();
    let chunk = "deferred marker line\n".repeat(16);
    m.append_to_last_message("root", &chunk);
    assert!(!m.deferred_tail.is_empty());
    (m, chunk)
}

#[test]
fn deferred_tail_materializes_when_downward_range_intersects() {
    type Case = (&'static str, fn(&mut Model));
    let cases: &[Case] = &[
        ("line-down", |m| {
            let _ = m.scroll_down();
        }),
        ("page-down", |m| {
            let _ = m.scroll_page_down();
        }),
        ("wheel-down", |m| {
            let _ = m.scroll_by_wheel(1);
        }),
        ("end", |m| {
            let _ = m.scroll_to_bottom_now();
        }),
    ];

    for (name, move_fn) in cases {
        let (mut m, chunk) = deferred_tail_fixture();
        if *name != "end" {
            let start = m.line_offsets[m.deferred_tail_index as usize];
            m.set_scroll_offset(start.saturating_sub(m.height));
        }
        move_fn(&mut m);
        assert!(m.deferred_tail.is_empty(), "{name}");
        assert!(lock_msg(m.messages.last().unwrap())
            .content
            .ends_with(&chunk));
        let exact_lines: Vec<String> = (0..m.total_height)
            .map(|i| m.rendered_line(i as isize))
            .collect();
        assert!(exact_lines.join("\n").contains("deferred marker line"));
    }
}

#[test]
fn deferred_tail_materializes_before_scrollbar_geometry_and_drag() {
    let (mut m, chunk) = deferred_tail_fixture();
    let x = m.scrollview.scrollbar_x();
    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y: m.y_pos,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(
        m.deferred_tail.is_empty(),
        "scrollbar click must use exact total height"
    );
    assert!(lock_msg(&m.messages[0]).content.ends_with(&chunk));

    m.update(tea::msg(MouseMotionMsg(Mouse {
        x,
        y: m.y_pos + m.height as i32 - 1,
        ..Default::default()
    })));
    m.update(tea::msg(MouseReleaseMsg(Mouse {
        x,
        y: m.y_pos + m.height as i32 - 1,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!m.scrollview.is_dragging());
}

#[test]
fn finalize_stream_materializes_deferred_tail_without_jumping() {
    let (mut m, chunk) = deferred_tail_fixture();
    let offset = m.scroll_offset;
    m.finalize_stream();
    assert!(m.deferred_tail.is_empty());
    assert_eq!(
        m.scroll_offset, offset,
        "finalization preserves the scrolled-up viewport"
    );
    assert!(lock_msg(&m.messages[0]).content.ends_with(&chunk));
}

#[tokio::test]
async fn finalize_stream_returns_deferred_tail_image_load_command() {
    let (mut m, _) = deferred_tail_fixture();
    let uri = test_deferred_tail_image_uri();
    m.append_to_last_message("root", &format!("![deferred image]({uri})"));

    let cmd = m.finalize_stream();
    assert!(
        !cmd.is_none(),
        "materializing a deferred image must propagate SetMessage's load command"
    );
    let loaded = cmd.run().await.expect("loaded msg");
    let update_cmd = m.update(loaded);
    if !update_cmd.is_none() {
        let _ = update_cmd.run().await;
    }
    let idx = m.views.len() - 1;
    let view = view_view(&m.views[idx]);
    assert!(view.contains("cagent-image"));
}
