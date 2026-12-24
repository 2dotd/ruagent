//! Shared contracts for ruagent crates. Ported from docker-agent
//! `pkg/chat/chat.go`, `pkg/tools/tools.go`, `pkg/model/provider/contracts`.
//! JSON field names match the Go tags so sessions stay wire-compatible.
//! Changing a public item here is a cross-crate change: coordinate first.

pub mod chat;
pub mod context;
pub mod elicitation;
pub mod error;
pub mod provider;
pub mod schema;
pub mod tools;

pub use context::Context;
pub use error::{Error, Result};
