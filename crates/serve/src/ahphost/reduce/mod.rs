//! Port of the AHP client reducers (`agent-host-protocol` go client v1.1.0,
//! `clients/go/ahp/reducers.go`): pure, in-place state transitions for
//! every channel state tree.
//!
//! Layout: `chat` (chat reducer + tool-call / active-turn helpers),
//! `session` (session reducer + customization helpers), `others` (root,
//! canvas, terminal, changeset, annotations, resource-watch, automation,
//! automation-run), `helpers` (timestamps, `SessionStatus` bits).

mod chat;
mod helpers;
mod others;
mod session;

#[cfg(test)]
mod tests;

pub use crate::ahphost::protocol::ReduceOutcome;

pub use chat::apply_action_to_chat;
pub use others::{
    apply_action_to_annotations, apply_action_to_automation, apply_action_to_automation_run,
    apply_action_to_canvas, apply_action_to_changeset, apply_action_to_resource_watch,
    apply_action_to_root, apply_action_to_terminal,
};
pub use session::apply_action_to_session;
