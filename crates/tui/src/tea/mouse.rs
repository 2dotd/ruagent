//! Mouse messages (bubbletea v2 `Mouse*Msg`).

use super::KeyMod;

/// `tea.MouseButton`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MouseButton {
    #[default]
    None,
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
    Backward,
    Forward,
}

/// `tea.Mouse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mouse {
    pub x: i32,
    pub y: i32,
    pub button: MouseButton,
    pub modifiers: KeyMod,
}

impl Mouse {
    pub fn at(x: i32, y: i32, button: MouseButton) -> Self {
        Mouse {
            x,
            y,
            button,
            modifiers: KeyMod::NONE,
        }
    }
}

/// `tea.MouseClickMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseClickMsg(pub Mouse);
/// `tea.MouseReleaseMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseReleaseMsg(pub Mouse);
/// `tea.MouseWheelMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseWheelMsg(pub Mouse);
/// `tea.MouseMotionMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseMotionMsg(pub Mouse);
