//! Port of docker-agent `pkg/input`: context-cancellable line reading.

use std::io::{self, BufRead, BufReader, Read};

use tokio_util::sync::CancellationToken;

/// Go `ReadLine`: waits for one line (including its `\n`) or cancellation.
/// Cancellation cannot interrupt the read itself: the blocking reader keeps
/// running on its own thread and its result is dropped, as in Go.
/// EOF before a newline is an error (`UnexpectedEof`), mirroring Go's
/// `ReadString` returning `io.EOF`.
pub async fn read_line<R>(cancel: &CancellationToken, rd: R) -> io::Result<String>
where
    R: Read + Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let res = BufReader::new(rd).read_line(&mut line).and_then(|_| {
            if line.ends_with('\n') {
                Ok(line)
            } else {
                Err(io::Error::from(io::ErrorKind::UnexpectedEof))
            }
        });
        let _ = tx.send(res);
    });
    tokio::select! {
        _ = cancel.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "context canceled")),
        res = rx => res.unwrap_or_else(|_| Err(io::Error::other("line reader stopped"))),
    }
}
