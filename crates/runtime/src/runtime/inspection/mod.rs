//! Port of docker-agent `pkg/runtime/inspection`: side-effect-free views of
//! agents and toolsets (`inspection.go`, `capabilities.go`).

mod capabilities;
// Mirrors Go's file layout (inspection/inspection.go).
#[allow(clippy::module_inception)]
mod inspection;

pub use capabilities::*;
pub use inspection::*;

#[cfg(test)]
mod capabilities_test;
#[cfg(test)]
mod inspection_test;
