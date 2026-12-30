//! Config **schema** for ruagent: port of docker-agent `pkg/config/latest`,
//! `pkg/config/types`, the frozen `pkg/config/v0..v15`, `pkg/config/legacy`,
//! `pkg/config/hcl`, `pkg/config/httprelay` and `pkg/hooks/events`.
//! Loading/validation pipelines live in `ruagent-configload`. See docs/port/config.md.

pub mod error;
pub mod godur;
pub mod hcl;
pub mod hook_events;
// Server-side relay; reqwest on wasm32 has no redirect policy or chunked reads.
#[cfg(not(target_arch = "wasm32"))]
pub mod httprelay;
pub mod latest;
pub mod legacy;
pub mod strict;
pub mod types;
pub mod versions;

pub use error::{Error, Result};
pub use godur::GoDuration;
