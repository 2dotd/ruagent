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
use crate::tea::{
    Key, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg,
    PasteMsg, SetClipboardMsg, WindowSizeMsg, KEY_DOWN, KEY_ENTER,
};

use super::elicitation_test::click_body_line;
use super::ElicitationDialog;

fn code_copy_click(d: &ElicitationDialog, index: usize) -> MouseClickMsg {
    assert!(index < d.code_blocks.len());
    let block = &d.code_blocks[index];
    let rel_y = block.line as i32 - d.scrollview.scroll_offset() as i32;
    assert!(rel_y >= 0 && rel_y < d.scrollview.visible_height() as i32);
    let stripped = ansi::strip(&d.body_lines[block.line]);
    let (before, _) = stripped
        .split_once(CODE_BLOCK_COPY_ICON)
        .expect("copy icon on code block line");
    MouseClickMsg(Mouse {
        x: d.scrollable_col + ansi::string_width(before) as i32,
        y: d.scrollable_row + rel_y,
        button: MouseButton::Left,
        ..Default::default()
    })
}

#[test]
fn elicitation_copy_code_blocks() {
    let _guard = clipboard::test_lock();
    let copied: Arc<Mutex<Vec<String>>> = Arc::default();
    let c = copied.clone();
    let _restore = clipboard::set_writer_for_test(move |s| {
        c.lock().unwrap().push(s.to_string());
        Ok(())
    });

    let long_code = format!("  echo '{}'\n    printf '第二行'", "é".repeat(90));
    let message = format!("Run this:\n\n```sh\n{long_code}\n```\n\nNext:\n\n```\nother\n```");
    let schema = json!({"type": "object", "properties": {"ok": {"type": "boolean"}}});
    let mut d = ElicitationDialog::new_inner(&message, Some(&schema), None, "");
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 60,
    }));
    let view = ansi::strip(&d.view());
    assert_eq!(d.code_blocks.len(), 2);
    assert_eq!(view.matches(CODE_BLOCK_COPY_ICON).count(), 2);

    let click = code_copy_click(&d, 0);
    let cmd = d.update(Box::new(click));
    assert!(!cmd.is_none());
    let msgs = collect_msgs(cmd);
    assert_eq!(*copied.lock().unwrap(), vec![long_code.clone()]);
    assert!(msgs
        .iter()
        .any(|m| m.downcast_ref::<SetClipboardMsg>() == Some(&SetClipboardMsg(long_code.clone()))));
    assert!(!d.bool_values.get(&0).copied().unwrap_or(false));

    let click = code_copy_click(&d, 1);
    let cmd = d.update(Box::new(click));
    collect_msgs(cmd);
    assert_eq!(
        *copied.lock().unwrap(),
        vec![long_code, "other".to_string()]
    );

    let mut miss = code_copy_click(&d, 1);
    miss.0.x -= 1;
    let cmd = d.update(Box::new(miss));
    assert!(cmd.is_none());

    let mut right = code_copy_click(&d, 1);
    right.0.button = MouseButton::Right;
    let cmd = d.update(Box::new(right));
    assert!(cmd.is_none());
    assert_eq!(copied.lock().unwrap().len(), 2);

    let line = d.field_starts[0] + d.field_geoms[0].option_starts[0];
    click_body_line(&mut d, line);
    assert!(d.bool_values.get(&0).copied().unwrap_or(false));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert!(!d.bool_values.get(&0).copied().unwrap_or(false));
}

#[test]
fn elicitation_copy_whole_message_and_keep_answer() {
    let _guard = clipboard::test_lock();
    let copied: Arc<Mutex<String>> = Arc::default();
    let c = copied.clone();
    let _restore = clipboard::set_writer_for_test(move |s| {
        *c.lock().unwrap() = s.to_string();
        Ok(())
    });

    let message = "Text and `inline code`\n\n```\nlong command\n```";
    let mut d = ElicitationDialog::new_inner(message, None, None, "");
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 40,
    }));
    let _ = d.view();
    let _ = d.update(Box::new(PasteMsg {
        content: "private answer".to_string(),
    }));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new('o' as u32, KeyMod::CTRL))));
    assert!(!cmd.is_none());
    let msgs = collect_msgs(cmd);
    assert_eq!(*copied.lock().unwrap(), message);
    assert!(!copied.lock().unwrap().contains("private answer"));
    assert!(msgs.iter().any(
        |m| m.downcast_ref::<SetClipboardMsg>() == Some(&SetClipboardMsg(message.to_string()))
    ));
    assert_eq!(d.response_input.value(), "private answer");
    assert!(d.help_pairs(false).contains(&"ctrl+o".to_string()));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    assert!(!cmd.is_none());

    let mut empty = ElicitationDialog::new_inner("", None, None, "");
    assert!(!empty.help_pairs(false).contains(&"ctrl+o".to_string()));
    let cmd = empty.update(Box::new(KeyPressMsg(Key::new('o' as u32, KeyMod::CTRL))));
    assert!(cmd.is_none());
    assert_eq!(*copied.lock().unwrap(), message);
}

#[test]
fn elicitation_copy_scrolled_resized_and_moved() {
    let _guard = clipboard::test_lock();
    let copied: Arc<Mutex<String>> = Arc::default();
    let c = copied.clone();
    let _restore = clipboard::set_writer_for_test(move |s| {
        *c.lock().unwrap() = s.to_string();
        Ok(())
    });

    let message = format!("{}```\nexact command\n```", "A paragraph.\n\n".repeat(30));
    let mut mgr_box = new_dialog_manager();
    let mgr = mgr_box
        .as_any_mut()
        .downcast_mut::<DialogManager>()
        .unwrap();
    let _ = mgr.update(Box::new(WindowSizeMsg {
        width: 110,
        height: 30,
    }));
    let d = Box::new(ElicitationDialog::new_inner(&message, None, None, ""));
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: d,
        originating_event: None,
    }));
    let d_mut = mgr
        .top_dialog()
        .unwrap()
        .as_any_mut()
        .downcast_mut::<ElicitationDialog>()
        .unwrap();
    let _ = d_mut.view();
    assert_eq!(d_mut.code_blocks.len(), 1);
    let block_line = d_mut.code_blocks[0].line;
    assert!(block_line > d_mut.scrollview.visible_height());
    assert!(d_mut
        .code_block_at(
            d_mut.scrollable_col,
            d_mut.scrollable_row + block_line as i32
        )
        .is_none());

    d_mut.scrollview.set_scroll_offset(block_line);
    let _ = d_mut.view();
    let click = code_copy_click(d_mut, 0);
    let cmd = mgr.update(Box::new(click));
    collect_msgs(cmd);
    assert_eq!(*copied.lock().unwrap(), "exact command");

    let _ = mgr.update(Box::new(WindowSizeMsg {
        width: 95,
        height: 28,
    }));
    let d_mut = mgr
        .top_dialog()
        .unwrap()
        .as_any_mut()
        .downcast_mut::<ElicitationDialog>()
        .unwrap();
    let _ = d_mut.view();
    let block_line = d_mut.code_blocks[0].line;
    d_mut.scrollview.set_scroll_offset(block_line);
    let _ = d_mut.view();
    let (row, col) = d_mut.position();
    let _ = mgr.update(Box::new(MouseClickMsg(Mouse {
        x: col + 4,
        y: row + 1,
        button: MouseButton::Left,
        ..Default::default()
    })));
    let _ = mgr.update(Box::new(MouseMotionMsg(Mouse {
        x: col + 9,
        y: row + 3,
        button: MouseButton::Left,
        ..Default::default()
    })));
    let _ = mgr.update(Box::new(MouseReleaseMsg(Mouse {
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(mgr.stack[0].offset_x, 5);
    assert_eq!(mgr.stack[0].offset_y, 2);

    let d_mut = mgr
        .top_dialog()
        .unwrap()
        .as_any_mut()
        .downcast_mut::<ElicitationDialog>()
        .unwrap();
    let mut click = code_copy_click(d_mut, 0);
    click.0.x += 5;
    click.0.y += 2;
    copied.lock().unwrap().clear();
    let cmd = mgr.update(Box::new(click));
    collect_msgs(cmd);
    assert_eq!(*copied.lock().unwrap(), "exact command");
}

#[test]
fn elicitation_copy_help_fits_dialog() {
    let schema = json!({
        "type": "object",
        "properties": {
            "choices": {"type": "array", "items": {"type": "string", "enum": ["a", "b"]}}
        }
    });
    let message = format!("{}```\ncopy me\n```", "Long text.\n\n".repeat(30));
    for (width, height) in [(60, 25), (90, 40), (160, 60)] {
        let mut d = ElicitationDialog::new_inner(&message, Some(&schema), None, "");
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        let view = d.view();
        let l = d.layout();
        assert_eq!(l.dialog_height() as usize, lipgloss::height(&view));
        assert!(lipgloss::width(&view) <= width);
        let stripped = ansi::strip(&view);
        assert!(stripped.contains("ctrl+o"));
        assert!(stripped.contains("esc"));
        assert!(stripped.contains("pgup/pgdn"));
    }
}
