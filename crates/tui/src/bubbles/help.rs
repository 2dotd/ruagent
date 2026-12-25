//! The `help.KeyMap` contract (`charm.land/bubbles/v2/help` `KeyMap`).
//!
//! docker-agent's components describe their bindings for help views with
//! this interface (`pkg/tui/core/core.go` `KeyMapHelp`,
//! `pkg/tui/tui.go` `Help() help.KeyMap`); the rendering side
//! (`help.Model`) is not ported because docker-agent renders help through
//! its own dialog instead.

use super::key::Binding;

/// Components describing their bindings for the help view (Go
/// `help.KeyMap`). Disabled bindings are still returned — filtering
/// happens at render time (or, in docker-agent, when building the help
/// sections).
pub trait KeyMap {
    /// Bindings for the short (single-line) help, in display order.
    fn short_help(&self) -> Vec<Binding>;

    /// Bindings for the full help, grouped into columns.
    fn full_help(&self) -> Vec<Vec<Binding>>;
}
