//! Platform services that sit above `ruagent-model` (PORTING.md v2, owner
//! ru-platform-b). One module per docker-agent Go package, same names.

pub mod content;
pub mod gateway;
pub mod promptfiles;
pub mod protect;
pub mod remote;
pub mod snapshot;
pub mod toolinstall;
pub mod worktree;

#[cfg(test)]
pub(crate) mod testenv;
