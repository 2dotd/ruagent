//! Port of `docker-agent/pkg/tui/dialog/effort_picker_test.go`.

use ruagent_support::effort::Level;

use crate::core::layout::Model;
use crate::styles;
use crate::tea::{
    self, KeyMod, KeyPressMsg, WindowSizeMsg, KEY_DOWN, KEY_ENTER, KEY_ESCAPE, KEY_UP,
};

use super::{new_effort_picker_dialog_inner, EffortPickerDialog};

fn new_test_effort_picker(levels: Vec<Level>, current: Option<Level>) -> EffortPickerDialog {
    let mut d = new_effort_picker_dialog_inner(levels, current);
    d.init();
    d.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    d
}

#[test]
fn test_effort_picker_preselects_current() {
    let _g = styles::test_lock();
    let levels = vec![Level::None, Level::Low, Level::Medium, Level::High];
    let d = new_test_effort_picker(levels, Some(Level::Medium));

    assert_eq!(d.selected, 2, "current level should be preselected");
}

#[test]
fn test_effort_picker_unknown_current_selects_first() {
    let _g = styles::test_lock();
    let levels = vec![Level::None, Level::Low, Level::Medium, Level::High];
    let d = new_test_effort_picker(levels, None);

    assert_eq!(
        d.selected, 0,
        "unknown current should leave the first level selected"
    );
}

#[test]
fn test_effort_picker_navigation() {
    let _g = styles::test_lock();
    let levels = vec![Level::None, Level::Low, Level::Medium];
    let mut d = new_test_effort_picker(levels, Some(Level::None));

    let down_key = tea::msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE));
    let up_key = tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE));

    d.update(down_key);
    assert_eq!(d.selected, 1);

    d.update(tea::msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
    assert_eq!(d.selected, 2);

    // At the end, down must not move past the last level.
    d.update(tea::msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
    assert_eq!(d.selected, 2);

    d.update(tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
    assert_eq!(d.selected, 1);

    d.update(tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
    d.update(up_key);
    assert_eq!(d.selected, 0, "up must not move before the first level");
}

#[test]
fn test_effort_picker_selection_returns_command() {
    let _g = styles::test_lock();
    let levels = vec![Level::None, Level::Low, Level::Medium];
    let mut d = new_test_effort_picker(levels, Some(Level::Low));

    let cmd = d.update(tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
    assert!(!cmd.is_none(), "enter should return a command");
}

#[test]
fn test_effort_picker_escape() {
    let _g = styles::test_lock();
    let levels = vec![Level::None, Level::Low];
    let mut d = new_test_effort_picker(levels, Some(Level::Low));

    let cmd = d.update(tea::msg(KeyPressMsg::new(KEY_ESCAPE, KeyMod::NONE)));
    assert!(!cmd.is_none(), "escape should return a command");
}

#[test]
fn test_effort_picker_view_shows_levels_and_current() {
    let _g = styles::test_lock();
    let levels = vec![
        Level::None,
        Level::Low,
        Level::Medium,
        Level::High,
        Level::Max,
    ];
    let mut d = new_test_effort_picker(levels.clone(), Some(Level::High));

    let view = d.view();
    assert!(view.contains("Select Reasoning Effort"));
    for level in levels {
        assert!(view.contains(&level.to_string()));
    }
    assert!(view.contains("(current)"));
}

#[test]
fn test_effort_picker_view_changes_on_navigation() {
    let _g = styles::test_lock();
    let levels = vec![Level::None, Level::Low, Level::Medium];
    let mut d = new_test_effort_picker(levels, Some(Level::None));

    let view1 = d.view();
    d.update(tea::msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
    let view2 = d.view();

    assert_ne!(view1, view2, "view should change after navigation");
}
