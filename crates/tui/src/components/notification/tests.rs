use std::time::Duration;

use crate::ansi;
use crate::lipgloss::{self, new_compositor, Rect};
use crate::styles;
use crate::tea::{msg, Cmd, Msg};

use super::*;

fn run_cmd(cmd: Cmd) -> Option<Msg> {
    tokio::runtime::Runtime::new().unwrap().block_on(cmd.run())
}

fn close_button_coords(n: &mut Manager, id: u64) -> (i32, i32) {
    let st = styles::current();
    for b in n.item_bounds() {
        if b.id == id {
            return close_button_position(&st, b);
        }
    }
    panic!("notification {id} not found");
}

#[test]
fn notification_initial_state() {
    let n = Manager::new();
    assert!(n.items.is_empty());
    assert!(!n.open());
}

#[test]
fn notification_auto_hide_durations() {
    assert_eq!(DEFAULT_DURATION, Manager::new().auto_hide_duration);
}

#[test]
fn notification_show() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    let cmd = n.update(msg(ShowMsg {
        text: "Test notification".into(),
        ..Default::default()
    }));
    assert_eq!(n.items.len(), 1);
    assert_eq!(n.items[0].text, "Test notification");
    assert_eq!(n.items[0].kind, Type::Success);
    assert!(n.open());
    assert!(!n.view().is_empty());
    assert!(!cmd.is_none());
}

#[test]
fn notification_hide() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.update(msg(ShowMsg {
        text: "Test".into(),
        ..Default::default()
    }));
    assert_eq!(n.items.len(), 1);
    n.update(msg(HideMsg::default()));
    assert!(n.items.is_empty());
    assert!(!n.open());
    assert!(n.view().is_empty());
}

#[test]
fn notification_hide_by_id() {
    let mut n = Manager::new();
    n.update(msg(ShowMsg {
        text: "first".into(),
        ..Default::default()
    }));
    n.update(msg(ShowMsg {
        text: "second".into(),
        ..Default::default()
    }));
    assert_eq!(n.items.len(), 2);
    let first_id = n.items[1].id;
    n.update(msg(HideMsg { id: first_id }));
    assert_eq!(n.items.len(), 1);
    assert_eq!(n.items[0].text, "second");
}

#[test]
fn notification_dismiss_by_id() {
    let mut n = Manager::new();
    n.update(msg(ShowMsg {
        text: "dismiss me".into(),
        kind: Type::Warning,
    }));
    let id = n.items[0].id;
    n.update(msg(DismissMsg { id }));
    assert!(n.items.is_empty());
    assert!(!n.open());
}

#[test]
fn notification_position() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "Test".into(),
        ..Default::default()
    }));
    let view = n.view();
    let bounds = &n.item_bounds()[0];
    assert_eq!(
        50 - lipgloss::height(&view) as i32 - NOTIFICATION_PADDING,
        bounds.row
    );
    assert_eq!(
        100 - lipgloss::width(&view) as i32 - NOTIFICATION_PADDING,
        bounds.col
    );
}

#[test]
fn notification_get_layers() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    assert!(n.get_layers().is_empty());
    n.update(msg(ShowMsg {
        text: "Test".into(),
        ..Default::default()
    }));
    assert!(n.get_layers().is_empty());
    n.set_size(100, 50);
    assert_eq!(n.get_layers().len(), 1);
}

#[test]
fn notification_auto_hide_generation() {
    let mut n = Manager::new();
    n.update(msg(ShowMsg {
        text: "auto".into(),
        kind: Type::Info,
    }));
    let id = n.items[0].id;
    assert_eq!(n.items[0].timer_gen, 0);
    n.update(msg(AutoHideMsg { id, generation: 0 }));
    assert!(n.items.is_empty());
}

#[test]
fn notification_stale_timer_ignored() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "hover me".into(),
        kind: Type::Info,
    }));
    let id = n.items[0].id;
    let (row, col) = {
        let b = &n.item_bounds()[0];
        (b.row, b.col)
    };
    let cmd = n.handle_mouse_motion(col + 1, row + 1);
    assert!(cmd.is_none());
    assert_eq!(n.items[0].timer_gen, 1);

    n.update(msg(AutoHideMsg { id, generation: 0 }));
    assert_eq!(n.items.len(), 1);
    assert_eq!(n.items[0].id, id);
}

#[test]
fn notification_hover_enter_leave_restarts_timer() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.auto_hide_duration = Duration::ZERO;
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "hover".into(),
        kind: Type::Info,
    }));
    let id = n.items[0].id;
    let (row, col) = {
        let b = &n.item_bounds()[0];
        (b.row, b.col)
    };

    let cmd = n.handle_mouse_motion(col + 1, row + 1);
    assert!(cmd.is_none());
    assert_eq!(n.hovered_id, id);
    assert_eq!(n.items[0].timer_gen, 1);

    let cmd = n.handle_mouse_motion(0, 0);
    assert!(!cmd.is_none());
    assert_eq!(n.hovered_id, 0);

    let m = run_cmd(cmd).unwrap();
    let auto = m.downcast_ref::<AutoHideMsg>().unwrap();
    assert_eq!(auto.id, id);
    assert_eq!(auto.generation, 1);
}

#[test]
fn notification_warning_hover_enter_leave_restarts_timer() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.auto_hide_duration = Duration::ZERO;
    n.set_size(100, 50);
    let show_cmd = n.update(msg(ShowMsg {
        text: "warning".into(),
        kind: Type::Warning,
    }));
    assert!(!show_cmd.is_none());
    let id = n.items[0].id;
    let (row, col) = {
        let b = &n.item_bounds()[0];
        (b.row, b.col)
    };

    let cmd = n.handle_mouse_motion(col + 1, row + 1);
    assert!(cmd.is_none());
    assert_eq!(n.hovered_id, id);
    assert_eq!(n.items[0].timer_gen, 1);

    let cmd = n.handle_mouse_motion(0, 0);
    assert!(!cmd.is_none());
    assert_eq!(n.hovered_id, 0);

    let m = run_cmd(cmd).unwrap();
    let auto = m.downcast_ref::<AutoHideMsg>().unwrap();
    assert_eq!(auto.id, id);
    assert_eq!(auto.generation, 1);
}

#[test]
fn notification_close_button_hit() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "close".into(),
        kind: Type::Warning,
    }));
    let id = n.items[0].id;
    let (x, y) = close_button_coords(&mut n, id);
    assert_eq!(n.close_button_hit(x, y), Some(id));
}

#[test]
fn notification_close_button_hit_with_wide_text() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "wide 🚀 漢字".into(),
        kind: Type::Info,
    }));
    let id = n.items[0].id;
    let (x, y) = close_button_coords(&mut n, id);
    assert_eq!(n.close_button_hit(x, y), Some(id));
    let stripped = ansi::strip(&n.view());
    let plain_line = stripped.split('\n').nth(1).unwrap();
    assert!(plain_line.contains(CLOSE_GLYPH));
}

#[test]
fn notification_handle_click_dismisses_only_close_button() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "click".into(),
        kind: Type::Warning,
    }));
    let id = n.items[0].id;
    let (x, y) = close_button_coords(&mut n, id);

    assert!(n.handle_click(x - 2, y).is_none());

    let cmd = n.handle_click(x, y);
    assert!(!cmd.is_none());
    let m = run_cmd(cmd).unwrap();
    let dismiss = *m.downcast_ref::<DismissMsg>().unwrap();
    assert_eq!(dismiss.id, id);

    n.update(msg(dismiss));
    assert!(n.items.is_empty());
}

#[test]
fn notification_stacking_layer_basics() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "old".into(),
        ..Default::default()
    }));
    n.update(msg(ShowMsg {
        text: "new".into(),
        ..Default::default()
    }));

    let view = ansi::strip(&n.view());
    assert!(view.contains("old"));
    assert!(view.contains("new"));
    assert!(view.find("old").unwrap() < view.find("new").unwrap());
    assert_eq!(n.get_layers().len(), 2);
    let view_h = lipgloss::height(&n.view()) as i32;
    let bounds = n.item_bounds();
    assert_eq!(bounds.len(), 2);
    assert_eq!(50 - view_h - NOTIFICATION_PADDING, bounds[0].row);
    assert!(bounds[0].row < bounds[1].row);
}

#[test]
fn notification_close_glyph_and_padding_regression() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.update(msg(ShowMsg {
        text: "glyph".into(),
        ..Default::default()
    }));
    let plain = ansi::strip(&n.view());
    assert!(plain.contains(CLOSE_GLYPH));
    assert!(!plain.contains("[x]"));
    let st = styles::current();
    assert_eq!(st.notification_style.get_padding_right(), 3);
    assert_eq!(st.notification_info_style.get_padding_right(), 3);
    assert_eq!(st.notification_warning_style.get_padding_right(), 3);
    assert_eq!(st.notification_error_style.get_padding_right(), 3);
}

#[test]
fn notification_warnings_auto_hide() {
    let mut n = Manager::new();
    n.auto_hide_duration = Duration::ZERO;
    let cmd = n.update(msg(ShowMsg {
        text: "warn".into(),
        kind: Type::Warning,
    }));
    assert!(!cmd.is_none());
    assert_eq!(n.items.len(), 1);
    let warn_id = n.items[0].id;
    let m = run_cmd(cmd).unwrap();
    let auto = *m.downcast_ref::<AutoHideMsg>().unwrap();
    assert_eq!(auto.id, warn_id);
    assert_eq!(auto.generation, 0);
    n.update(msg(auto));
    assert!(n.items.is_empty());
}

#[test]
fn notification_error_auto_hides() {
    let mut n = Manager::new();
    n.auto_hide_duration = Duration::ZERO;
    let cmd = n.update(msg(ShowMsg {
        text: "err".into(),
        kind: Type::Error,
    }));
    assert!(!cmd.is_none());
    assert_eq!(n.items.len(), 1);
    let err_id = n.items[0].id;
    let m = run_cmd(cmd).unwrap();
    let auto = *m.downcast_ref::<AutoHideMsg>().unwrap();
    assert_eq!(auto.id, err_id);
    assert_eq!(auto.generation, 0);
    n.update(msg(auto));
    assert!(n.items.is_empty());
}

#[test]
fn notification_error_hover_enter_leave_restarts_timer() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.auto_hide_duration = Duration::ZERO;
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "err".into(),
        kind: Type::Error,
    }));
    let id = n.items[0].id;
    let (row, col) = {
        let b = &n.item_bounds()[0];
        (b.row, b.col)
    };

    let cmd = n.handle_mouse_motion(col + 1, row + 1);
    assert!(cmd.is_none());
    assert_eq!(n.hovered_id, id);
    assert_eq!(n.items[0].timer_gen, 1);

    n.update(msg(AutoHideMsg { id, generation: 0 }));
    assert_eq!(n.items.len(), 1);

    let cmd = n.handle_mouse_motion(0, 0);
    assert!(!cmd.is_none());
    assert_eq!(n.hovered_id, 0);

    let m = run_cmd(cmd).unwrap();
    let auto = m.downcast_ref::<AutoHideMsg>().unwrap();
    assert_eq!(auto.id, id);
    assert_eq!(auto.generation, 1);
}

#[test]
fn notification_error_autodetect_auto_hides() {
    let mut n = Manager::new();
    n.auto_hide_duration = Duration::ZERO;
    let cmd = n.update(msg(ShowMsg {
        text: "operation failed".into(),
        ..Default::default()
    }));
    assert!(!cmd.is_none());
    assert_eq!(n.items[0].kind, Type::Error);
}

#[test]
fn notification_body_hit() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "copy this".into(),
        kind: Type::Info,
    }));
    let id = n.items[0].id;
    let (row, col) = {
        let b = &n.item_bounds()[0];
        (b.row, b.col)
    };
    assert_eq!(
        n.body_hit(col + 1, row + 1),
        Some((id, "copy this".to_string()))
    );
    let (cx, cy) = close_button_coords(&mut n, id);
    assert_eq!(n.body_hit(cx, cy), None);
}

#[test]
fn notification_copy_hit_requires_hovered_body() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(120, 50);
    n.update(msg(ShowMsg {
        text: "copy this".into(),
        kind: Type::Info,
    }));
    let id = n.items[0].id;
    let (body_x, body_y) = {
        let b = &n.item_bounds()[0];
        (b.col + 1, b.row + 1)
    };

    assert_eq!(n.copy_hit(body_x, body_y), None);

    n.handle_mouse_motion(body_x, body_y);
    assert_eq!(
        n.copy_hit(body_x, body_y),
        Some((id, "copy this".to_string()))
    );

    let (cx, cy) = close_button_coords(&mut n, id);
    n.handle_mouse_motion(cx, cy);
    assert_eq!(n.copy_hit(cx, cy), None);
}

#[test]
fn notification_hover_and_copied_labels() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(120, 50);
    n.update(msg(ShowMsg {
        text: "copyable notification with enough width".into(),
        kind: Type::Info,
    }));
    let id = n.items[0].id;
    let (row, col) = {
        let b = &n.item_bounds()[0];
        (b.row, b.col)
    };

    n.handle_mouse_motion(col + 1, row + 1);
    assert!(ansi::strip(&n.view()).contains(HOVER_LABEL));

    n.mark_copied(id);
    assert!(ansi::strip(&n.view()).contains(COPIED_LABEL));

    let (cx, cy) = close_button_coords(&mut n, id);
    n.handle_mouse_motion(cx, cy);
    assert!(ansi::strip(&n.view()).contains(CLOSE_LABEL));

    n.handle_mouse_motion(0, 20);
    assert!(!ansi::strip(&n.view()).contains(COPIED_LABEL));
}

#[test]
fn notification_hide_all_clears_copied_state() {
    let mut n = Manager::new();
    n.set_size(100, 50);
    n.update(msg(ShowMsg {
        text: "copy".into(),
        kind: Type::Info,
    }));
    let id = n.items[0].id;
    n.mark_copied(id);
    assert_eq!(n.copied_id, id);

    n.update(msg(HideMsg::default()));
    assert!(n.items.is_empty());
    assert_eq!(n.hovered_id, 0);
    assert_eq!(n.close_hovered_id, 0);
    assert_eq!(n.copied_id, 0);
}

#[test]
fn notification_avoidance_clips_overflow_and_hit_targets() {
    let _g = styles::test_lock();
    let tall = format!("{}last line", "tall toast\n".repeat(22));
    for (name, count, text, clip_row) in [
        ("seven toasts", 7usize, "toast", 19i32),
        ("tall toast", 1, tall.as_str(), 19),
        ("no room", 1, tall.as_str(), 0),
    ] {
        let mut n = Manager::new();
        n.set_size(80, 24);
        for _ in 0..count {
            n.update(msg(ShowMsg {
                text: text.into(),
                ..Default::default()
            }));
        }
        let st = styles::current();
        let (x, y) = {
            let bounds = n.item_bounds();
            let (cx, cy) = close_button_position(&st, bounds.last().unwrap());
            (cx, cy - n.layout.top)
        };
        let input = Rect::new(x - 1, clip_row, x + 1, clip_row + 2);
        n.set_avoidance(None, &[input]);
        let layers = n.get_layers();
        if clip_row == 0 {
            assert!(layers.is_empty(), "{name}");
        } else {
            assert!(!layers.is_empty(), "{name}");
            let rendered = new_compositor(&layers);
            assert_eq!(rendered.bounds().max_y, clip_row, "{name}");
            let first = n.item_bounds()[0].clone();
            let (cx, cy) = close_button_position(&st, &first);
            assert_eq!(n.close_button_hit(cx, cy), Some(first.id), "{name}");
            assert!(
                n.body_hit(x - 1, clip_row - 1).is_some(),
                "{name}: the portion above the clip stays clickable"
            );
        }
        assert!(
            n.body_hit(x - 1, clip_row).is_none(),
            "{name}: the clipped portion is not clickable"
        );
        n.handle_mouse_motion(x - 1, clip_row);
        assert_eq!(n.hovered_id, 0, "{name}");
        if y >= clip_row {
            assert!(
                n.close_button_hit(x, y).is_none(),
                "{name}: a clipped close glyph is not clickable"
            );
        }
        n.set_avoidance(None, &[]);
        assert!(
            !n.get_layers().is_empty(),
            "{name}: temporary clipping does not drop a notification"
        );
        assert_eq!(n.items.len(), count, "{name}");
    }
}

#[test]
fn notification_clips_to_terminal() {
    let _g = styles::test_lock();
    let mut n = Manager::new();
    n.set_size(3, 2);
    n.update(msg(ShowMsg {
        text: "界".into(),
        ..Default::default()
    }));
    n.update(msg(ShowMsg {
        text: "語".into(),
        ..Default::default()
    }));
    let layers = n.get_layers();
    assert_eq!(layers.len(), 1, "the second item has no visible rows");
    assert_eq!(Rect::new(0, 0, 3, 2), new_compositor(&layers).bounds());
    assert!(
        !ansi::strip(&layers[0].content).contains(CLOSE_GLYPH),
        "the close glyph is beyond the right edge"
    );
    assert!(
        n.body_hit(2, 1).is_some(),
        "the clipped item still covers its visible cells"
    );
    let first = n.item_bounds()[0].clone();
    let (x, y) = close_button_position(&styles::current(), &first);
    assert!(x >= 3);
    assert!(n.handle_click(x, y).is_none());
    assert!(
        n.body_hit(1, 2).is_none(),
        "the bottom of the item is not visible"
    );
}
