//! Port of docker-agent `pkg/runtime/eventmerge/coalesce.go`: time-windowed
//! coalescing of the streaming deltas [`merge`](super::merge) joins.

use std::time::Duration;

use ruagent_core::Context;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::runtime::event::Event;

use super::{delta_size, merge, mergeable};

/// Go `DefaultWindow`: the coalescing window used when none is configured.
/// It matches the TUI's event throttle.
pub const DEFAULT_WINDOW: Duration = Duration::from_millis(50);

/// Go `maxPendingBytes`: bounds the content held back in one window, so a
/// burst of tool output is flushed early instead of building one oversized
/// event.
pub(super) const MAX_PENDING_BYTES: usize = 64 << 10;

/// Go `Coalesce`: forwards the events of `rx`, merging streaming deltas
/// (see [`merge`](super::merge)) so at most one batch of them is emitted
/// per window.
///
/// - A delta arriving after a quiet spell of at least `window` is
///   forwarded immediately, so the first token is never delayed.
/// - Any other event first flushes the pending deltas, so the merged
///   stream keeps the original order.
/// - Pending deltas are flushed early once they reach
///   [`MAX_PENDING_BYTES`], and when `rx` is closed.
///
/// A window <= 0 disables coalescing and returns `rx` itself.
///
/// The returned receiver is closed once `rx` is closed. `coalesce` always
/// drains `rx` to the end, discarding events once `ctx` is done, so the
/// producer never blocks on an abandoned consumer.
///
/// Deviation from Go: Go runs on unbuffered channels; tokio `mpsc` has no
/// zero-capacity channel, so the output uses capacity 1. With the
/// prompt-receive pattern the tests exercise, the two are
/// indistinguishable; only the internal buffer depth differs.
pub fn coalesce(
    ctx: &Context,
    mut rx: mpsc::Receiver<Event>,
    window: Duration,
) -> mpsc::Receiver<Event> {
    if window.is_zero() {
        return rx;
    }

    let (tx, out) = mpsc::channel(1);
    let done = ctx.cancel.clone();
    tokio::spawn(async move {
        let mut c = Coalescer {
            done,
            out: tx,
            window,
            pending: Vec::new(),
            pending_bytes: 0,
            last_emit: None,
            deadline: None,
        };
        if !c.run(&mut rx).await {
            while rx.recv().await.is_some() {}
        }
        // `c` (holding the sender) drops here: `out` closes once `rx` is
        // closed or `ctx` is done (Go's `defer close(out)`).
    });
    out
}

struct Coalescer {
    done: CancellationToken,
    out: mpsc::Sender<Event>,
    window: Duration,

    pending: Vec<Event>,
    pending_bytes: usize,
    last_emit: Option<tokio::time::Instant>,
    /// Go's `*time.Timer`: the pending-flush deadline while a timer runs.
    /// `None` stands for Go's `timer == nil`.
    deadline: Option<tokio::time::Instant>,
}

impl Coalescer {
    /// Go `run`: forwards `rx` until it is closed. Returns false if `done`
    /// was closed first, leaving the rest of `rx` to the caller.
    async fn run(&mut self, rx: &mut mpsc::Receiver<Event>) -> bool {
        loop {
            // The deadline is copied so the tick future does not borrow
            // `self` across the select (Go re-derives `tick` from
            // `c.timer.C` each loop).
            let deadline = self.deadline;
            let tick = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                maybe = rx.recv() => match maybe {
                    None => return self.flush().await,
                    Some(event) => {
                        if !self.accept(event).await {
                            return false;
                        }
                    }
                },
                _ = tick => {
                    self.deadline = None;
                    if !self.flush().await {
                        return false;
                    }
                }
            }
        }
    }

    /// Go `accept`: returns false if `done` was closed first.
    async fn accept(&mut self, event: Event) -> bool {
        if !mergeable(&event) {
            return self.flush().await && self.send(event).await;
        }

        if self.pending.is_empty() && self.last_emit.is_none_or(|t| t.elapsed() >= self.window) {
            self.last_emit = Some(tokio::time::Instant::now());
            return self.send(event).await;
        }

        self.pending_bytes += delta_size(&event);
        self.pending.push(event);
        if self.pending_bytes >= MAX_PENDING_BYTES {
            return self.flush().await;
        }
        if self.deadline.is_none() {
            // Go: `time.NewTimer(window - time.Since(lastEmit))`, i.e. the
            // deadline is lastEmit + window. A fresh runtime has no
            // lastEmit (Go's zero time), but that case forwarded above.
            let base = self.last_emit.unwrap_or_else(tokio::time::Instant::now);
            self.deadline = Some(base + self.window);
        }
        true
    }

    /// Go `flush`: sends the merged pending deltas. Returns false if
    /// `done` was closed first.
    async fn flush(&mut self) -> bool {
        self.deadline = None; // Go: timer.Stop()
        if self.pending.is_empty() {
            return true;
        }

        for event in merge(std::mem::take(&mut self.pending)) {
            if !self.send(event).await {
                return false;
            }
        }
        self.pending_bytes = 0;
        self.last_emit = Some(tokio::time::Instant::now());
        true
    }

    /// Go `send`: blocking send that gives up once `done` is closed.
    async fn send(&mut self, event: Event) -> bool {
        // Field-local borrows so the handlers need no borrow of `self`.
        let out = &self.out;
        let done = &self.done;
        tokio::select! {
            res = out.send(event) => res.is_ok(),
            _ = done.cancelled() => false,
        }
    }
}
