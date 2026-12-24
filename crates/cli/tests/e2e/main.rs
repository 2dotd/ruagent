//! End-to-end suite: port of docker-agent `e2e/**` (see `docs/port/e2e.md`).
//!
//! Every test lives under the `e2e` module so the docker `e2e` service filter
//! `-E test(/e2e/)` selects it. Tests drive the real `ruagent` binary
//! (`RUAGENT_BIN`, else the cargo-built one) with cwd = `crates/cli/tests`, so
//! the agent YAML paths (`testdata/basic.yaml`) are the same as in Go.

#[path = "suite/mod.rs"]
mod e2e;
