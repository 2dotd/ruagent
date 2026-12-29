//! Port of `dial_windows.go`.
//!
//! Deviation: Go also dials `unix://` paths over AF_UNIX on Windows; tokio
//! has no Windows AF_UNIX stream, so every path is opened as a named pipe
//! (after stripping the scheme).

use std::io;
use std::time::Duration;

use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

use super::strip_unix_scheme;

/// Connection returned by [`dial_unix`] (Go `net.Conn`).
pub type Conn = NamedPipeClient;

/// ERROR_PIPE_BUSY: every pipe instance is in use; retry until the deadline.
const ERROR_PIPE_BUSY: i32 = 231;

/// A simple wrapper for `winio.DialPipe(path, 10s)` (`DialUnix`), providing
/// API compatibility for named pipes with the Unix domain socket API.
pub async fn dial_unix(path: &str) -> io::Result<Conn> {
    let path = strip_unix_scheme(path).to_string();
    tokio::time::timeout(Duration::from_secs(10), async move {
        loop {
            match ClientOptions::new().open(&path) {
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                other => return other,
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "dial pipe timed out"))?
}
