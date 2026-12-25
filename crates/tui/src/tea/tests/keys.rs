//! Ports of ultraviolet `key_test.go` (`TestKeyString`, `TestKeystroke`,
//! `TestKeystrokeCoverage`, `TestKeyStringMore`) — the `Key` implementation
//! bubbletea v2 re-exports and docker-agent key bindings match against.

use crate::tea::{
    key_f, Key, KeyMod, KeyPressMsg, KeyReleaseMsg, KEY_BACKSPACE, KEY_BEGIN, KEY_CAPS_LOCK,
    KEY_DELETE, KEY_DOWN, KEY_END, KEY_ENTER, KEY_ESC, KEY_EXTENDED, KEY_F1, KEY_FIND, KEY_HOME,
    KEY_INSERT, KEY_ISO_LEVEL3_SHIFT, KEY_ISO_LEVEL5_SHIFT, KEY_KP_0, KEY_KP_1, KEY_KP_9,
    KEY_KP_BEGIN, KEY_KP_COMMA, KEY_KP_DECIMAL, KEY_KP_DELETE, KEY_KP_DIVIDE, KEY_KP_DOWN,
    KEY_KP_END, KEY_KP_ENTER, KEY_KP_EQUAL, KEY_KP_HOME, KEY_KP_INSERT, KEY_KP_LEFT, KEY_KP_MINUS,
    KEY_KP_MULTIPLY, KEY_KP_PGDOWN, KEY_KP_PGUP, KEY_KP_PLUS, KEY_KP_RIGHT, KEY_KP_SEP, KEY_KP_UP,
    KEY_LEFT, KEY_LEFT_ALT, KEY_LEFT_CTRL, KEY_LEFT_HYPER, KEY_LEFT_META, KEY_LEFT_SHIFT,
    KEY_LEFT_SUPER, KEY_LOWER_VOL, KEY_MEDIA_FAST_FORWARD, KEY_MEDIA_NEXT, KEY_MEDIA_PAUSE,
    KEY_MEDIA_PLAY, KEY_MEDIA_PLAY_PAUSE, KEY_MEDIA_PREV, KEY_MEDIA_RECORD, KEY_MEDIA_REVERSE,
    KEY_MEDIA_REWIND, KEY_MEDIA_STOP, KEY_MENU, KEY_MUTE, KEY_NUM_LOCK, KEY_PAUSE, KEY_PGDOWN,
    KEY_PGUP, KEY_PRINT_SCREEN, KEY_RAISE_VOL, KEY_RIGHT, KEY_RIGHT_ALT, KEY_RIGHT_CTRL,
    KEY_RIGHT_HYPER, KEY_RIGHT_META, KEY_RIGHT_SHIFT, KEY_RIGHT_SUPER, KEY_SCROLL_LOCK, KEY_SELECT,
    KEY_SPACE, KEY_TAB, KEY_UP,
};

/// `TestKeyString` (ultraviolet `key_test.go`).
#[test]
fn key_string() {
    // alt+space
    let k = Key::new(KEY_SPACE, KeyMod::ALT);
    assert_eq!(k.to_string(), "alt+space");

    // runes
    let k = Key {
        code: 'a' as u32,
        text: "a".into(),
        ..Default::default()
    };
    assert_eq!(k.to_string(), "a");

    // invalid: any code outside the named table falls through to the rune
    // (99999 = U+1869F TANGUT MARK).
    let k = Key::new(99999, KeyMod::NONE);
    assert_eq!(k.to_string(), "\u{1869f}");
}

/// `TestKeystroke` (ultraviolet `key_test.go`), table 1:1.
#[test]
fn keystroke() {
    let cases: Vec<(Key, &str)> = vec![
        (Key::new('a' as u32, KeyMod::NONE), "a"),
        (Key::new('a' as u32, KeyMod::CTRL), "ctrl+a"),
        (Key::new('a' as u32, KeyMod::ALT), "alt+a"),
        (Key::new('a' as u32, KeyMod::SHIFT), "shift+a"),
        (Key::new('a' as u32, KeyMod::META), "meta+a"),
        (Key::new('a' as u32, KeyMod::HYPER), "hyper+a"),
        (Key::new('a' as u32, KeyMod::SUPER), "super+a"),
        (
            Key::new('a' as u32, KeyMod::CTRL | KeyMod::ALT | KeyMod::SHIFT),
            "ctrl+alt+shift+a",
        ),
        (
            Key::new(
                'a' as u32,
                KeyMod::CTRL
                    | KeyMod::ALT
                    | KeyMod::SHIFT
                    | KeyMod::META
                    | KeyMod::HYPER
                    | KeyMod::SUPER,
            ),
            "ctrl+alt+shift+meta+hyper+super+a",
        ),
        (Key::new(KEY_SPACE, KeyMod::NONE), "space"),
        (
            Key {
                code: KEY_EXTENDED,
                text: "hello".into(),
                ..Default::default()
            },
            "hello",
        ),
        (Key::new(KEY_ENTER, KeyMod::NONE), "enter"),
        (Key::new(KEY_TAB, KeyMod::NONE), "tab"),
        (Key::new(KEY_ESC, KeyMod::NONE), "esc"),
        (Key::new(KEY_F1, KeyMod::NONE), "f1"),
        (Key::new(KEY_BACKSPACE, KeyMod::NONE), "backspace"),
        (Key::new(KEY_LEFT_CTRL, KeyMod::CTRL), "leftctrl"),
        (Key::new(KEY_RIGHT_CTRL, KeyMod::CTRL), "rightctrl"),
        (Key::new(KEY_LEFT_ALT, KeyMod::ALT), "leftalt"),
        (Key::new(KEY_RIGHT_ALT, KeyMod::ALT), "rightalt"),
        (Key::new(KEY_LEFT_SHIFT, KeyMod::SHIFT), "leftshift"),
        (Key::new(KEY_RIGHT_SHIFT, KeyMod::SHIFT), "rightshift"),
        (Key::new(KEY_LEFT_META, KeyMod::META), "leftmeta"),
        (Key::new(KEY_RIGHT_META, KeyMod::META), "rightmeta"),
        (Key::new(KEY_LEFT_HYPER, KeyMod::HYPER), "lefthyper"),
        (Key::new(KEY_RIGHT_HYPER, KeyMod::HYPER), "righthyper"),
        (Key::new(KEY_LEFT_SUPER, KeyMod::SUPER), "leftsuper"),
        (Key::new(KEY_RIGHT_SUPER, KeyMod::SUPER), "rightsuper"),
        (
            Key {
                code: 'A' as u32,
                base_code: 'a' as u32,
                ..Default::default()
            },
            "a",
        ),
        (
            Key {
                code: 99999,
                base_code: 'x' as u32,
                ..Default::default()
            },
            "x",
        ),
        (Key::new('€' as u32, KeyMod::NONE), "€"),
        (Key::new(99999, KeyMod::NONE), "\u{1869f}"),
    ];
    for (key, want) in cases {
        assert_eq!(key.keystroke(), want, "{key:?}");
    }
}

/// Extra keystroke rows from the crate's original port test (docker-agent
/// bindings that the ultraviolet table does not cover).
#[test]
fn keystroke_extra_rows() {
    let cases: Vec<(Key, &str)> = vec![
        (Key::new(KEY_TAB, KeyMod::SHIFT), "shift+tab"),
        (
            Key::new('a' as u32, KeyMod::SHIFT | KeyMod::ALT | KeyMod::CTRL),
            "ctrl+alt+shift+a",
        ),
        (Key::new(key_f(63), KeyMod::NONE), "f63"),
        (Key::new(KEY_PGDOWN, KeyMod::NONE), "pgdown"),
        (Key::new('1' as u32, KeyMod::CTRL), "ctrl+1"),
        (Key::new(KEY_SPACE, KeyMod::CTRL), "ctrl+space"),
        (
            Key {
                code: KEY_EXTENDED,
                text: "👩\u{200d}💻".into(),
                ..Default::default()
            },
            "👩\u{200d}💻",
        ),
        (
            Key {
                code: 'é' as u32,
                base_code: 'e' as u32,
                modifiers: KeyMod::ALT,
                ..Default::default()
            },
            "alt+e",
        ),
    ];
    for (key, want) in cases {
        assert_eq!(key.keystroke(), want, "{key:?}");
    }
}

/// `TestKeystrokeCoverage` (ultraviolet `key_test.go`): a code outside the
/// named table still resolves through `BaseCode`.
#[test]
fn keystroke_coverage() {
    let k = Key {
        code: 999999,
        base_code: KEY_SPACE,
        ..Default::default()
    };
    assert_eq!(k.keystroke(), "space");
}

/// `TestKeyStringMore` (ultraviolet `key_test.go`).
#[test]
fn key_string_more() {
    // space character: Text == " " falls back to the keystroke name
    let k = Key {
        code: KEY_SPACE,
        text: " ".into(),
        ..Default::default()
    };
    assert_eq!(k.to_string(), "space");

    // empty text: printable code renders as itself
    let k = Key {
        code: 'a' as u32,
        text: String::new(),
        ..Default::default()
    };
    assert_eq!(k.to_string(), "a");

    // multi-rune text on an extended key
    let k = Key {
        code: KEY_EXTENDED,
        text: "hello".into(),
        ..Default::default()
    };
    assert_eq!(k.to_string(), "hello");
}

/// ultraviolet `keyTypeString` (the named-key table `Keystroke` reads):
/// every constant maps to the exact Go string, including the keypad,
/// Kitty, media and volume blocks.
#[test]
fn named_key_table() {
    let cases: Vec<(u32, &str)> = vec![
        (KEY_ENTER, "enter"),
        (KEY_TAB, "tab"),
        (KEY_BACKSPACE, "backspace"),
        (KEY_ESC, "esc"),
        (KEY_SPACE, "space"),
        (KEY_UP, "up"),
        (KEY_DOWN, "down"),
        (KEY_LEFT, "left"),
        (KEY_RIGHT, "right"),
        (KEY_BEGIN, "begin"),
        (KEY_FIND, "find"),
        (KEY_INSERT, "insert"),
        (KEY_DELETE, "delete"),
        (KEY_SELECT, "select"),
        (KEY_PGUP, "pgup"),
        (KEY_PGDOWN, "pgdown"),
        (KEY_HOME, "home"),
        (KEY_END, "end"),
        (KEY_KP_ENTER, "enter"),
        (KEY_KP_EQUAL, "equal"),
        (KEY_KP_MULTIPLY, "mul"),
        (KEY_KP_PLUS, "plus"),
        (KEY_KP_COMMA, "comma"),
        (KEY_KP_MINUS, "minus"),
        (KEY_KP_DECIMAL, "period"),
        (KEY_KP_DIVIDE, "div"),
        (KEY_KP_0, "0"),
        (KEY_KP_1, "1"),
        (KEY_KP_9, "9"),
        (KEY_KP_SEP, "sep"),
        (KEY_KP_UP, "up"),
        (KEY_KP_DOWN, "down"),
        (KEY_KP_LEFT, "left"),
        (KEY_KP_RIGHT, "right"),
        (KEY_KP_PGUP, "pgup"),
        (KEY_KP_PGDOWN, "pgdown"),
        (KEY_KP_HOME, "home"),
        (KEY_KP_END, "end"),
        (KEY_KP_INSERT, "insert"),
        (KEY_KP_DELETE, "delete"),
        (KEY_KP_BEGIN, "begin"),
        (key_f(1), "f1"),
        (key_f(12), "f12"),
        (key_f(63), "f63"),
        (KEY_CAPS_LOCK, "capslock"),
        (KEY_SCROLL_LOCK, "scrolllock"),
        (KEY_NUM_LOCK, "numlock"),
        (KEY_PRINT_SCREEN, "printscreen"),
        (KEY_PAUSE, "pause"),
        (KEY_MENU, "menu"),
        (KEY_MEDIA_PLAY, "mediaplay"),
        (KEY_MEDIA_PAUSE, "mediapause"),
        (KEY_MEDIA_PLAY_PAUSE, "mediaplaypause"),
        (KEY_MEDIA_REVERSE, "mediareverse"),
        (KEY_MEDIA_STOP, "mediastop"),
        (KEY_MEDIA_FAST_FORWARD, "mediafastforward"),
        (KEY_MEDIA_REWIND, "mediarewind"),
        (KEY_MEDIA_NEXT, "medianext"),
        (KEY_MEDIA_PREV, "mediaprev"),
        (KEY_MEDIA_RECORD, "mediarecord"),
        (KEY_LOWER_VOL, "lowervol"),
        (KEY_RAISE_VOL, "raisevol"),
        (KEY_MUTE, "mute"),
        (KEY_LEFT_SHIFT, "leftshift"),
        (KEY_LEFT_ALT, "leftalt"),
        (KEY_LEFT_CTRL, "leftctrl"),
        (KEY_LEFT_SUPER, "leftsuper"),
        (KEY_LEFT_HYPER, "lefthyper"),
        (KEY_LEFT_META, "leftmeta"),
        (KEY_RIGHT_SHIFT, "rightshift"),
        (KEY_RIGHT_ALT, "rightalt"),
        (KEY_RIGHT_CTRL, "rightctrl"),
        (KEY_RIGHT_SUPER, "rightsuper"),
        (KEY_RIGHT_HYPER, "righthyper"),
        (KEY_RIGHT_META, "rightmeta"),
        (KEY_ISO_LEVEL3_SHIFT, "isolevel3shift"),
        (KEY_ISO_LEVEL5_SHIFT, "isolevel5shift"),
    ];
    for (code, want) in cases {
        let k = Key::new(code, KeyMod::NONE);
        assert_eq!(k.keystroke(), want, "code {code}");
        // Display falls back to Keystroke when there is no text.
        assert_eq!(k.to_string(), want, "code {code}");
    }
}

/// Codes with no name and no base render like Go's `WriteRune`: invalid
/// scalar values become U+FFFD instead of vanishing.
#[test]
fn keystroke_invalid_runes_use_replacement_char() {
    // surrogate half
    let k = Key::new(0xD800, KeyMod::NONE);
    assert_eq!(k.keystroke(), "\u{fffd}");
    // above MaxRune
    let k = Key::new(0x12_0000, KeyMod::NONE);
    assert_eq!(k.keystroke(), "\u{fffd}");
}

/// `KeyMod` basics: `Contains` and `|=`.
#[test]
fn key_mod_basics() {
    let mods = KeyMod::CTRL | KeyMod::ALT;
    assert!(mods.contains(KeyMod::CTRL));
    assert!(mods.contains(KeyMod::ALT));
    assert!(!mods.contains(KeyMod::SHIFT));
    assert!(KeyMod::NONE.contains(KeyMod::NONE));

    let mut m = KeyMod::NONE;
    m |= KeyMod::SHIFT;
    m |= KeyMod::CAPS_LOCK;
    assert!(m.contains(KeyMod::SHIFT | KeyMod::CAPS_LOCK));
    assert_eq!(KeyMod::default(), KeyMod::NONE);
}

/// Key / message constructors and accessors (`KeyPressMsg.Key`,
/// `KeyPressMsg.Keystroke`, `KeyReleaseMsg`).
#[test]
fn key_messages() {
    let press = KeyPressMsg::new(KEY_ENTER, KeyMod::NONE);
    assert_eq!(press.key().code, KEY_ENTER);
    assert_eq!(press.keystroke(), "enter");
    assert_eq!(press.to_string(), "enter");

    let press = KeyPressMsg::rune('x');
    assert_eq!(press.key().code, 'x' as u32);
    assert_eq!(press.key().text, "x");
    assert_eq!(press.to_string(), "x");

    let release = KeyReleaseMsg::new(KEY_ESC, KeyMod::CTRL);
    assert_eq!(release.key().code, KEY_ESC);
    assert_eq!(release.keystroke(), "ctrl+esc");
    assert_eq!(release.to_string(), "ctrl+esc");

    let release = KeyReleaseMsg::rune('y');
    assert_eq!(release.key().text, "y");
    assert_eq!(release.to_string(), "y");

    // Key::new leaves text empty; a rune key carries its own text.
    let k = Key::new(KEY_SPACE, KeyMod::NONE);
    assert!(k.text.is_empty());
    assert!(!k.is_repeat);
    assert_eq!(k.shifted_code, 0);
}
