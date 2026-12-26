//! Port of `pkg/ahphost/protocol` (`server.go`'s package doc): the Agent
//! Host Protocol engine — JSON-RPC over WebSocket, channels whose state
//! changes through the protocol's reducers in one order, subscriptions and
//! reconnection. It knows no feature: features register the commands and
//! client actions they handle.
//!
//! Seams (ledger in `docs/port/serve-ahphost.md`):
//! - **S-1 reducer seam**: the root channel reduces through an injectable
//!   [`hub::RootReducer`]; the default applies nothing until the `ahp`
//!   reducers slice lands (Go calls `ahp.ApplyActionToRoot` directly).
//! - **S-2 transport seam**: [`conn::Transport`] abstracts the WebSocket;
//!   the axum upgrade lands with the server slice, tests use an in-memory
//!   duplex pair.
//! - **S-3 caller context**: Go threads the client ID (and the server's
//!   cancellation context) through `context.Context`; the port passes a
//!   [`server::Ctx`] carrying the client ID only. Cancellation reaches
//!   handlers through the connection's shutdown signal instead.

pub mod conn;
pub mod hub;
pub mod jsonrpc;
pub mod server;

#[cfg(test)]
mod tests;

pub use conn::{PeerKey, Transport, TransportError};
pub use hub::{
    Channel, ClientDispatchError, EffectQueue, Follower, Hub, HubError, ReduceOutcome, Releaser,
    Tx,
};
pub use jsonrpc::{
    decode_params, error_frame, errorf, invalid_params, notification_frame, result_frame,
    to_wire_error, Error, RpcMessage,
};
pub use server::{action_type, pure, reject, ActionKind, Ctx, Rule, Server};