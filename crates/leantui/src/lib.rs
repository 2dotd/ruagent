//! Port of docker-agent `pkg/leantui` and `pkg/leantui/ui` (the lean TUI).
//!
//! Module map, deviations and the test ledger live in `docs/port/leantui.md`.

pub mod banner;
pub mod commands;
pub mod elicitation;
pub mod events;
pub mod leantui;
pub mod program_status;
pub mod settings;
pub mod side_query;
pub mod ui;
pub mod update;
pub mod usage;
pub mod view;

pub use leantui::{run, Config};

/// Private stand-ins for Go packages not yet ported to the workspace.
/// Every shim is `pub(crate)` and names its replacement (coordinator rule).
mod shims;
