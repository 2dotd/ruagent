//! Port of `pkg/chatserver` (docker-agent, read-only): an OpenAI-compatible
//! HTTP server exposing agents through `/v1/chat/completions` and
//! `/v1/models`.
//!
//! Module map (Go file → Rust module):
//! - `server.go` → [`server`] (router, middlewares, handlers, `run`)
//! - `types.go` → [`types`]
//! - `agent.go` → [`agent`] (session build, agent policy, run loop)
//! - `conversations.go` → [`conversations`]
//! - `conversation_lock.go` → [`conversation_lock`]
//! - `runtime_pool.go` → [`runtime_pool`] (runner pool + seam trait)
//! - `sseStream` (server.go) → [`sse`] (gate hook via [`server::TerminalGate`])
//! - `openapi.go` → [`openapi`] (static schema handler)
//!
//! Tests mirror the Go `*_test.go` file names under [`tests`].

pub mod agent;
pub mod conversation_lock;
pub mod conversations;
pub mod cors;
pub mod openapi;
pub mod run;
pub mod runtime_pool;
pub mod server;
pub mod sse;
pub mod types;

#[cfg(test)]
mod tests;
