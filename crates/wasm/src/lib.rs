//! Port of docker-agent `cmd/wasm`: the browser entry point
//! (`globalThis.dockerAgent`). See `docs/port/wasm.md`.
//!
//! - [`events`] (Go `events.go`) flattens runtime events, in their JSON wire
//!   form, into the JS events the page sees.
//! - [`answers`] (Go `handle.go` `parseDecision`/`parseElicitationAnswer`)
//!   reads the page's replies.
//! - [`session`] (Go `session.go`, `handle.go` `answer`) is the turn
//!   lifecycle over a backend trait.
//! - [`options`] (Go `parseSessionOptions`/`jsDocuments`) reads the
//!   session options object.
//! - [`audit`] (Go `checkBrowserConfig` & co.) rejects config the browser
//!   cannot honour, behind `native`.
//! - [`config`] (Go `parseConfigJS`/`listAgentsJS`/`configToMap`), behind
//!   the `native` feature.
//! - [`host`] (Go `openSession`/`newSession`, `lifetimeContext`, profile
//!   tables), [`providers`] (Go `providers.go`, `cloud*.go`, `vertex.go`)
//!   and [`toolsets`] (Go browser toolset registry, `ragCreator`): the
//!   runtime-backed session, behind `native`.
//! - [`bindings`]: the `wasm-bindgen` exports, wasm32 only.
//! - [`entry`] (Go `main`, `createSessionJS`, `chatJS`, `abortJS`):
//!   registers `globalThis.dockerAgent` over a [`entry::BrowserHost`],
//!   wasm32 only.
//! - [`bridge`] (Go `bridge.go` JS glue: promises, `emit`/`notify`,
//!   `awaitJS`) and [`handle`] (Go `sessionHandle`), wasm32 only.
//!
//! Both portable modules work on `serde_json::Value`, so they build for
//! `wasm32-unknown-unknown` without the runtime crates.

pub mod answers;
pub mod events;
pub mod options;
pub mod session;

#[cfg(feature = "native")]
pub mod audit;
#[cfg(feature = "native")]
pub mod config;
#[cfg(feature = "native")]
pub mod host;
#[cfg(feature = "native")]
pub mod providers;
#[cfg(feature = "native")]
pub mod toolsets;

#[cfg(target_arch = "wasm32")]
pub mod bindings;
#[cfg(target_arch = "wasm32")]
pub mod bridge;
#[cfg(target_arch = "wasm32")]
pub mod entry;
#[cfg(target_arch = "wasm32")]
pub mod handle;
