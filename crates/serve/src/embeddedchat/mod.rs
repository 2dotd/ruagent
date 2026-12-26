//! Port of `pkg/embeddedchat`.

// The Go package is `embeddedchat` and its production file is
// `embeddedchat.go`; mirroring that 1:1 keeps the port map obvious.
#[allow(clippy::module_inception)]
mod embeddedchat;

pub use embeddedchat::*;

#[cfg(test)]
mod embeddedchat_tests;
