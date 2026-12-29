//! Port of `pkg/tools/a2a`: a toolset connecting to remote A2A agents.
//!
//! Source: `a2a.go` → [`toolset`], `card.go` → [`card`], `carderror.go` →
//! [`carderror`]; the a2a-go v2 client surface it drives (card resolver,
//! client factory, JSON-RPC 1.0 and 0.3 streaming transports) → [`client`].
//! `creator.go` (the teamloader registration) is ported as
//! `ruagent_teamloader::toolsets::creators::a2a_creator`.
//!
//! Deviations (see `docs/port/tools.md`):
//! - Go's `CreateToolSet` builds a JavaScript expander from the env
//!   provider; the engine is not ported, so the caller injects a
//!   [`HeaderExpander`] (as for openapi).
//! - The handler's error chain wraps the stream error as Go's `%w` does;
//!   Go's tests also compare the context passed to the sender, which has no
//!   identity in ruagent.
//! - Headers go to every request of the selected interface; Go scopes them
//!   to that interface's origin (`upstream.NewHeaderTransportForOrigin`),
//!   which is the only origin the transport posts to. reqwest strips
//!   credentials on cross-origin redirects.

mod card;
mod carderror;
pub mod client;
mod toolset;

#[cfg(test)]
mod testserver;

#[cfg(test)]
mod a2a_tests;
#[cfg(test)]
mod backoff_tests;
#[cfg(test)]
mod carderror_tests;
#[cfg(test)]
mod compat_tests;
#[cfg(test)]
mod expander_tests;
#[cfg(test)]
mod streaming_sender_tests;
#[cfg(test)]
mod v1_server_tests;

pub use toolset::{A2aToolset, HeaderExpander, Options};
