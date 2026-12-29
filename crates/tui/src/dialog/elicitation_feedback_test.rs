use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::ansi;
use crate::clipboard;
use crate::components::markdown::CODE_BLOCK_COPY_ICON;
use crate::core::layout::Model;
use crate::dialog::common::dialog::{Dialog, OpenDialogMsg};
use crate::dialog::dialog::{new as new_dialog_manager, DialogManager, Manager};
use crate::dialog::internal::testutil::collect_msgs;
use crate::lipgloss;
use crate::tea::{Key, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, WindowSizeMsg};

use super::ElicitationDialog;

#[test]
fn elicitation_small_screen_geometry() {
    let schema = json!({
        "type": "object",
        "properties": {
            "choices": {"type": "array", "items": {"type": "string", "enum": ["a", "b"]}}
        }
    });
    let message = "words ".repeat(100);
    for (width, height) in [(40, 12), (28, 25), (60, 10), (100, 24)] {
        let mut d = ElicitationDialog::new_inner(&message, Some(&schema), None, "");
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        let view = d.view();
        assert_eq!(d.layout().dialog_height() as usize, lipgloss::height(&view));
        assert!(lipgloss::height(&view) <= height);
        assert!(lipgloss::width(&view) <= width);
        assert!(d.scrollview.visible_height() >= 1);
    }
}

#[test]
fn elicitation_multiline_title_visible_copy_click() {
    let _guard = clipboard::test_lock();
    let copied: Arc<Mutex<String>> = Arc::default();
    let c = copied.clone();
    let _restore = clipboard::set_writer_for_test(move |s| {
        *c.lock().unwrap() = s.to_string();
        Ok(())
    });

    for title in [
        "first line\nsecond line".to_string(),
        "long title ".repeat(10),
    ] {
        let meta = BTreeMap::from([("cagent/title".to_string(), json!(title))]);
        let mut d = ElicitationDialog::new_inner("```\ncopy me\n```", None, Some(&meta), "");
        let _ = d.update(Box::new(WindowSizeMsg {
            width: 80,
            height: 30,
        }));
        let stripped = ansi::strip(&d.view());
        let (row, col) = d.position();
        let mut found = false;
        for (y, line) in stripped.split('\n').enumerate() {
            let Some((before, _)) = line.split_once(CODE_BLOCK_COPY_ICON) else {
                continue;
            };
            found = true;
            let cmd = d.update(Box::new(MouseClickMsg(Mouse {
                x: col + ansi::string_width(before) as i32,
                y: row + y as i32,
                button: MouseButton::Left,
                ..Default::default()
            })));
            assert!(!cmd.is_none());
            collect_msgs(cmd);
            assert_eq!(*copied.lock().unwrap(), "copy me");
            copied.lock().unwrap().clear();
        }
        assert!(found);
    }
}

#[test]
fn elicitation_whole_message_copy_removes_hidden_controls() {
    let _guard = clipboard::test_lock();
    let copied: Arc<Mutex<String>> = Arc::default();
    let c = copied.clone();
    let _restore = clipboard::set_writer_for_test(move |s| {
        *c.lock().unwrap() = s.to_string();
        Ok(())
    });

    let mut d = ElicitationDialog::new_inner("safe\x1b]0;\rid\r\x07", None, None, "");
    let cmd = d.update(Box::new(KeyPressMsg(Key::new('o' as u32, KeyMod::CTRL))));
    assert!(!cmd.is_none());
    collect_msgs(cmd);
    assert_eq!(*copied.lock().unwrap(), "safe");
}

#[test]
fn dialog_contains_top_uses_offsets() {
    let mut mgr_box = new_dialog_manager();
    let mgr = mgr_box
        .as_any_mut()
        .downcast_mut::<DialogManager>()
        .unwrap();
    let _ = mgr.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 30,
    }));
    let d = Box::new(ElicitationDialog::new_inner("text", None, None, ""));
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: d,
        originating_event: None,
    }));
    let (row, col) = mgr.top_dialog().unwrap().position();
    assert!(mgr.contains_top(col, row));
    assert!(!mgr.contains_top(col - 1, row));
    mgr.stack[0].offset_x = 5;
    mgr.stack[0].offset_y = 3;
    assert!(!mgr.contains_top(col, row));
    assert!(mgr.contains_top(col + 5, row + 3));
}
