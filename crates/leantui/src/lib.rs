//! Port of docker-agent `pkg/leantui` and `pkg/leantui/ui` (the lean TUI).
//!
//! Module map, deviations and the test ledger live in `docs/port/leantui.md`.
//! The controller layer (`leantui.go`, `update.go`, `events.go`, …) is
//! deferred until `ruagent-app` exists; see the pending rows in the ledger.

pub mod commands;
pub mod ui;

/// Private stand-ins for Go packages not yet ported to the workspace.
/// Every shim is `pub(crate)` and names its replacement (coordinator rule).
mod shims;