//! Keys (bubbletea v2 / ultraviolet `Key`). `Key::to_string` and
//! `Key::keystroke` produce the same strings as Go, so key bindings written
//! for docker-agent ("ctrl+c", "shift+tab", "space", "f1", ...) match as-is.

use std::fmt;

/// Modifier bits (ultraviolet `KeyMod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct KeyMod(pub u16);

impl KeyMod {
    pub const NONE: KeyMod = KeyMod(0);
    pub const SHIFT: KeyMod = KeyMod(1 << 0);
    pub const ALT: KeyMod = KeyMod(1 << 1);
    pub const CTRL: KeyMod = KeyMod(1 << 2);
    pub const META: KeyMod = KeyMod(1 << 3);
    pub const HYPER: KeyMod = KeyMod(1 << 4);
    pub const SUPER: KeyMod = KeyMod(1 << 5);
    pub const CAPS_LOCK: KeyMod = KeyMod(1 << 6);
    pub const NUM_LOCK: KeyMod = KeyMod(1 << 7);
    pub const SCROLL_LOCK: KeyMod = KeyMod(1 << 8);

    pub fn contains(self, other: KeyMod) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for KeyMod {
    type Output = KeyMod;
    fn bitor(self, rhs: KeyMod) -> KeyMod {
        KeyMod(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for KeyMod {
    fn bitor_assign(&mut self, rhs: KeyMod) {
        self.0 |= rhs.0;
    }
}

/// A key code: a Unicode scalar for printable keys and C0 keys (enter, tab,
/// esc, backspace, space), or a value above `char::MAX` for named keys.
pub type KeyCode = u32;

const EXT: u32 = 0x10_FFFF + 1;

pub const KEY_EXTENDED: KeyCode = EXT;
pub const KEY_ENTER: KeyCode = '\r' as u32;
pub const KEY_TAB: KeyCode = '\t' as u32;
pub const KEY_BACKSPACE: KeyCode = 0x7f;
pub const KEY_ESCAPE: KeyCode = 0x1b;
pub const KEY_ESC: KeyCode = KEY_ESCAPE;
pub const KEY_SPACE: KeyCode = ' ' as u32;
pub const KEY_UP: KeyCode = EXT + 1;
pub const KEY_DOWN: KeyCode = EXT + 2;
pub const KEY_RIGHT: KeyCode = EXT + 3;
pub const KEY_LEFT: KeyCode = EXT + 4;
pub const KEY_BEGIN: KeyCode = EXT + 5;
pub const KEY_FIND: KeyCode = EXT + 6;
pub const KEY_INSERT: KeyCode = EXT + 7;
pub const KEY_DELETE: KeyCode = EXT + 8;
pub const KEY_SELECT: KeyCode = EXT + 9;
pub const KEY_PGUP: KeyCode = EXT + 10;
pub const KEY_PGDOWN: KeyCode = EXT + 11;
pub const KEY_HOME: KeyCode = EXT + 12;
pub const KEY_END: KeyCode = EXT + 13;
pub const KEY_CAPS_LOCK: KeyCode = EXT + 14;
pub const KEY_SCROLL_LOCK: KeyCode = EXT + 15;
pub const KEY_NUM_LOCK: KeyCode = EXT + 16;
pub const KEY_PRINT_SCREEN: KeyCode = EXT + 17;
pub const KEY_PAUSE: KeyCode = EXT + 18;
pub const KEY_MENU: KeyCode = EXT + 19;
pub const KEY_LEFT_SHIFT: KeyCode = EXT + 20;
pub const KEY_LEFT_ALT: KeyCode = EXT + 21;
pub const KEY_LEFT_CTRL: KeyCode = EXT + 22;
pub const KEY_LEFT_SUPER: KeyCode = EXT + 23;
pub const KEY_LEFT_HYPER: KeyCode = EXT + 24;
pub const KEY_LEFT_META: KeyCode = EXT + 25;
pub const KEY_RIGHT_SHIFT: KeyCode = EXT + 26;
pub const KEY_RIGHT_ALT: KeyCode = EXT + 27;
pub const KEY_RIGHT_CTRL: KeyCode = EXT + 28;
pub const KEY_RIGHT_SUPER: KeyCode = EXT + 29;
pub const KEY_RIGHT_HYPER: KeyCode = EXT + 30;
pub const KEY_RIGHT_META: KeyCode = EXT + 31;
/// F1..F63 are `KEY_F1 + n - 1`.
pub const KEY_F1: KeyCode = EXT + 100;

pub fn key_f(n: u32) -> KeyCode {
    KEY_F1 + n - 1
}

fn named(code: KeyCode) -> Option<String> {
    let s = match code {
        KEY_ENTER => "enter",
        KEY_TAB => "tab",
        KEY_BACKSPACE => "backspace",
        KEY_ESCAPE => "esc",
        KEY_SPACE => "space",
        KEY_UP => "up",
        KEY_DOWN => "down",
        KEY_LEFT => "left",
        KEY_RIGHT => "right",
        KEY_BEGIN => "begin",
        KEY_FIND => "find",
        KEY_INSERT => "insert",
        KEY_DELETE => "delete",
        KEY_SELECT => "select",
        KEY_PGUP => "pgup",
        KEY_PGDOWN => "pgdown",
        KEY_HOME => "home",
        KEY_END => "end",
        KEY_CAPS_LOCK => "capslock",
        KEY_SCROLL_LOCK => "scrolllock",
        KEY_NUM_LOCK => "numlock",
        KEY_PRINT_SCREEN => "printscreen",
        KEY_PAUSE => "pause",
        KEY_MENU => "menu",
        KEY_LEFT_SHIFT => "leftshift",
        KEY_LEFT_ALT => "leftalt",
        KEY_LEFT_CTRL => "leftctrl",
        KEY_LEFT_SUPER => "leftsuper",
        KEY_LEFT_HYPER => "lefthyper",
        KEY_LEFT_META => "leftmeta",
        KEY_RIGHT_SHIFT => "rightshift",
        KEY_RIGHT_ALT => "rightalt",
        KEY_RIGHT_CTRL => "rightctrl",
        KEY_RIGHT_SUPER => "rightsuper",
        KEY_RIGHT_HYPER => "righthyper",
        KEY_RIGHT_META => "rightmeta",
        c if (KEY_F1..KEY_F1 + 63).contains(&c) => return Some(format!("f{}", c - KEY_F1 + 1)),
        _ => return None,
    };
    Some(s.to_string())
}

/// A key event (ultraviolet `Key`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Key {
    /// Text the key produces (empty for non-printable keys).
    pub text: String,
    pub modifiers: KeyMod,
    pub code: KeyCode,
    pub shifted_code: KeyCode,
    /// The key in the standard PC-101 layout, if different.
    pub base_code: KeyCode,
    pub is_repeat: bool,
}

impl Key {
    /// A key press for `code` with modifiers and no text (Go
    /// `tea.KeyPressMsg{Code: code, Mod: mods}`).
    pub fn new(code: KeyCode, modifiers: KeyMod) -> Self {
        Key {
            code,
            modifiers,
            ..Default::default()
        }
    }

    /// A printable key as typed (`{Code: r, Text: string(r)}`).
    pub fn rune(c: char) -> Self {
        Key {
            code: c as u32,
            text: c.to_string(),
            ..Default::default()
        }
    }

    /// Keystroke representation: modifiers in the order
    /// ctrl, alt, shift, meta, hyper, super, then the key name.
    pub fn keystroke(&self) -> String {
        let m = self.modifiers;
        let c = self.code;
        let mut sb = String::new();
        let pairs = [
            (KeyMod::CTRL, KEY_LEFT_CTRL, KEY_RIGHT_CTRL, "ctrl+"),
            (KeyMod::ALT, KEY_LEFT_ALT, KEY_RIGHT_ALT, "alt+"),
            (KeyMod::SHIFT, KEY_LEFT_SHIFT, KEY_RIGHT_SHIFT, "shift+"),
            (KeyMod::META, KEY_LEFT_META, KEY_RIGHT_META, "meta+"),
            (KeyMod::HYPER, KEY_LEFT_HYPER, KEY_RIGHT_HYPER, "hyper+"),
            (KeyMod::SUPER, KEY_LEFT_SUPER, KEY_RIGHT_SUPER, "super+"),
        ];
        for (mk, l, r, s) in pairs {
            if m.contains(mk) && c != l && c != r {
                sb.push_str(s);
            }
        }
        if let Some(n) = named(c) {
            sb.push_str(&n);
            return sb;
        }
        let code = if self.base_code != 0 { self.base_code } else { c };
        match code {
            KEY_SPACE => sb.push_str("space"),
            KEY_EXTENDED => sb.push_str(&self.text),
            _ => {
                if let Some(ch) = char::from_u32(code) {
                    sb.push(ch);
                }
            }
        }
        sb
    }
}

impl fmt::Display for Key {
    /// The text for printable keys (except space), else [`Key::keystroke`].
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.text.is_empty() && self.text != " " {
            return f.write_str(&self.text);
        }
        f.write_str(&self.keystroke())
    }
}

/// `tea.KeyPressMsg`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyPressMsg(pub Key);

/// `tea.KeyReleaseMsg`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyReleaseMsg(pub Key);

impl KeyPressMsg {
    pub fn new(code: KeyCode, modifiers: KeyMod) -> Self {
        KeyPressMsg(Key::new(code, modifiers))
    }

    pub fn rune(c: char) -> Self {
        KeyPressMsg(Key::rune(c))
    }

    pub fn key(&self) -> &Key {
        &self.0
    }
}

impl fmt::Display for KeyPressMsg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
