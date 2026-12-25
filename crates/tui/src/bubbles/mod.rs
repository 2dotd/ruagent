//! Subset of `charm.land/bubbles/v2`: `key` bindings and the `help.KeyMap`
//! contract. Widgets (textinput, textarea, help.Model rendering) are ported
//! with the components that need them.

pub mod key {
    //! Port of `bubbles/v2/key`.

    use std::fmt::Display;

    /// Help text for a binding.
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct Help {
        pub key: String,
        pub desc: String,
    }

    /// A key binding. `keys == None` mirrors Go's nil slice (unbound).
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

        pub fn with_keys<S: AsRef<str>>(mut self, keys: &[S]) -> Self {
            self.keys = Some(keys.iter().map(|k| k.as_ref().to_string()).collect());
            self
        }

        pub fn with_help(mut self, key: &str, desc: &str) -> Self {
            self.help = Help {
                key: key.into(),
                desc: desc.into(),
            };
            self
        }

        pub fn with_disabled(mut self) -> Self {
            self.disabled = true;
            self
        }

        pub fn set_keys<S: AsRef<str>>(&mut self, keys: &[S]) {
            self.keys = Some(keys.iter().map(|k| k.as_ref().to_string()).collect());
        }

        pub fn keys(&self) -> &[String] {
            self.keys.as_deref().unwrap_or(&[])
        }

        pub fn set_help(&mut self, key: &str, desc: &str) {
            self.help = Help {
                key: key.into(),
                desc: desc.into(),
            };
        }

        pub fn help(&self) -> &Help {
            &self.help
        }

        pub fn enabled(&self) -> bool {
            !self.disabled && self.keys.is_some()
        }

        pub fn set_enabled(&mut self, v: bool) {
            self.disabled = !v;
        }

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
            .any(|b| b.enabled() && b.keys().iter().any(|v| *v == s))
    }
}

pub mod help {
    //! The `help.KeyMap` contract.

    use super::key::Binding;

    /// Components describing their bindings for the help view.
    pub trait KeyMap {
        fn short_help(&self) -> Vec<Binding>;
        fn full_help(&self) -> Vec<Vec<Binding>>;
    }
}

#[cfg(test)]
mod tests {
    use super::key::*;
    use crate::tea::{KeyMod, KeyPressMsg};

    #[test]
    fn binding_matching() {
        let b = Binding::new().with_keys(&["ctrl+c", "q"]).with_help("Ctrl+c", "quit");
        assert!(matches(&KeyPressMsg::new('c' as u32, KeyMod::CTRL), &[&b]));
        assert!(matches(&KeyPressMsg::rune('q'), &[&b]));
        assert!(!matches(&KeyPressMsg::rune('x'), &[&b]));
        let mut d = b.clone();
        d.set_enabled(false);
        assert!(!matches(&KeyPressMsg::rune('q'), &[&d]));
        let mut u = b.clone();
        u.unbind();
        assert!(!u.enabled());
        assert_eq!(u.help().key, "");
        assert!(!Binding::new().enabled());
        assert!(Binding::new().with_keys::<&str>(&[]).enabled());
        assert_eq!(b.help().desc, "quit");
    }
}
