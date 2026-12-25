//! Subset of `charm.land/bubbles/v2@v2.2.1`: `key` bindings and the
//! `help.KeyMap` contract — the two sub-packages docker-agent's `pkg/tui`
//! imports (`key.Matches`/`key.Binding` for every component keymap,
//! `help.KeyMap` for help views). Widgets (textinput, textarea,
//! `help.Model` rendering) are ported with the components that need them;
//! docker-agent renders help through its own dialog, never `help.Model`.

pub mod help;
pub mod key;

#[cfg(test)]
mod tests;
