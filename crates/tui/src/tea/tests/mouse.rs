//! Mouse message tests. Go's `mouse.go` is plain data (no tests); these
//! cover the ported constructors, defaults and message equality.

use crate::tea::{
    KeyMod, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, MouseWheelMsg,
};

#[test]
fn mouse_at_sets_position_and_button() {
    let m = Mouse::at(3, 7, MouseButton::Left);
    assert_eq!(m.x, 3);
    assert_eq!(m.y, 7);
    assert_eq!(m.button, MouseButton::Left);
    assert_eq!(m.modifiers, KeyMod::NONE);
}

#[test]
fn mouse_default_is_none_at_origin() {
    let m = Mouse::default();
    assert_eq!(
        m,
        Mouse {
            x: 0,
            y: 0,
            button: MouseButton::None,
            modifiers: KeyMod::NONE,
        }
    );
    assert_eq!(MouseButton::default(), MouseButton::None);
}

#[test]
fn mouse_button_variants() {
    // Every ultraviolet button the docker-agent TUI matches on.
    let buttons = [
        MouseButton::None,
        MouseButton::Left,
        MouseButton::Middle,
        MouseButton::Right,
        MouseButton::WheelUp,
        MouseButton::WheelDown,
        MouseButton::WheelLeft,
        MouseButton::WheelRight,
        MouseButton::Backward,
        MouseButton::Forward,
    ];
    assert_eq!(buttons.len(), 10);
    for b in buttons {
        let m = Mouse::at(1, 1, b);
        assert_eq!(m.button, b);
    }
    assert_ne!(MouseButton::Left, MouseButton::Right);
}

#[test]
fn mouse_messages_carry_the_mouse() {
    let m = Mouse::at(9, 4, MouseButton::WheelUp);
    let click = MouseClickMsg(m);
    let release = MouseReleaseMsg(m);
    let wheel = MouseWheelMsg(m);
    let motion = MouseMotionMsg(m);

    assert_eq!(click.0, m);
    assert_eq!(release.0, m);
    assert_eq!(wheel.0, m);
    assert_eq!(motion.0, m);

    // Message equality follows the inner mouse.
    assert_eq!(click, MouseClickMsg(Mouse::at(9, 4, MouseButton::WheelUp)));
    assert_ne!(click, MouseClickMsg(Mouse::at(9, 5, MouseButton::WheelUp)));

    // Modifiers ride along.
    let mut ctrl = Mouse::at(0, 0, MouseButton::Left);
    ctrl.modifiers = KeyMod::CTRL;
    assert_eq!(MouseClickMsg(ctrl).0.modifiers, KeyMod::CTRL);
}
