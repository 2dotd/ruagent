//! Port of docker-agent `pkg/sandbox` (Docker Sandboxes lifecycle through the
//! standalone `sbx` CLI) and `pkg/sandbox/kit` (host-side kit staging).
//! Every `sbx` invocation goes through [`runner::CommandRunner`].
//! See docs/port/sandbox.md for the Go -> Rust mapping and deviations.

pub mod args;
pub mod backend;
pub mod cloud;
pub mod error;
pub mod kit;
pub mod loginkit;
pub mod options;
pub mod paths;
pub mod runner;
pub mod sandbox;
pub mod source;

#[cfg(test)]
mod testutil;

pub use args::{extra_workspace, extra_workspace_for_source, guest_agent_ref};
pub use backend::Backend;
pub use error::{Error, ErrorKind, Result};
pub use loginkit::login_kit;
pub use options::Options;
pub use paths::{canonical_file_path, canonical_path};
pub use sandbox::{env_for_agent, env_for_source, Existing, PROXY_MANAGED_ENV_VARS};
pub use source::{DefaultResolver, EnvVarGatherer, SourceResolver};
