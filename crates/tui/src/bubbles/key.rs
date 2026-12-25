//! Port of `charm.land/bubbles/v2/key` (`key.go`).

use std::fmt::Display;

/// Help text for a binding (`key.Help`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Help {
    pub key: String,
    pub desc: String,
}

/// A key binding (`key.Binding`). `keys == None` mirrors Go's nil slice
/// (unbound). Go builds bindings with functional options
/// (`key.NewBinding(key.WithKeys(...), key.WithHelp(...))`); the Rust port
/// uses chained builders with the same semantics.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Binding {
    keys: Option<Vec<String>>,
    help: Help,
    disabled: bool,
}

impl Binding {
    /// `key.NewBinding()`; chain [`Binding::with_keys`] etc.
    pub fn new() -> Self {
        Self::default()
    }

    /// `key.WithKeys`: an empty slice still counts as bound (Go stores the
    /// non-nil empty slice).
    pub fn with_keys<S: AsRef<str>>(mut self, keys: &[S]) -> Self {
        self.keys = Some(keys.iter().map(|k| k.as_ref().to_string()).collect());
        self
    }

    /// `key.WithHelp`.
    pub fn with_help(mut self, key: &str, desc: &str) -> Self {
        self.help = Help {
            key: key.into(),
            desc: desc.into(),
        };
        self
    }

    /// `key.WithDisabled`.
    pub fn with_disabled(mut self) -> Self {
        self.disabled = true;
        self
    }

    /// `Binding.SetKeys`.
    pub fn set_keys<S: AsRef<str>>(&mut self, keys: &[S]) {
        self.keys = Some(keys.iter().map(|k| k.as_ref().to_string()).collect());
    }

    /// `Binding.Keys`: unbound reads as an empty slice (Go's nil).
    pub fn keys(&self) -> &[String] {
        self.keys.as_deref().unwrap_or(&[])
    }

    /// `Binding.SetHelp`.
    pub fn set_help(&mut self, key: &str, desc: &str) {
        self.help = Help {
            key: key.into(),
            desc: desc.into(),
        };
    }

    /// `Binding.Help`.
    pub fn help(&self) -> &Help {
        &self.help
    }

    /// `Binding.Enabled`: enabled means not disabled *and* bound.
    pub fn enabled(&self) -> bool {
        !self.disabled && self.keys.is_some()
    }

    /// `Binding.SetEnabled`.
    pub fn set_enabled(&mut self, v: bool) {
        self.disabled = !v;
    }

    /// `Binding.Unbind`: removes the keys and help, effectively
    /// nullifying the binding.
    pub fn unbind(&mut self) {
        self.keys = None;
        self.help = Help::default();
    }
}

/// `key.Matches`: whether `k`'s string form is an enabled binding's key.
pub fn matches<K: Display + ?Sized>(k: &K, bindings: &[&Binding]) -> bool {
    let s = k.to_string();
    bindings
        .iter()
        .any(|b| b.enabled() && b.keys().contains(&s))
}
