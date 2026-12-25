//! Port of `core/keys.go`: the configurable key map.

use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

use crate::bubbles::key::Binding;
use crate::userconfig::Keybinding;

/// Key bindings used across the TUI: defaults merged with user overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMap {
    pub quit: Binding,
    pub switch_focus: Binding,
    pub commands: Binding,
    pub help: Binding,
    pub toggle_yolo: Binding,
    pub toggle_hide_tool_results: Binding,
    pub cycle_agent: Binding,
    pub model_picker: Binding,
    pub clear_queue: Binding,
    pub close_tab: Binding,
    pub suspend: Binding,
    pub toggle_sidebar: Binding,
    pub edit_external: Binding,
    pub history_search: Binding,
    /// Submits the editor content.
    pub editor_send: Binding,
    /// Inserts a line break (shift+enter is layered on at runtime).
    pub editor_newline: Binding,
}

fn b(keys: &[&str], help_key: &str, desc: &str) -> Binding {
    Binding::new().with_keys(keys).with_help(help_key, desc)
}

/// The built-in bindings.
pub fn default_key_map() -> KeyMap {
    KeyMap {
        quit: b(&["ctrl+c"], "Ctrl+c", "quit"),
        switch_focus: b(&["tab"], "Tab", "switch focus"),
        commands: b(&["ctrl+k"], "Ctrl+k", "commands"),
        help: b(&["ctrl+h", "f1", "ctrl+?"], "Ctrl+h", "help"),
        toggle_yolo: b(&["ctrl+y"], "Ctrl+y", "toggle yolo mode"),
        toggle_hide_tool_results: b(&["ctrl+o"], "Ctrl+o", "toggle hide tool results"),
        cycle_agent: b(&["ctrl+s"], "Ctrl+s", "cycle agent"),
        model_picker: b(&["ctrl+m"], "Ctrl+m", "model picker"),
        close_tab: b(&["ctrl+w"], "Ctrl+w", "close tab"),
        clear_queue: b(&["ctrl+x"], "Ctrl+x", "clear queue"),
        suspend: b(&["ctrl+z"], "Ctrl+z", "suspend"),
        toggle_sidebar: b(&["ctrl+b"], "Ctrl+b", "toggle sidebar"),
        edit_external: b(&["ctrl+g"], "Ctrl+g", "edit in external editor"),
        history_search: b(&["ctrl+r"], "Ctrl+r", "history search"),
        editor_send: b(&["enter"], "Enter", "send message"),
        editor_newline: b(&["ctrl+j"], "Ctrl+j", "insert newline"),
    }
}

const KEY_MODIFIERS: [&str; 6] = ["ctrl", "alt", "shift", "meta", "hyper", "super"];

const NAMED_KEYS: [&str; 33] = [
    "backspace", "begin", "capslock", "comma", "delete", "div", "down", "end", "enter", "equal", "esc",
    "find", "home", "insert", "left", "menu", "minus", "mul", "mute", "numlock", "pause", "period",
    "pgdown", "pgup", "plus", "printscreen", "right", "scrolllock", "select", "sep", "space", "tab",
    "up",
];

/// Keys bound outside the configurable map (tab bar, thinking level,
/// cancel, agent quick-switch).
const RESERVED_KEYS: [&str; 14] = [
    "ctrl+t", "ctrl+p", "ctrl+n", "shift+tab", "esc", "ctrl+1", "ctrl+2", "ctrl+3", "ctrl+4", "ctrl+5",
    "ctrl+6", "ctrl+7", "ctrl+8", "ctrl+9",
];

/// Remappable actions in conflict-resolution priority order.
fn action_map(keys: &mut KeyMap) -> Vec<(&'static str, &mut Binding, &'static str)> {
    let KeyMap {
        quit,
        switch_focus,
        commands,
        help,
        toggle_yolo,
        toggle_hide_tool_results,
        cycle_agent,
        model_picker,
        clear_queue,
        close_tab,
        suspend,
        toggle_sidebar,
        edit_external,
        history_search,
        editor_send,
        editor_newline,
    } = keys;
    vec![
        ("quit", quit, "quit"),
        ("switch_focus", switch_focus, "switch focus"),
        ("commands", commands, "commands"),
        ("help", help, "help"),
        ("toggle_yolo", toggle_yolo, "toggle yolo mode"),
        ("toggle_hide_tool_results", toggle_hide_tool_results, "toggle hide tool results"),
        ("cycle_agent", cycle_agent, "cycle agent"),
        ("model_picker", model_picker, "model picker"),
        ("clear_queue", clear_queue, "clear queue"),
        ("close_tab", close_tab, "close tab"),
        ("suspend", suspend, "suspend"),
        ("toggle_sidebar", toggle_sidebar, "toggle sidebar"),
        ("edit_external", edit_external, "edit in external editor"),
        ("history_search", history_search, "history search"),
        ("editor_send", editor_send, "send message"),
        ("editor_newline", editor_newline, "insert newline"),
    ]
}

/// Sorted remappable action names.
pub fn valid_actions() -> Vec<&'static str> {
    let mut km = default_key_map();
    let mut names: Vec<&'static str> = action_map(&mut km).into_iter().map(|(n, _, _)| n).collect();
    names.sort_unstable();
    names
}

fn is_function_key(s: &str) -> bool {
    let Some(digits) = s.strip_prefix('f') else {
        return false;
    };
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return false;
    }
    digits.parse::<u32>().is_ok_and(|n| (1..=63).contains(&n))
}

/// Whether a key string can be produced by a key event: modifiers joined by
/// "+" ending in a single rune, a function key, or a known named key.
pub(crate) fn validate_key(k: &str) -> bool {
    if k.is_empty() || k.contains([' ', '\t']) {
        return false;
    }
    let parts: Vec<&str> = k.split('+').collect();
    if !parts[..parts.len() - 1].iter().all(|m| KEY_MODIFIERS.contains(m)) {
        return false;
    }
    let base = parts[parts.len() - 1];
    if base.is_empty() {
        return false;
    }
    base.chars().count() == 1 || is_function_key(base) || NAMED_KEYS.contains(&base)
}

/// Help label form: leading character upper-cased ("ctrl+q" → "Ctrl+q").
fn display_key(k: &str) -> String {
    let mut c = k.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn apply_user_keybindings(bindings: &[Keybinding], keys: &mut KeyMap) {
    let mut entries = action_map(keys);
    let known: HashSet<&str> = entries.iter().map(|(n, _, _)| *n).collect();
    let overridden: HashSet<&str> = bindings
        .iter()
        .map(|b| b.action.as_str())
        .filter(|a| known.contains(a))
        .collect();

    let mut bound: HashMap<String, String> = RESERVED_KEYS
        .iter()
        .map(|k| (k.to_string(), "a built-in shortcut".to_string()))
        .collect();
    for (name, binding, _) in &entries {
        if overridden.contains(name) {
            continue;
        }
        for k in binding.keys() {
            bound.insert(k.clone(), name.to_string());
        }
    }

    for b in bindings {
        let Some((_, binding, help)) = entries.iter_mut().find(|(n, _, _)| *n == b.action) else {
            tracing::warn!(action = %b.action, valid_actions = %valid_actions().join(", "), "Ignoring unrecognized keybinding action");
            continue;
        };
        if b.keys.is_empty() {
            tracing::warn!(action = %b.action, "Ignoring keybinding with no keys");
            continue;
        }
        let mut valid: Vec<String> = Vec::new();
        for raw in &b.keys {
            let k = raw.trim();
            if !validate_key(k) {
                tracing::warn!(action = %b.action, key = %raw, "Ignoring malformed key");
                continue;
            }
            if let Some(owner) = bound.get(k) {
                if *owner != b.action {
                    tracing::warn!(key = %k, action = %b.action, conflicts_with = %owner, "Ignoring conflicting key");
                    continue;
                }
            }
            bound.insert(k.to_string(), b.action.clone());
            valid.push(k.to_string());
        }
        if let Some(first) = valid.first() {
            **binding = Binding::new().with_keys(&valid).with_help(&display_key(first), help);
        }
    }
}

/// Merges user overrides onto the defaults.
pub fn build_keys(bindings: Option<&[Keybinding]>) -> KeyMap {
    let mut keys = default_key_map();
    if let Some(b) = bindings.filter(|b| !b.is_empty()) {
        apply_user_keybindings(b, &mut keys);
    }
    keys
}

static CACHED: RwLock<Option<KeyMap>> = RwLock::new(None);

/// The resolved key map, read from the user config once and cached.
pub fn get_keys() -> KeyMap {
    if let Some(k) = CACHED.read().unwrap().as_ref() {
        return k.clone();
    }
    let built = build_keys(crate::userconfig::store().map(|s| s.keybindings()).as_deref());
    CACHED.write().unwrap().get_or_insert(built).clone()
}

/// Clears the cache so the next [`get_keys`] rebuilds.
pub fn reset_keys() {
    *CACHED.write().unwrap() = None;
}
