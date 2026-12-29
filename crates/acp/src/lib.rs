//! Port of docker-agent `pkg/acp` (Agent Client Protocol server) and of the
//! transport layer of `github.com/coder/acp-go-sdk` v0.13.5 (ACP schema
//! v0.13.5, protocol version 1) it is built on. See docs/port/acp.md.

pub mod agent;
pub mod commands;
pub mod configuration;
pub mod content;
pub mod delete;
pub mod elicitation;
pub mod filesystem;
pub mod filesystem_toolset;
pub mod list;
pub mod mcp;
pub mod message_ids;
pub mod outcome;
pub mod pathcase;
pub mod prompt;
pub mod registry;
pub mod replay;
pub mod resume;
pub mod run;
pub mod sdk;
pub mod steering;
pub mod terminal;
#[cfg(test)]
mod test_support;
pub mod tool_lifecycle;
pub mod tool_name;
pub mod toolcall;
pub mod trace_context;
pub mod usage;
