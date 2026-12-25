//! Port of `github.com/coder/acp-go-sdk` v0.13.5 (JSON-RPC transport,
//! errors, extension methods). Protocol types follow the pinned schema in
//! `crates/acp/schema/`.

pub mod connection;
pub mod errors;
pub mod extensions;
pub mod types_gen;

pub use connection::{Connection, MethodHandler};
pub use errors::RequestError;

pub mod helpers;

#[cfg(test)]
#[path = "types_tests.rs"]
mod types_tests;

#[cfg(test)]
#[path = "helpers_tests.rs"]
mod helpers_tests;

#[cfg(test)]
#[path = "extensions_tests.rs"]
mod extensions_tests;
