//! Config loading for ruagent: port of docker-agent `pkg/config` (loader,
//! validation, runtime helpers), `pkg/config/sources`, `pkg/config/ocisource`
//! and `pkg/oci`. Schema types live in `ruagent-config`. See
//! docs/port/configload.md.

pub mod config;
pub mod error;

pub use error::{Error, Result};
pub mod name;
pub mod oci;

#[cfg(test)]
pub(crate) mod testutil {
    /// Serializes tests that touch process-global state (env vars, config dir).
    pub(crate) static GLOBAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
}
