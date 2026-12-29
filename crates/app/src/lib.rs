//! Port of docker-agent `pkg/app` (App: the embedder-facing event bus and
//! session/run façade). Ledger: `docs/port/app.md`.
//!
//! Go fans `tea.Msg` over a goroutine bus; here the bus carries
//! [`bus::Stamped`] envelopes of [`ruagent_runtime::Event`] over std-channel +
//! condvar primitives with short poll ticks (see the ledger's DEVIATIONS).

pub mod bus;
pub mod eventmerge;
pub mod export;
pub mod side_query;
pub mod subscriber;
pub mod stream_guard;
pub mod transcript;
pub mod undo;

// Added last (files-first discipline): app + test scaffolding.
pub mod app;
pub mod tui_adapter;
#[cfg(test)]
mod mock;
#[cfg(test)]
mod tests;