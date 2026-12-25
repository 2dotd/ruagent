//! Port of `core/keys_test.go` plus core helpers.

use super::keys::validate_key;
use super::*;
use crate::tea::{KeyMod, KEY_ENTER, KEY_PGUP};
use crate::userconfig::Keybinding;

fn kb(action: &str, keys: &[&str]) -> Keybinding {
    Keybinding {
        action: action.into(),
        keys: keys.iter().map(|s| s.to_string()).collect(),
    }
}

fn build(b: &[Keybinding]) -> KeyMap {
    build_keys(Some(b))
}

#[test]
fn build_keys_defaults() {
    let k = build_keys(None);
    assert_eq!(k.quit.keys(), ["ctrl+c"]);
    assert_eq!(k.switch_focus.keys(), ["tab"]);
    assert_eq!(k.commands.keys(), ["ctrl+k"]);
    assert_eq!(k.help.keys(), ["ctrl+h", "f1", "ctrl+?"]);
    assert_eq!(k.history_search.keys(), ["ctrl+r"]);
    assert_eq!(k.editor_send.keys(), ["enter"]);
    assert_eq!(k.editor_newline.keys(), ["ctrl+j"]);
}

#[test]
fn build_keys_overrides() {
    let k = build(&[
        kb("quit", &["ctrl+q"]),
        kb("commands", &["f2", "ctrl+k"]),
        kb("editor_newline", &["alt+enter"]),
        kb("editor_send", &["ctrl+d"]),
        kb("unknown_action", &["ctrl+u"]),
    ]);
    assert_eq!(k.quit.keys(), ["ctrl+q"]);
    assert_eq!(k.commands.keys(), ["f2", "ctrl+k"]);
    assert_eq!(k.editor_newline.keys(), ["alt+enter"]);
    assert_eq!(k.editor_send.keys(), ["ctrl+d"]);
    assert_eq!(k.quit.help().key, "Ctrl+q");
    assert_eq!(k.switch_focus.keys(), ["tab"]);
    assert_eq!(k.help.keys(), ["ctrl+h", "f1", "ctrl+?"]);
}

#[test]
fn build_keys_empty_settings() {
    let k = build(&[]);
    assert_eq!(k.quit.keys(), ["ctrl+c"]);
    assert_eq!(k.editor_send.keys(), ["enter"]);
}

#[test]
fn build_keys_empty_keys_ignored() {
    assert_eq!(build(&[kb("quit", &[])]).quit.keys(), ["ctrl+c"]);
}

#[test]
fn build_keys_malformed_keys_ignored() {
    assert_eq!(build(&[kb("quit", &["ctrl+q", " ", "", "ctrl q"])]).quit.keys(), ["ctrl+q"]);
}

#[test]
fn build_keys_intra_config_conflict() {
    let k = build(&[kb("quit", &["ctrl+q"]), kb("suspend", &["ctrl+q"])]);
    assert_eq!(k.quit.keys(), ["ctrl+q"]);
    assert_eq!(k.suspend.keys(), ["ctrl+z"]);
}

#[test]
fn build_keys_conflict_with_default() {
    let k = build(&[kb("editor_send", &["ctrl+j"])]);
    assert_eq!(k.editor_send.keys(), ["enter"]);
    assert_eq!(k.editor_newline.keys(), ["ctrl+j"]);
}

#[test]
fn build_keys_reuse_freed_key() {
    let k = build(&[kb("editor_newline", &["alt+enter"]), kb("editor_send", &["ctrl+j"])]);
    assert_eq!(k.editor_newline.keys(), ["alt+enter"]);
    assert_eq!(k.editor_send.keys(), ["ctrl+j"]);
}

#[test]
fn validate_key_table() {
    for k in [
        "ctrl+q", "q", "?", "enter", "tab", "esc", "space", "f1", "f13", "shift+enter", "alt+enter", "ctrl+?",
        "ctrl+shift+a", "up", "é",
    ] {
        assert!(validate_key(k), "{k}");
    }
    for k in ["", " ", "ctrl q", "foobar", "ctrl+foobar", "entre", "f0", "f64", "bogus+a", "ctrl+", "+"] {
        assert!(!validate_key(k), "{k}");
    }
}

#[test]
fn build_keys_invalid_key_name_keeps_default() {
    assert_eq!(build(&[kb("editor_send", &["foobar"])]).editor_send.keys(), ["enter"]);
}

#[test]
fn build_keys_reserved_key_conflict() {
    assert_eq!(build(&[kb("commands", &["ctrl+t"])]).commands.keys(), ["ctrl+k"]);
}

/// Go `TestBuildKeys_FromYAML` parses a userconfig YAML; the equivalent
/// keybinding list is built directly (userconfig parsing is not in this crate).
#[test]
fn build_keys_from_config_list() {
    let k = build(&[
        kb("quit", &["ctrl+q"]),
        kb("editor_newline", &["alt+enter"]),
        kb("history_search", &["ctrl+f"]),
    ]);
    assert_eq!(k.quit.keys(), ["ctrl+q"]);
    assert_eq!(k.editor_newline.keys(), ["alt+enter"]);
    assert_eq!(k.history_search.keys(), ["ctrl+f"]);
    assert_eq!(k.switch_focus.keys(), ["tab"]);
}

#[test]
fn get_keys_cache_and_reset() {
    reset_keys();
    let first = get_keys();
    assert_eq!(first.quit.keys(), get_keys().quit.keys());
    reset_keys();
    assert!(!get_keys().quit.keys().is_empty());
}

#[test]
fn valid_actions_list() {
    let a = valid_actions();
    for n in ["editor_send", "editor_newline", "quit", "close_tab"] {
        assert!(a.contains(&n));
    }
    assert_eq!(a.len(), 16);
    assert!(a.windows(2).all(|w| w[0] <= w[1]));
}

#[test]
fn scroll_and_navigation_keys() {
    assert_eq!(get_scroll_direction(&KeyPressMsg::rune('k')), Some(ScrollDirection::Up));
    assert_eq!(get_scroll_direction(&KeyPressMsg::new(KEY_PGUP, KeyMod::NONE)), Some(ScrollDirection::PageUp));
    assert_eq!(get_scroll_direction(&KeyPressMsg::rune('x')), None);
    assert!(is_navigation_key(&KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)));
    assert!(!is_navigation_key(&KeyPressMsg::rune('j')));
}

struct App(u32, String);

impl Resolver for App {
    fn resolve(&self, ty: std::any::TypeId) -> Option<&dyn std::any::Any> {
        if ty == std::any::TypeId::of::<u32>() {
            Some(&self.0)
        } else if ty == std::any::TypeId::of::<String>() {
            Some(&self.1)
        } else {
            None
        }
    }
}

#[test]
fn resolve_by_type() {
    let app = App(7, "x".into());
    assert_eq!(*resolve::<u32>(&app), 7);
    assert_eq!(resolve::<String>(&app), "x");
    let r = std::panic::catch_unwind(|| {
        let app = App(7, "x".into());
        let _ = resolve::<i64>(&app);
    });
    assert!(r.is_err());
}

#[test]
fn simple_help_has_short_only() {
    let h = new_simple_help(vec![default_key_map().quit]);
    assert_eq!(h.short_help().len(), 1);
    assert!(h.full_help().is_empty());
}

#[tokio::test]
async fn cmd_handler_returns_msg() {
    let m = cmd_handler(5u8).run().await.unwrap();
    assert_eq!(m.downcast_ref::<u8>(), Some(&5));
}
