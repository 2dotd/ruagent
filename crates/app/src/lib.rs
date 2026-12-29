//! Port of docker-agent `pkg/app` (App: the embedder-facing event bus and
//! session/run façade). Ledger: `docs/port/app.md`.
//!
//! Go fans `tea.Msg` over a goroutine bus; here the bus carries
//! [`bus::Stamped`] envelopes of [`ruagent_runtime::Event`] over std-channel +
//! condvar primitives with short poll ticks (see the ledger's DEVIATIONS).

pub mod bus;
pub mod cli;
pub mod eventmerge;
pub mod export;
pub mod replay;
pub mod side_query;
pub mod stream_guard;
pub mod subscriber;
pub mod transcript;
pub mod undo;

// Added last (files-first discipline): app + test scaffolding.
pub mod app;
#[cfg(test)]
mod mock;
#[cfg(test)]
mod tests;
pub mod tui_adapter;
