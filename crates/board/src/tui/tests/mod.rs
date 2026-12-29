//! Ports of `pkg/board/tui/*_test.go`. Go's `TestMain` runs with a temp
//! HOME; these tests only read the user config (key bindings, config path
//! hint) and never write it.

mod animation_test;
mod degenerate_size_test;
mod dialogs_test;
mod dirpicker_test;
mod tui_test;
mod view_test;

use std::any::Any;
use std::path::Path;

use ruagent_tui::tea::{
    self, Cmd, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg,
    MouseReleaseMsg, MouseWheelMsg, Msg, KEY_BACKSPACE, KEY_DOWN, KEY_ENTER, KEY_ESCAPE,
};
use tempfile::TempDir;

use super::BoardModel;
use crate::model::{Card, Column};

/// Go `keyPress`.
pub(super) fn key_press(s: &str) -> KeyPressMsg {
    let mut chars = s.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return KeyPressMsg::rune(c);
    }
    let code = match s {
        "enter" => KEY_ENTER,
        "down" => KEY_DOWN,
        "backspace" => KEY_BACKSPACE,
        "esc" => KEY_ESCAPE,
        _ => panic!("unknown key {s}"),
    };
    KeyPressMsg::new(code, KeyMod::NONE)
}

pub(super) fn key(s: &str) -> Msg {
    tea::msg(key_press(s))
}

pub(super) fn key_mod(code: u32, m: KeyMod) -> Msg {
    tea::msg(KeyPressMsg::new(code, m))
}

pub(super) fn click(x: i32, y: i32) -> MouseClickMsg {
    MouseClickMsg(Mouse::at(x, y, MouseButton::Left))
}

pub(super) fn motion(x: i32, y: i32) -> MouseMotionMsg {
    MouseMotionMsg(Mouse::at(x, y, MouseButton::Left))
}

pub(super) fn release(x: i32, y: i32) -> MouseReleaseMsg {
    MouseReleaseMsg(Mouse::at(x, y, MouseButton::Left))
}

pub(super) fn wheel(x: i32, y: i32, b: MouseButton) -> MouseWheelMsg {
    MouseWheelMsg(Mouse::at(x, y, b))
}

/// Runs a command and downcasts its message (Go `cmd()` + type assert).
pub(super) async fn run_as<T: Any>(cmd: Cmd) -> T {
    assert!(!cmd.is_none(), "expected a command");
    let msg = cmd.run().await.expect("command produced no message");
    *msg.downcast::<T>().unwrap_or_else(|_| {
        panic!(
            "unexpected message type, want {}",
            std::any::type_name::<T>()
        )
    })
}

pub(super) fn card(id: &str, column: &str) -> Card {
    Card {
        id: id.into(),
        column: column.into(),
        ..Default::default()
    }
}

pub(super) fn column(id: &str, name: &str) -> Column {
    Column {
        id: id.into(),
        name: name.into(),
        ..Default::default()
    }
}

/// Go `dragTestModel`: a two-column board with two cards in the first
/// column and one in the second, on a 120x40 terminal (colWidth 59, cards
/// from row 5).
pub(super) fn drag_test_model() -> BoardModel {
    let mut m = BoardModel {
        width: 120,
        height: 40,
        columns: vec![column("dev", "Dev"), column("done", "Done")],
        ..Default::default()
    };
    m.cards
        .insert("dev".into(), vec![card("a", "dev"), card("b", "dev")]);
    m.cards.insert("done".into(), vec![card("c", "done")]);
    m
}

/// Go `pickerDirs`:
///
/// ```text
/// root/
///   alpha/        (git repo)
///   beta/
///   .hidden/
///   file.txt
/// ```
pub(super) fn picker_dirs() -> (TempDir, String) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("alpha").join(".git")).unwrap();
    std::fs::create_dir(root.join("beta")).unwrap();
    std::fs::create_dir(root.join(".hidden")).unwrap();
    std::fs::write(root.join("file.txt"), b"").unwrap();
    let root = root.to_string_lossy().into_owned();
    (tmp, root)
}

pub(super) fn join(root: &str, name: &str) -> String {
    Path::new(root).join(name).to_string_lossy().into_owned()
}
