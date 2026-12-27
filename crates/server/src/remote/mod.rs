//! Port of docker-agent `pkg/runtime/remote` (slice 1): the remote-server
//! runtime package surface — the [`Backend`] client interface
//! ([`remote_client`]) and the package defaults (Go `defaults.go`).
//!
//! Later slices land `Client` (client.go, the HTTP/Connect-RPC
//! implementation) and `RemoteRuntime: Runtime` (remote_runtime.go).

// Go `client.go` slice. `allow(dead_code)`: the client surface has no
// caller until the `remote_runtime` slice lands (same pattern as
// session_manager.rs slice stubs).
#[allow(dead_code)]
pub mod client;
mod remote_client;

pub use remote_client::Backend;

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
