//! Port of docker-agent `pkg/tools/lifecycle`: the shared vocabulary for
//! long-running toolsets (MCP servers, remote MCP, LSP) — typed error
//! sentinels, a [`State`] enum, a [`Tracker`], and a [`Supervisor`] that drives
//! a [`Connector`] through connect / watch / restart / stop.
//!
//! Owned by ru-mcp (see docs/port/mcp.md); ru-tools only re-exports it.

mod classify;
mod errors;
mod policy;
mod state;
mod supervisor;

#[cfg(test)]
mod supervisor_tests;

pub use classify::{classify, is_permanent, is_transient};
pub use errors::{Error, Result, Sentinel};
pub use policy::{
    parse_restart, policy_from_config, Backoff, BackoffConfig, BoxFuture, CrashLoop,
    LifecycleConfig, OnDisconnectFn, OnFailedFn, OnRestartFn, Policy, Restart, ShutdownFn,
    LIFECYCLE_PROFILE_BEST_EFFORT, LIFECYCLE_PROFILE_RESILIENT, LIFECYCLE_PROFILE_STRICT,
};
pub use state::{State, StateInfo, Tracker};
pub use supervisor::{is_background_reconnect, Connector, Session, Supervisor};
