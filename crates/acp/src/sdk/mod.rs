//! Port of `github.com/coder/acp-go-sdk` v0.13.5 (JSON-RPC transport,
//! errors, extension methods). Protocol types follow the pinned schema in
//! `crates/acp/schema/`.

pub mod connection;
pub mod errors;

pub use connection::{Connection, MethodHandler};
pub use errors::RequestError;
