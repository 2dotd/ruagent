//! Keys (bubbletea v2 / ultraviolet `Key`). Key codes and the strings
//! produced by [`Key::keystroke`] and the [`Key`] `Display` impl match
//! `github.com/charmbracelet/ultraviolet` (`key.go`) byte for byte, so key
//! bindings written for docker-agent ("ctrl+c", "shift+tab", "space",
//! "f1", ...) match as-is and a future terminal input decoder can emit
//! these codes directly.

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

    /// `KeyMod.Contains`: whether every bit of `other` is set.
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
/// Numeric values match ultraviolet's `KeyExtended` block exactly.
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

// Keypad keys (ultraviolet `KeyKpEnter` .. `KeyKp9`).
pub const KEY_KP_ENTER: KeyCode = EXT + 14;
pub const KEY_KP_EQUAL: KeyCode = EXT + 15;
pub const KEY_KP_MULTIPLY: KeyCode = EXT + 16;
pub const KEY_KP_PLUS: KeyCode = EXT + 17;
pub const KEY_KP_COMMA: KeyCode = EXT + 18;
pub const KEY_KP_MINUS: KeyCode = EXT + 19;
pub const KEY_KP_DECIMAL: KeyCode = EXT + 20;
pub const KEY_KP_DIVIDE: KeyCode = EXT + 21;
pub const KEY_KP_0: KeyCode = EXT + 22;
pub const KEY_KP_1: KeyCode = EXT + 23;
pub const KEY_KP_2: KeyCode = EXT + 24;
pub const KEY_KP_3: KeyCode = EXT + 25;
pub const KEY_KP_4: KeyCode = EXT + 26;
pub const KEY_KP_5: KeyCode = EXT + 27;
pub const KEY_KP_6: KeyCode = EXT + 28;
pub const KEY_KP_7: KeyCode = EXT + 29;
pub const KEY_KP_8: KeyCode = EXT + 30;
pub const KEY_KP_9: KeyCode = EXT + 31;

// Kitty keyboard protocol keypad keys (`KeyKpSep` .. `KeyKpBegin`).
pub const KEY_KP_SEP: KeyCode = EXT + 32;
pub const KEY_KP_UP: KeyCode = EXT + 33;
pub const KEY_KP_DOWN: KeyCode = EXT + 34;
pub const KEY_KP_LEFT: KeyCode = EXT + 35;
pub const KEY_KP_RIGHT: KeyCode = EXT + 36;
pub const KEY_KP_PGUP: KeyCode = EXT + 37;
pub const KEY_KP_PGDOWN: KeyCode = EXT + 38;
pub const KEY_KP_HOME: KeyCode = EXT + 39;
pub const KEY_KP_END: KeyCode = EXT + 40;
pub const KEY_KP_INSERT: KeyCode = EXT + 41;
pub const KEY_KP_DELETE: KeyCode = EXT + 42;
pub const KEY_KP_BEGIN: KeyCode = EXT + 43;

/// F1..F63 are `KEY_F1 + n - 1` (up to `key_f(63)`).
pub const KEY_F1: KeyCode = EXT + 44;

pub fn key_f(n: u32) -> KeyCode {
    KEY_F1 + n - 1
}

// Lock / function-row keys (ultraviolet `KeyCapsLock` .. `KeyMenu`).
pub const KEY_CAPS_LOCK: KeyCode = EXT + 107;
pub const KEY_SCROLL_LOCK: KeyCode = EXT + 108;
pub const KEY_NUM_LOCK: KeyCode = EXT + 109;
pub const KEY_PRINT_SCREEN: KeyCode = EXT + 110;
pub const KEY_PAUSE: KeyCode = EXT + 111;
pub const KEY_MENU: KeyCode = EXT + 112;

// Media keys (`KeyMediaPlay` .. `KeyMediaRecord`).
pub const KEY_MEDIA_PLAY: KeyCode = EXT + 113;
pub const KEY_MEDIA_PAUSE: KeyCode = EXT + 114;
pub const KEY_MEDIA_PLAY_PAUSE: KeyCode = EXT + 115;
pub const KEY_MEDIA_REVERSE: KeyCode = EXT + 116;
pub const KEY_MEDIA_STOP: KeyCode = EXT + 117;
pub const KEY_MEDIA_FAST_FORWARD: KeyCode = EXT + 118;
pub const KEY_MEDIA_REWIND: KeyCode = EXT + 119;
pub const KEY_MEDIA_NEXT: KeyCode = EXT + 120;
pub const KEY_MEDIA_PREV: KeyCode = EXT + 121;
pub const KEY_MEDIA_RECORD: KeyCode = EXT + 122;

// Volume keys (`KeyLowerVol`, `KeyRaiseVol`, `KeyMute`).
pub const KEY_LOWER_VOL: KeyCode = EXT + 123;
pub const KEY_RAISE_VOL: KeyCode = EXT + 124;
pub const KEY_MUTE: KeyCode = EXT + 125;

// Modifier keys (`KeyLeftShift` .. `KeyRightMeta`).
pub const KEY_LEFT_SHIFT: KeyCode = EXT + 126;
pub const KEY_LEFT_ALT: KeyCode = EXT + 127;
pub const KEY_LEFT_CTRL: KeyCode = EXT + 128;
pub const KEY_LEFT_SUPER: KeyCode = EXT + 129;
pub const KEY_LEFT_HYPER: KeyCode = EXT + 130;
pub const KEY_LEFT_META: KeyCode = EXT + 131;
pub const KEY_RIGHT_SHIFT: KeyCode = EXT + 132;
pub const KEY_RIGHT_ALT: KeyCode = EXT + 133;
pub const KEY_RIGHT_CTRL: KeyCode = EXT + 134;
pub const KEY_RIGHT_SUPER: KeyCode = EXT + 135;
pub const KEY_RIGHT_HYPER: KeyCode = EXT + 136;
pub const KEY_RIGHT_META: KeyCode = EXT + 137;

// ISO extra keys (`KeyIsoLevel3Shift`, `KeyIsoLevel5Shift`).
pub const KEY_ISO_LEVEL3_SHIFT: KeyCode = EXT + 138;
pub const KEY_ISO_LEVEL5_SHIFT: KeyCode = EXT + 139;

/// ultraviolet `keyTypeString`: the name of every named key code.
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
        KEY_KP_ENTER => "enter",
        KEY_KP_EQUAL => "equal",
        KEY_KP_MULTIPLY => "mul",
        KEY_KP_PLUS => "plus",
        KEY_KP_COMMA => "comma",
        KEY_KP_MINUS => "minus",
        KEY_KP_DECIMAL => "period",
        KEY_KP_DIVIDE => "div",
        KEY_KP_0 => "0",
        KEY_KP_1 => "1",
        KEY_KP_2 => "2",
        KEY_KP_3 => "3",
        KEY_KP_4 => "4",
        KEY_KP_5 => "5",
        KEY_KP_6 => "6",
        KEY_KP_7 => "7",
        KEY_KP_8 => "8",
        KEY_KP_9 => "9",
        KEY_KP_SEP => "sep",
        KEY_KP_UP => "up",
        KEY_KP_DOWN => "down",
        KEY_KP_LEFT => "left",
        KEY_KP_RIGHT => "right",
        KEY_KP_PGUP => "pgup",
        KEY_KP_PGDOWN => "pgdown",
        KEY_KP_HOME => "home",
        KEY_KP_END => "end",
        KEY_KP_INSERT => "insert",
        KEY_KP_DELETE => "delete",
        KEY_KP_BEGIN => "begin",
        KEY_CAPS_LOCK => "capslock",
        KEY_SCROLL_LOCK => "scrolllock",
        KEY_NUM_LOCK => "numlock",
        KEY_PRINT_SCREEN => "printscreen",
        KEY_PAUSE => "pause",
        KEY_MENU => "menu",
        KEY_MEDIA_PLAY => "mediaplay",
        KEY_MEDIA_PAUSE => "mediapause",
        KEY_MEDIA_PLAY_PAUSE => "mediaplaypause",
        KEY_MEDIA_REVERSE => "mediareverse",
        KEY_MEDIA_STOP => "mediastop",
        KEY_MEDIA_FAST_FORWARD => "mediafastforward",
        KEY_MEDIA_REWIND => "mediarewind",
        KEY_MEDIA_NEXT => "medianext",
        KEY_MEDIA_PREV => "mediaprev",
        KEY_MEDIA_RECORD => "mediarecord",
        KEY_LOWER_VOL => "lowervol",
        KEY_RAISE_VOL => "raisevol",
        KEY_MUTE => "mute",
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
        KEY_ISO_LEVEL3_SHIFT => "isolevel3shift",
        KEY_ISO_LEVEL5_SHIFT => "isolevel5shift",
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

    /// Keystroke representation (`Key.Keystroke`): modifiers in the order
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
        let code = if self.base_code != 0 {
            self.base_code
        } else {
            c
        };
        match code {
            KEY_SPACE => sb.push_str("space"),
            KEY_EXTENDED => sb.push_str(&self.text),
            // Go's `strings.Builder.WriteRune` replaces invalid runes
            // (surrogates, above MaxRune) with U+FFFD.
            _ => sb.push(char::from_u32(code).unwrap_or('\u{fffd}')),
        }
        sb
    }
}

impl fmt::Display for Key {
    /// `Key.String`: the text for printable keys (except space), else
    /// [`Key::keystroke`].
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

    /// `KeyPressMsg.Key`.
    pub fn key(&self) -> &Key {
        &self.0
    }

    /// `KeyPressMsg.Keystroke`.
    pub fn keystroke(&self) -> String {
        self.0.keystroke()
    }
}

impl fmt::Display for KeyPressMsg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl KeyReleaseMsg {
    pub fn new(code: KeyCode, modifiers: KeyMod) -> Self {
        KeyReleaseMsg(Key::new(code, modifiers))
    }

    pub fn rune(c: char) -> Self {
        KeyReleaseMsg(Key::rune(c))
    }

    /// `KeyReleaseMsg.Key`.
    pub fn key(&self) -> &Key {
        &self.0
    }

    /// `KeyReleaseMsg.Keystroke`.
    pub fn keystroke(&self) -> String {
        self.0.keystroke()
    }
}

impl fmt::Display for KeyReleaseMsg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
