//! Port of `dial_unix.go`.

use std::io;

use tokio::net::UnixStream;

use super::strip_unix_scheme;

/// Connection returned by [`dial_unix`] (Go `net.Conn`).
pub type Conn = UnixStream;

/// A simple wrapper for `net.Dial("unix")` (`DialUnix`). Cancellation is the
/// caller dropping the future, the Rust counterpart of Go's `ctx`.
pub async fn dial_unix(path: &str) -> io::Result<Conn> {
    UnixStream::connect(strip_unix_scheme(path)).await
}
