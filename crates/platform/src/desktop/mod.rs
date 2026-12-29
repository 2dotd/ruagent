//! Port of `docker-agent/pkg/desktop`. `socket` and the `transport` detection
//! seam are ported; the rest of the package (detection probe, login state,
//! backend API) is pending.

pub mod socket;
pub mod transport;
