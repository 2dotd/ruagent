//! Port of `docker-agent/pkg/tui/dialog/settings_compact_work_test.go`.

use super::settings_test::new_test_settings_dialog;
use super::{SettingsDialog, TAB_BEHAVIOR};
use crate::ansi;
use crate::core::layout::Model;
use crate::dialog::common::dialog::Dialog;
use crate::dialog::internal::testutil::collect_msgs;
use crate::lipgloss;
use crate::messages::{LayoutSettings, PreviewVisibleRepliesMsg, VisibleReplies};
use crate::styles;
use crate::tea::{Key, KeyMod, KeyPressMsg, MouseButton, MouseClickMsg, WindowSizeMsg, KEY_ESCAPE};

fn settings_row_click(d: &mut SettingsDialog, label: &str) -> MouseClickMsg {
    let view = ansi::strip(&d.view());
    let (row, col) = d.position();
    for (y, line) in view.split('\n').enumerate() {
        if let Some(x) = line.find(label) {
            return MouseClickMsg(crate::tea::Mouse {
                x: col + lipgloss::width(&line[..x]) as i32,
                y: row + y as i32,
                button: MouseButton::Left,
                ..Default::default()
            });
        }
    }
    panic!("row not rendered: {label:?} is not visible");
}

#[test]
fn settings_dialog_compact_work_row_mouse_toggles() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 40,
    }));
    d.tab = TAB_BEHAVIOR;
    let _ = d.view();
    let before = d.current.compact_work_log;

    let click = settings_row_click(&mut d, "Compact work log");
    let _ = d.update(Box::new(click));
    assert_ne!(before, d.current.compact_work_log);

    let click = settings_row_click(&mut d, "Compact work log");
    let _ = d.update(Box::new(click));
    assert_eq!(before, d.current.compact_work_log);
}

#[test]
fn settings_dialog_visible_replies_row_mouse_cycles() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 40,
    }));
    d.tab = TAB_BEHAVIOR;
    let _ = d.view();
    assert_eq!(d.current.visible_replies, VisibleReplies::Three);

    let click = settings_row_click(&mut d, "Visible replies");
    let cmd = d.update(Box::new(click));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    let preview = msgs[0]
        .downcast_ref::<PreviewVisibleRepliesMsg>()
        .expect("PreviewVisibleRepliesMsg");
    assert_eq!(preview.policy, VisibleReplies::Five);
    assert_eq!(d.current.visible_replies, VisibleReplies::Five);
}

#[test]
fn settings_dialog_visible_replies_cancel_restores_original() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.original.visible_replies = VisibleReplies::Three;
    d.current.visible_replies = VisibleReplies::Three;
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 40,
    }));
    d.tab = TAB_BEHAVIOR;
    let _ = d.view();

    let click = settings_row_click(&mut d, "Visible replies");
    let _ = d.update(Box::new(click));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    let cancel = msgs
        .iter()
        .find_map(|m| m.downcast_ref::<crate::messages::CancelLayoutPreviewMsg>())
        .expect("CancelLayoutPreviewMsg");
    assert_eq!(cancel.original_visible_replies, VisibleReplies::Three);
}
