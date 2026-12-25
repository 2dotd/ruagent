//! Port of docker-agent `pkg/tools/mcp` (MCP client toolsets) and
//! `pkg/tools/builtin/mcpcatalog`. See `docs/port/mcp.md`.

pub mod cancellable_parent;
pub mod client;
pub mod content;
pub mod creator;
pub mod gateway;
pub mod prompts;
pub mod remote;
pub mod session_client;
pub mod stdio;
pub mod toolset;

/// Go `interactive.go` re-exports.
pub use ruagent_tools::interactive;

pub use client::McpClient;
pub use toolset::Toolset;
