//! ruagent command-line interface: port of docker-agent `main.go` + `cmd/root`.
//! See `docs/port/cli.md` for the Go → Rust mapping and the test ledger.

pub mod cmd;
pub mod compat;
pub mod error;

// Layout v2 moved these modules to their owning crates. They are compiled in
// from there until `ruagent-support` exports `version` and `ruagent-platform`
// exports `userconfig`; then these become `pub use ruagent_xxx::module`.
#[path = "../../platform/src/userconfig/mod.rs"]
pub mod userconfig;
#[path = "../../support/src/version/mod.rs"]
pub mod version;

pub use cmd::root::{execute, Io};
pub use error::{CliError, StatusError};

#[cfg(test)]
pub(crate) mod test_support;
