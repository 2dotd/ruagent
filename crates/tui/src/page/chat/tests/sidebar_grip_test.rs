use crate::ansi;
use crate::core::layout::Sizeable as _;
use crate::messages::SidebarPosition;
use crate::styles;
use crate::tea::{Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg};

use super::super::chat::{Page as _, SidebarLayoutMode};
use super::super::hittest::{HitTest, MouseTarget};
use super::super::sidebar_grip::{cancel_sidebar_drag, is_resizing_sidebar, DRAG_THRESHOLD};
use super::new_layout_test_page;

#[test]
fn sidebar_grip_preserves_resize_and_toggle_targets() {
    for (position, toggle, direction) in [
        (SidebarPosition::Left, "«", 1i32),
        (SidebarPosition::Right, "»", -1i32),
    ] {
        let mut p = new_layout_test_page(position);
        let _ = p.set_size(p.width, p.height);
        let sl = p.applied_layout;
        let x = (styles::APP_PADDING + sl.handle_x) as i32;
        let mid = (sl.chat_height / 2) as i32;

        let rest = p.render_sidebar_handle(sl.chat_height);
        let st = styles::current();
        let divider = st
            .resize_handle_style
            .clone()
            .foreground(st.separator)
            .render("│");
        let toggle_row = if sl.chat_height > 2 { 1 } else { 0 };
        let expected_lines: Vec<String> = (0..sl.chat_height)
            .map(|r| {
                if r == toggle_row {
                    st.muted_style.render(toggle)
                } else {
                    divider.clone()
                }
            })
            .collect();
        assert_eq!(rest, expected_lines.join("\n"));
        assert_eq!(
            HitTest::new(&mut p).unwrap().at(x, toggle_row as i32),
            MouseTarget::SidebarToggle
        );
        assert_eq!(
            HitTest::new(&mut p).unwrap().at(x, 0),
            MouseTarget::SidebarResizeHandle
        );

        let _ = p.update_sidebar_grip(x, mid);
        assert!(p
            .render_sidebar_handle(sl.chat_height)
            .contains(&st.resize_handle_hover_style.render("│")));

        for (dx, target) in [
            (direction, MouseTarget::Messages),
            (-direction, MouseTarget::Sidebar),
        ] {
            let _ = p.update_sidebar_grip(x + dx, mid);
            let near = p
                .render_sidebar_handle(sl.chat_height)
                .split('\n')
                .nth(mid as usize)
                .unwrap()
                .to_string();
            assert_ne!(near, divider);
            assert_ne!(near, st.resize_handle_hover_style.render("│"));
            assert_eq!(HitTest::new(&mut p).unwrap().at(x + dx, mid), target);

            let _ = p.handle_mouse_click(MouseClickMsg(Mouse::at(x + dx, mid, MouseButton::Left)));
            assert!(!is_resizing_sidebar(&p));
            let _ =
                p.handle_mouse_release(MouseReleaseMsg(Mouse::at(x + dx, mid, MouseButton::Left)));
            let _ = p.update_sidebar_grip(x + 2 * dx, mid);
            assert_eq!(p.render_sidebar_handle(sl.chat_height), rest);
        }

        let _ = p.update_sidebar_grip(x, sl.chat_height as i32);
        assert_eq!(p.render_sidebar_handle(sl.chat_height), rest);

        let _ = p.handle_mouse_click(MouseClickMsg(Mouse::at(x, 0, MouseButton::Left)));
        assert!(is_resizing_sidebar(&p));
        for delta in [DRAG_THRESHOLD - 1, DRAG_THRESHOLD] {
            let _ = p.handle_mouse_motion(MouseMotionMsg(Mouse::at(
                x + direction * delta,
                0,
                MouseButton::Left,
            )));
            let mut want_x = x;
            if delta == DRAG_THRESHOLD {
                want_x += direction * delta;
            }
            assert_eq!(
                (styles::APP_PADDING + p.applied_layout.handle_x) as i32,
                want_x
            );
        }

        let drop_x = x + direction * DRAG_THRESHOLD;
        let _ = p.handle_mouse_release(MouseReleaseMsg(Mouse::at(drop_x, mid, MouseButton::Left)));
        assert_eq!(
            (styles::APP_PADDING + p.applied_layout.handle_x) as i32,
            drop_x
        );
        assert!(p
            .render_sidebar_handle(sl.chat_height)
            .contains(&st.resize_handle_hover_style.render("│")));
    }
}

#[test]
fn sidebar_drag_starts_at_actual_width_and_can_collapse_on_drop() {
    for dock in [SidebarPosition::Left, SidebarPosition::Right] {
        let mut p = new_layout_test_page(dock);
        p.sidebar.set_preferred_width(p.width);
        let _ = p.set_size(p.width, p.height);
        let sl = p.applied_layout;
        let initial = p.get_sidebar_settings();
        assert!(sl.sidebar_width < initial.preferred_width);

        let x = (styles::APP_PADDING + sl.handle_x) as i32;
        let y = (sl.chat_height / 2) as i32;
        let start = Mouse::at(x, y, MouseButton::Left);
        let out = if sl.sidebar_on_left {
            x - sl.sidebar_width as i32
        } else {
            x + sl.sidebar_width as i32
        };

        let _ = p.handle_mouse_click(MouseClickMsg(start));
        let _ = p.handle_mouse_motion(MouseMotionMsg(Mouse::at(out, y, MouseButton::Left)));
        assert_eq!(p.get_sidebar_settings(), initial);
        let _ = p.handle_mouse_release(MouseReleaseMsg(start));
        assert_eq!(p.get_sidebar_settings(), initial);
        assert_eq!(p.applied_layout, sl);

        let _ = p.handle_mouse_click(MouseClickMsg(start));
        let _ = p.handle_mouse_release(MouseReleaseMsg(Mouse::at(out, -1, MouseButton::Left)));
        assert!(!is_resizing_sidebar(&p));
        let _ = cancel_sidebar_drag(&mut p);
        assert_eq!(p.applied_layout.mode, SidebarLayoutMode::Vertical);
    }
}

#[test]
fn sidebar_grip_leaves_toggle_alone_on_short_column() {
    let p = new_layout_test_page(SidebarPosition::Right);
    assert!(p.render_sidebar_handle(0).is_empty());
    assert_eq!(ansi::strip(&p.render_sidebar_handle(1)), "»");
    assert_eq!(ansi::strip(&p.render_sidebar_handle(2)), "»\n│");
}

#[test]
fn sidebar_band_keeps_blank_separator_row() {
    for dock in [
        SidebarPosition::Top,
        SidebarPosition::Bottom,
        SidebarPosition::Right,
    ] {
        let mut p = new_layout_test_page(dock);
        p.sidebar.set_collapsed(true);
        let _ = p.set_size(p.width, p.height);
        let sl = p.compute_sidebar_layout();
        let rendered = ansi::strip(&p.render_collapsed_sidebar(&sl));
        let lines: Vec<&str> = rendered.split('\n').collect();
        assert_eq!(lines.len(), sl.sidebar_height);
        let y = if sl.band_at_bottom {
            0
        } else {
            sl.sidebar_height - 1
        };
        assert_eq!(lines[y], " ".repeat(sl.inner_width));
    }
}

#[test]
fn sidebar_drag_defers_transcript_reflow() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    let _ = p.set_size(p.width, p.height);
    let original = p.applied_layout.chat_width;
    let _ = p.messages.add_user_message(&"long line ".repeat(100));
    let x = (styles::APP_PADDING + p.applied_layout.handle_x) as i32;
    p.start_sidebar_drag(x);
    for dx in [-5i32, -12, -7] {
        let _ = p.handle_mouse_motion(MouseMotionMsg(Mouse::at(x + dx, 0, MouseButton::Left)));
        assert_eq!(p.applied_layout.chat_width as i32, original as i32 + dx);
        assert_eq!(
            p.compute_sidebar_layout().chat_width as i32,
            original as i32 + dx
        );
    }
    let _ = p.handle_mouse_release(MouseReleaseMsg(Mouse::at(x - 7, 0, MouseButton::Left)));
    assert_eq!(p.applied_layout.chat_width, original - 7);
}
