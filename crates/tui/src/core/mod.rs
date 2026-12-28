//! Port of `pkg/tui/core` (`core.go`, `events.go`, `keys.go`) and
//! `core/layout`.

pub mod input;
pub mod layout;
mod keys;

use std::any::{Any, TypeId};

pub use keys::*;

use crate::bubbles::help::KeyMap as HelpKeyMap;
use crate::bubbles::key::Binding;
use crate::tea::{Cmd, KeyPressMsg};

/// Components that provide help (Go `KeyMapHelp`).
pub trait KeyMapHelp {
    fn help(&self) -> Box<dyn HelpKeyMap>;
}

struct SimpleHelp(Vec<Binding>);

impl HelpKeyMap for SimpleHelp {
    fn short_help(&self) -> Vec<Binding> {
        self.0.clone()
    }
    fn full_help(&self) -> Vec<Vec<Binding>> {
        Vec::new()
    }
}

/// `NewSimpleHelp`: short help only.
pub fn new_simple_help(list: Vec<Binding>) -> Box<dyn HelpKeyMap> {
    Box::new(SimpleHelp(list))
}

/// `CmdHandler`: a command returning `msg`.
pub fn cmd_handler<T: Any + Send>(msg: T) -> Cmd {
    Cmd::msg(msg)
}

/// A model that provides dependencies by type (Go `Resolve(key any) any`).
pub trait Resolver {
    fn resolve(&self, ty: TypeId) -> Option<&dyn Any>;
}

/// `core.Resolve[T]`. Panics when `T` is not provided, like Go.
pub fn resolve<T: Any>(m: &dyn Resolver) -> &T {
    match m.resolve(TypeId::of::<T>()) {
        Some(v) => v
            .downcast_ref::<T>()
            .unwrap_or_else(|| panic!("tui/core: model cannot provide type {}", std::any::type_name::<T>())),
        None => panic!("tui/core: model cannot provide type {}", std::any::type_name::<T>()),
    }
}

/// Scroll directions for keyboard scrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    PageUp,
    PageDown,
    ToTop,
    ToBottom,
}

/// `KeyScrollMap`.
pub fn key_scroll_direction(key: &str) -> Option<ScrollDirection> {
    use ScrollDirection::*;
    Some(match key {
        "up" | "k" => Up,
        "down" | "j" => Down,
        "pgup" => PageUp,
        "pgdown" => PageDown,
        "home" => ToTop,
        "end" => ToBottom,
        _ => return None,
    })
}

/// `GetScrollDirection`.
pub fn get_scroll_direction(msg: &KeyPressMsg) -> Option<ScrollDirection> {
    key_scroll_direction(&msg.to_string())
}

/// Navigation keys components may want to handle (no vim keys, so typing
/// h/j/k/l in completion popups works).
pub const NAVIGATION_KEYS: [&str; 7] = ["up", "down", "left", "right", "enter", "tab", "esc"];

pub fn is_navigation_key(msg: &KeyPressMsg) -> bool {
    NAVIGATION_KEYS.contains(&msg.to_string().as_str())
}

#[cfg(test)]
mod tests;
