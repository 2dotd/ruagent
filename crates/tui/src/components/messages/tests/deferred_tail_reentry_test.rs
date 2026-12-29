//! Port of `deferred_tail_reentry_test.go`.

use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::image as tuiimage;
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg};
use crate::types::{self, MessageType};

use super::super::common::{lock_msg, shared_message, view_view};
use super::super::Model;
use super::new_model;

pub(super) fn test_deferred_tail_image_uri() -> String {
    use base64::Engine as _;
    let mut img = ::image::RgbaImage::new(2, 1);
    img.put_pixel(0, 0, ::image::Rgba([255, 0, 0, 255]));
    let mut data = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut data),
        ::image::ImageOutputFormat::Png,
    )
    .expect("encode png");
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(data)
    )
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
    let _image_lock = super::image_lock();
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
    let _image_lock = super::image_lock();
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
    let _image_lock = super::image_lock();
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
#[allow(clippy::await_holding_lock)] // serializes the global rendering switch across awaits
async fn finalize_stream_returns_deferred_tail_image_load_command() {
    let _image_lock = super::image_lock();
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
