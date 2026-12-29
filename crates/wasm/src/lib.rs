//! Port of docker-agent `cmd/wasm`: the browser entry point
//! (`globalThis.dockerAgent`). See `docs/port/wasm.md`.
//!
//! - [`events`] (Go `events.go`) flattens runtime events, in their JSON wire
//!   form, into the JS events the page sees.
//! - [`answers`] (Go `handle.go` `parseDecision`/`parseElicitationAnswer`)
//!   reads the page's replies.
//! - [`config`] (Go `parseConfigJS`/`listAgentsJS`/`configToMap`), behind
//!   the `native` feature.
//! - [`bindings`]: the `wasm-bindgen` exports, wasm32 only.
//!
//! Both portable modules work on `serde_json::Value`, so they build for
//! `wasm32-unknown-unknown` without the runtime crates.

pub mod answers;
pub mod events;

#[cfg(feature = "native")]
pub mod config;

#[cfg(target_arch = "wasm32")]
pub mod bindings;
