//! Port of docker-agent `pkg/mcp`: serve an agent (or a whole team) as an
//! MCP server over stdio or stateless HTTP, plus the `--attach` client that
//! drives a running run's session through its HTTP control plane.
//!
//! Go source of record: `pkg/mcp/{server.go,attach.go}` (plus the
//! `pkg/internal/serveteam` load flow and the `pkg/httpsec` bearer primitive).
//! Port ledger: `docs/port/serve-mcp.md`.

pub mod httpsec;
pub mod remote;
pub mod serveteam;
// pub mod attach;   // WIP: lands next batch
// pub mod server;   // WIP: lands next batch

// Test modules land with the 1:1 test ports (see docs/port/serve-mcp.md).
// #[cfg(test)]
// mod attach_tests;
// #[cfg(test)]
// mod runtime_config_tests;
// #[cfg(test)]
// mod server_tests;
// #[cfg(test)]
// mod test_loader;
