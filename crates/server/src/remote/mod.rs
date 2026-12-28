//! Port of docker-agent `pkg/runtime/remote`: the remote-server runtime
//! package surface — the [`Backend`] client interface ([`remote_client`]),
//! the HTTP [`client`] implementation (client.go), the
//! [`RemoteRuntime`] (remote_runtime.go), and the package defaults
//! (Go `defaults.go`).

// Go `client.go` slice. `allow(dead_code)`: `Client` is constructed by the
// server wiring (a later slice); until then nothing builds one, so the
// crate-internal chain behind it reads as dead.
#[allow(dead_code)]
pub mod client;
mod remote_client;
pub mod remote_runtime;

pub use remote_client::Backend;
pub use remote_runtime::RemoteRuntime;

// Go `defaults.go`. Unexported there; consumed by the client slice.

/// Go `defaultEventChannelCapacity`.
const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 128;

/// Go `maxSSELineBytes`: a tool response may exceed bufio.Scanner's
/// default 64 KiB line limit.
const MAX_SSE_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Go `firstElicitationID`: the sole-pending-request fallback — at most
/// one elicitation ID is meaningful (see
/// [`Backend::resume_elicitation`](remote_client::Backend::resume_elicitation)).
/// The Rust `resume_elicitation` maps Go's variadic to `Option<&str>` and
/// defaults an absent ID inline, so this helper has no caller yet; kept for
/// parity with the Go source.
#[allow(dead_code)]
fn first_elicitation_id(ids: &[String]) -> &str {
    ids.first().map(String::as_str).unwrap_or_default()
}

#[cfg(test)]
mod tests;
