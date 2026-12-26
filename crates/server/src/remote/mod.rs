//! Port of docker-agent `pkg/runtime/remote` (slice 1): the remote-server
//! runtime package surface — the [`Backend`] client interface
//! ([`remote_client`]) and the package defaults (Go `defaults.go`).
//!
//! Later slices land `Client` (client.go, the HTTP/Connect-RPC
//! implementation) and `RemoteRuntime: Runtime` (remote_runtime.go).

mod remote_client;

pub use remote_client::Backend;

// Go `defaults.go`. Unexported there; the `allow` keeps them private
// until the client/runtime slices consume them (a lib crate lints unused
// private items).

/// Go `defaultEventChannelCapacity`.
#[allow(dead_code)] // consumed by client.go / remote_runtime.go slices
const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 128;

/// Go `maxSSELineBytes`: a tool response may exceed bufio.Scanner's
/// default 64 KiB line limit.
#[allow(dead_code)] // consumed by the SSE client slice
const MAX_SSE_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Go `firstElicitationID`: the sole-pending-request fallback — at most
/// one elicitation ID is meaningful (see
/// [`Backend::resume_elicitation`](remote_client::Backend::resume_elicitation)).
#[allow(dead_code)] // consumed by client.go's ResumeElicitation
fn first_elicitation_id(ids: &[String]) -> &str {
    ids.first().map(String::as_str).unwrap_or_default()
}

#[cfg(test)]
mod tests;
