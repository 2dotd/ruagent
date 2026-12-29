//! Port of docker-agent `pkg/api`, `pkg/server`, `pkg/chatserver`,
//! `pkg/runtime/remote`, `pkg/runtime/wire` and the `pkg/mcp` serve side
//! (see docs/port/server.md).

pub mod api;
pub mod eventlog;
pub mod idempotency;
pub mod listen;
pub mod mcp_apps;
pub mod remote;
pub mod routes;
pub mod seams;
pub mod security;
pub mod session_manager;
pub mod session_release;
pub mod source_loader;
pub mod wire;

#[cfg(test)]
pub(crate) mod test_support;
