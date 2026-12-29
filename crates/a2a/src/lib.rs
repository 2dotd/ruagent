//! Port of `pkg/a2a` (Agent-to-Agent protocol server) and the a2a-go v2 SDK
//! surface it exercises.
//!
//! Module map (Go source → Rust module):
//! - `a2a` wire types (a2a-go `a2a/core.go`, `agent.go`, `push.go`) → [`types`]
//! - protocol errors + ErrorInfo details (`a2a/errors.go`, `errordetails`) → [`error`]
//! - JSON-RPC envelope (`internal/jsonrpc`) → [`jsonrpc`]
//! - SSE framing (`internal/sse`) → [`sse`]
//! - `pkg/a2a/a2astore` → [`a2astore`]
//! - `pkg/a2a/pushsender` → [`pushsender`]
//! - `pkg/a2a/approval*` → [`approval`]
//! - `pkg/a2a/adapter.go` → [`adapter`]
//! - `pkg/a2a/executor_wrapper.go` → [`executor_wrapper`]
//! - `pkg/a2a/server.go` + a2asrv handler/taskexec → [`server`]
//!
//! Seams (pending upstream APIs; see docs/port/a2a.md):
//! - [`seam::TeamSource`] — `teamloader::load` is being ported (qw-a1)
//! - [`seam::SessionStoreExt`] — `Store::get_session_by_origin` (qw-d1)
//!
//! Resolved: [`seam::httpsec`] is a re-export of `ruagent_support::httpsec`
//! (qw-c3, landed); the provisional `FallbackHttpSec` is gone.

// Modules land in port order; uncomment as each is written.
pub mod a2astore;
pub mod ctx;
pub mod approval;
#[cfg(test)]
mod approval_flow_test;
pub mod adapter;
pub mod error;
pub mod executor_wrapper;
pub mod gourl;
pub mod handler;
pub mod jsonrpc;
pub mod pushsender;
pub mod seam;
pub mod server;
pub mod sse;
pub mod types;

pub use error::{A2aError, ErrorKind, Typed};
pub use types::{Message, MessageRole, Part, PartContent, Task, TaskState, TaskStatus};
