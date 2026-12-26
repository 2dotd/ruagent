//! Port of the AHP wire types (`agent-host-protocol` go client v1.1.0
//! `ahptypes`), restricted to the symbols `pkg/ahphost` references.
//!
//! `gen_*.rs` are generated from the Go source (one module per Go file);
//! `common` holds the hand-written companions (`StringOrMarkdown`, the URI
//! alias, the root resource URI), `jsonrpc` the `JsonRpcMessage` probe
//! union and `version` protocol-version negotiation. Protocol revision:
//! v1.1.0.

pub mod common;
pub mod gen_actions;
pub mod gen_commands;
pub mod gen_common;
pub mod gen_errors;
pub mod gen_messages;
pub mod gen_notifications;
pub mod gen_state;
pub mod jsonrpc;
pub mod version;

#[cfg(test)]
mod tests;

pub use common::*;
pub use gen_actions::*;
pub use gen_commands::*;
pub use gen_common::*;
pub use gen_errors::*;
pub use gen_messages::*;
pub use gen_notifications::*;
pub use gen_state::*;
pub use jsonrpc::*;
pub use version::*;

