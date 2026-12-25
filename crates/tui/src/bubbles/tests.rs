//! Ports of `charm.land/bubbles/v2@v2.2.1` `key/key_test.go`
//! (`TestBinding_Enabled`) and edge-case coverage for the rest of the
//! `key` surface docker-agent uses (`pkg/tui/help.go`, `pkg/tui/core`).
//!
//! `help/help_test.go` `TestFullHelp` targets `help.Model`, which is not
//! ported (docker-agent never uses it); the `KeyMap` contract is covered
//! by the `simple_help` tests below, mirroring `core.NewSimpleHelp`.

use crate::bubbles::{
    help::KeyMap,
    key::{matches, Binding, Help},
};
use crate::tea::{KeyMod, KeyPressMsg, KEY_TAB};

/// `TestBinding_Enabled` (bubbles `key/key_test.go`), 1:1.
#[test]
fn binding_enabled() {
    let mut binding = Binding::new()
        .with_keys(&["k", "up"])
        .with_help("↑/k", "move up");
    assert!(binding.enabled(), "expected key to be Enabled");

    binding.set_enabled(false);
    assert!(!binding.enabled(), "expected key not to be Enabled");

    binding.set_enabled(true);
    binding.unbind();
    assert!(!binding.enabled(), "expected key not to be Enabled");
}

/// `key.Matches` against a single binding (the dominant docker-agent call
/// shape: `key.Matches(msg, keymap.Quit)`).
#[test]
fn matches_single_binding() {
    let b = Binding::new()
        .with_keys(&["k", "up"])
        .with_help("↑/k", "move up");
    assert!(matches(&KeyPressMsg::rune('k'), &[&b]));
    assert!(matches(
        &KeyPressMsg::new(crate::tea::KEY_UP, KeyMod::NONE),
        &[&b]
    ));
    assert!(!matches(&KeyPressMsg::rune('j'), &[&b]));
    assert!(!matches(&KeyPressMsg::rune(' '), &[&b]));
}

/// `key.Matches` over several bindings: any enabled binding may match.
#[test]
fn matches_multiple_bindings() {
    let quit = Binding::new().with_keys(&["ctrl+c", "q"]);
    let submit = Binding::new().with_keys(&["enter"]);
    let bindings = [&quit, &submit];
    assert!(matches(
        &KeyPressMsg::new('c' as u32, KeyMod::CTRL),
        &bindings
    ));
    assert!(matches(&KeyPressMsg::rune('q'), &bindings));
    assert!(matches(
        &KeyPressMsg::new(crate::tea::KEY_ENTER, KeyMod::NONE),
        &bindings
    ));
    assert!(!matches(&KeyPressMsg::rune('x'), &bindings));
}

/// Disabled and unbound bindings never match, even with their keys set.
#[test]
fn matches_skips_disabled_and_unbound() {
    let mut disabled = Binding::new().with_keys(&["q"]);
    disabled.set_enabled(false);
    assert!(!matches(&KeyPressMsg::rune('q'), &[&disabled]));

    let mut unbound = Binding::new().with_keys(&["q"]).with_help("q", "quit");
    unbound.unbind();
    assert!(!unbound.enabled());
    assert!(!matches(&KeyPressMsg::rune('q'), &[&unbound]));

    // A binding that was never given keys is unbound too.
    let empty = Binding::new();
    assert!(!empty.enabled());
    assert!(!matches(&KeyPressMsg::rune('q'), &[&empty]));
}

/// An empty (but non-nil) keys slice is enabled and matches nothing —
/// Go's `WithKeys()` stores a non-nil empty slice.
#[test]
fn matches_empty_keys() {
    let b = Binding::new().with_keys::<&str>(&[]);
    assert!(b.enabled());
    assert!(b.keys().is_empty());
    assert!(!matches(&KeyPressMsg::rune('q'), &[&b]));
}

/// docker-agent binds keystroke strings ("ctrl+c", "shift+tab", "space",
/// "f1"); the message `Display` forms must line up exactly.
#[test]
fn matches_keystroke_strings() {
    let b = Binding::new().with_keys(&["ctrl+c", "shift+tab", "space", "f1"]);
    assert!(matches(&KeyPressMsg::new('c' as u32, KeyMod::CTRL), &[&b]));
    assert!(matches(&KeyPressMsg::new(KEY_TAB, KeyMod::SHIFT), &[&b]));
    assert!(matches(&KeyPressMsg::rune(' '), &[&b]));
    assert!(matches(
        &KeyPressMsg::new(crate::tea::key_f(1), KeyMod::NONE),
        &[&b]
    ));
    // A plain 'c' without ctrl must not match "ctrl+c".
    assert!(!matches(&KeyPressMsg::rune('c'), &[&b]));
}

/// `SetKeys` replaces the whole list; `SetHelp` replaces the help text
/// while keys survive (docker-agent's `describe`).
#[test]
fn set_keys_and_help_replace() {
    let mut b = Binding::new()
        .with_keys(&["q", "esc"])
        .with_help("q", "quit");
    assert_eq!(b.keys(), ["q", "esc"]);
    b.set_keys(&["x"]);
    assert_eq!(b.keys(), ["x"]);
    b.set_help("x", "exit");
    assert_eq!(
        b.help(),
        &Help {
            key: "x".into(),
            desc: "exit".into(),
        }
    );
    assert!(b.enabled());
}

/// `Help` defaults are empty; `Binding::new()` equals `Binding::default()`.
#[test]
fn help_defaults() {
    let h = Help::default();
    assert_eq!(h.key, "");
    assert_eq!(h.desc, "");
    assert_eq!(Binding::new(), Binding::default());
    assert_eq!(Binding::new().help(), &Help::default());
    assert_eq!(Binding::new().keys(), Vec::<String>::new());
}

/// docker-agent `pkg/tui/help.go` `describe`: keep the configured keys,
/// change only the help text.
#[test]
fn describe_keeps_keys() {
    let mut b = Binding::new()
        .with_keys(&["ctrl+w", "f3"])
        .with_help("ctrl+w", "close tab");
    b.set_help("", "Switch focus");
    assert_eq!(b.keys(), ["ctrl+w", "f3"]);
    assert_eq!(b.help().key, "");
    assert_eq!(b.help().desc, "Switch focus");
    assert!(b.enabled());
}

/// docker-agent `pkg/tui/help.go` `helpBindings`: drop keys consumed by
/// earlier bindings without mutating the configured ones. Ported as the
/// clone/`set_keys` pattern the Rust `Binding` surface supports.
#[test]
fn help_bindings_filters_shared_keys() {
    let earlier = Binding::new().with_keys(&["esc"]);
    let b = Binding::new()
        .with_keys(&["esc", "q"])
        .with_help("esc/q", "back/quit");
    let mut filtered = b.clone();
    let keys: Vec<String> = filtered
        .keys()
        .iter()
        .filter(|k| **k != "esc")
        .cloned()
        .collect();
    filtered.set_keys(&keys);
    assert_eq!(filtered.keys(), ["q"]);
    // The original binding is untouched.
    assert_eq!(b.keys(), ["esc", "q"]);
    assert!(earlier.enabled());
}

/// `core.NewSimpleHelp` (docker-agent `pkg/tui/core/core.go`): a `KeyMap`
/// over a flat binding list; `FullHelp` is nil.
struct SimpleHelp {
    list: Vec<Binding>,
}

impl KeyMap for SimpleHelp {
    fn short_help(&self) -> Vec<Binding> {
        self.list.clone()
    }

    fn full_help(&self) -> Vec<Vec<Binding>> {
        Vec::new()
    }
}

/// The `KeyMap` contract: short help keeps display order, full help groups.
#[test]
fn simple_help_keymap() {
    let quit = Binding::new()
        .with_keys(&["ctrl+c"])
        .with_help("ctrl+c", "quit");
    let help = Binding::new().with_keys(&["?"]).with_help("?", "help");
    let km = SimpleHelp {
        list: vec![quit.clone(), help.clone()],
    };
    assert_eq!(km.short_help(), vec![quit, help]);
    assert!(km.full_help().is_empty());
}

/// `KeyMap` as a trait object (docker-agent stores `help.KeyMap`
/// interfaces in component structs).
#[test]
fn keymap_as_trait_object() {
    let b = Binding::new().with_keys(&["j"]).with_help("j", "down");
    let km: Box<dyn KeyMap> = Box::new(SimpleHelp {
        list: vec![b.clone()],
    });
    assert_eq!(km.short_help(), vec![b]);
    assert!(km.full_help().is_empty());

    // Grouped full help keeps column order.
    struct Grouped;
    impl KeyMap for Grouped {
        fn short_help(&self) -> Vec<Binding> {
            Vec::new()
        }
        fn full_help(&self) -> Vec<Vec<Binding>> {
            vec![
                vec![Binding::new().with_keys(&["enter"])],
                vec![
                    Binding::new().with_keys(&["esc"]),
                    Binding::new().with_keys(&["?"]),
                ],
            ]
        }
    }
    let km: Box<dyn KeyMap> = Box::new(Grouped);
    let groups = km.full_help();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[1].len(), 2);
    assert_eq!(groups[1][1].keys(), ["?"]);
}
