use std::sync::Arc;
use std::time::Duration;

use crate::animation::Runtime;
use crate::ansi;
use crate::messages::{SpawnSessionMsg, TabInfo};
use crate::styles;
use crate::tea::{msg, BatchMsg, Cmd, Mouse, MouseButton, MouseClickMsg};

use super::tab::{render_tab, DragRole};
use super::*;

fn run_cmd(cmd: Cmd) -> Option<Msg> {
    tokio::runtime::Runtime::new().unwrap().block_on(cmd.run())
}

fn has_spawn(cmd: Cmd) -> bool {
    let Some(m) = run_cmd(cmd) else {
        return false;
    };
    if m.downcast_ref::<SpawnSessionMsg>().is_some() {
        return true;
    }
    if let Ok(mut batch) = m.downcast::<BatchMsg>() {
        if let Some(last) = batch.0.pop() {
            return has_spawn(last);
        }
    }
    false
}

#[test]
fn single_tab_fits_and_keeps_plus_reachable() {
    let _g = styles::test_lock();
    let mut bar = TabBar::new(Runtime::new_snapshot_runtime(Duration::ZERO), 20);
    assert_eq!(bar.height(), 0);
    bar.set_tabs(
        vec![TabInfo {
            session_id: "root".into(),
            title: "界 Wide Session".into(),
            is_active: true,
            ..Default::default()
        }],
        0,
    );
    assert_eq!(bar.height(), 1);
    for width in [80usize, 11, 5, 3, 2, 1, 0] {
        bar.set_width(width);
        let view = ansi::strip(&bar.view());
        assert!(ansi::string_width(&view) <= width, "width={width}");
        let off = bar.update(msg(MouseClickMsg(Mouse::at(
            width as i32,
            0,
            MouseButton::Left,
        ))));
        assert!(off.is_none());
        if width == 0 {
            assert!(view.is_empty());
            continue;
        }
        let plus = view.find('+').expect("plus present");
        let x = ansi::string_width(&view[..plus]) as i32;
        let cmd = bar.update(msg(MouseClickMsg(Mouse::at(x, 0, MouseButton::Left))));
        assert!(has_spawn(cmd), "width={width}");
        bar.cancel_hover();
        if width == 11 {
            assert!(!view.contains('×'));
        }
    }
}

#[test]
fn tab_activity_uses_editor_surface_only_for_active_tab() {
    let _g = styles::test_lock();
    let original = styles::current_theme();
    for ref_name in ["default", "default-light", "custom"] {
        let theme = if ref_name == "custom" {
            let mut t = styles::default_theme();
            t.colors.background = "#102030".into();
            t.colors.editor_bg = "#304050".into();
            Arc::new(t)
        } else {
            styles::load_theme(ref_name).unwrap()
        };
        styles::apply_theme(Some(theme));
        let st = styles::current();
        let active = render_tab(
            &TabInfo {
                title: "Session".into(),
                is_active: true,
                ..Default::default()
            },
            20,
            DragRole::None,
            Duration::ZERO,
            0.0,
            true,
        );
        let inactive = render_tab(
            &TabInfo {
                title: "Session".into(),
                ..Default::default()
            },
            20,
            DragRole::None,
            Duration::ZERO,
            0.0,
            true,
        );
        assert_eq!(ansi::strip(active.view()), ansi::strip(inactive.view()));
        let (ar, ag, ab) = styles::color_to_rgb(st.editor_bg);
        let (ir, ig, ib) = styles::color_to_rgb(st.background);
        let want_active_bg = format!(
            "48;2;{};{};{}",
            (ar * 255.0).round() as u8,
            (ag * 255.0).round() as u8,
            (ab * 255.0).round() as u8
        );
        let want_inactive_bg = format!(
            "48;2;{};{};{}",
            (ir * 255.0).round() as u8,
            (ig * 255.0).round() as u8,
            (ib * 255.0).round() as u8
        );
        assert!(active.view().contains(&want_active_bg), "{ref_name}");
        assert!(inactive.view().contains(&want_inactive_bg), "{ref_name}");
        assert!(active.view().contains("\x1b[1;") || active.view().contains(";1;"));
        assert!(!inactive.view().contains("\x1b[1;") && !inactive.view().contains(";1;"));
    }
    styles::apply_theme(Some(original));
}

#[test]
fn plus_pulse_survives_tab_addition() {
    let _g = styles::test_lock();
    let ar = Runtime::new_snapshot_runtime(Duration::ZERO);
    let mut bar = TabBar::new(Arc::clone(&ar), 20);
    bar.set_width(60);
    bar.set_tabs(
        vec![TabInfo {
            session_id: "one".into(),
            title: "One".into(),
            is_active: true,
            ..Default::default()
        }],
        0,
    );
    let plain = ansi::strip(&bar.view());
    let (before, _) = plain.split_once('+').expect("plus present");
    let plus_x = ansi::string_width(before) as i32;

    let cmd = bar.update(msg(MouseClickMsg(Mouse::at(plus_x, 0, MouseButton::Left))));
    assert!(has_spawn(cmd));
    assert!(bar.plus_pulse.running());

    bar.set_tabs(
        vec![
            TabInfo {
                session_id: "one".into(),
                title: "One".into(),
                ..Default::default()
            },
            TabInfo {
                session_id: "two".into(),
                title: "Two".into(),
                is_active: true,
                ..Default::default()
            },
        ],
        1,
    );
    assert!(bar.plus_pulse.running());
    assert_eq!(bar.button_hover.len(), 0);

    bar.cancel_hover();
    assert!(!bar.plus_pulse.running());
    assert_eq!(ar.active_count(), 0);
}

#[test]
fn tab_bar_cannot_spawn_hides_plus_and_last_close() {
    let _g = styles::test_lock();
    let mut tb = TabBar::new(Runtime::new_snapshot_runtime(Duration::ZERO), 20);
    tb.set_can_spawn(false);
    tb.set_width(80);
    tb.set_tabs(
        vec![TabInfo {
            session_id: "only".into(),
            title: "Only".into(),
            is_active: true,
            ..Default::default()
        }],
        0,
    );

    let view = ansi::strip(&tb.view());
    assert!(!view.contains('+'));
    assert!(!view.contains('×'));

    let cmd = tb.update(msg(MouseClickMsg(Mouse::at(2, 0, MouseButton::Middle))));
    assert!(cmd.is_none());
}
