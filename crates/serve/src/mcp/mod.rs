//! Port of docker-agent `pkg/mcp`: serve an agent (or a whole team) as an
//! MCP server over stdio or stateless HTTP, plus the `--attach` client that
//! drives a running run's session through its HTTP control plane.
//!
//! Go source of record: `pkg/mcp/{server.go,attach.go}` (plus the
//! `pkg/internal/serveteam` load flow; the `pkg/httpsec` bearer primitive now
//! comes from `ruagent_support::httpsec` — the local inline port was deleted
//! when qw-c3's full `pkg/httpsec` landed, coordinator instruction).
//! Port ledger: `docs/port/serve-mcp.md`.

pub mod attach;
pub mod remote;
pub mod server;
pub mod serveteam;

// 1:1 test ports (see docs/port/serve-mcp.md); test_loader is the stand-in
// team loader the tests build teams with.
#[cfg(test)]
mod attach_tests;
#[cfg(test)]
mod runtime_config_tests;
#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod test_loader;
