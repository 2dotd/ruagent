//! Shared helpers for the ported `pkg/app` test suites. Ledger:
//! `docs/port/app.md`.
//!
//! Go's `testing/synctest` has no Rust equivalent: the ports use real time
//! with bounded waits and deterministic seams (`Gate`, `wait_until`) —
//! ledger DEVIATIONS.

use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use ruagent_core::context::Context;
use ruagent_runtime::session::{Session, SharedSession};
use tokio_util::sync::CancellationToken;

use crate::app::{App, Opt};
use crate::mock::MockRuntime;
use crate::subscriber::TICK;

/// Bound for every real-time wait (Go's synctest is virtual; these are the
/// largest latencies the tests can legitimately see: one 50ms throttle
/// window plus thread scheduling).
pub(super) const WAIT: Duration = Duration::from_secs(30);

pub(super) fn test_session() -> SharedSession {
    Arc::new(RwLock::new(Session::new()))
}

pub(super) fn new_app(ctx: &Context) -> Arc<App> {
    App::new(ctx, Arc::new(MockRuntime::new()), test_session(), Vec::<Opt>::new())
}

/// Stands in for Go's `resume`/`release` channels: a Sync gate the handler
/// blocks on until the test opens it. (`std::sync::mpsc::Receiver` is
/// `!Sync`, so it cannot enter the handler closure; Go's `select` on channel
/// close + ctx.Done becomes a flag + cancel-token poll.)
pub(super) struct Gate {
    mu: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            mu: Mutex::new(false),
            cv: Condvar::new(),
        })
    }

    /// Go `close(resume)` / `close(release)`: once open, every wait passes.
    pub(super) fn open(&self) {
        *self.mu.lock().expect("gate mutex poisoned") = true;
        self.cv.notify_all();
    }

    /// Whether the gate has been opened (test polling seam).
    pub(super) fn is_open(&self) -> bool {
        *self.mu.lock().expect("gate mutex poisoned")
    }

    /// Blocks until opened or `cancel` fires (Go `select { case <-resume:
    /// case <-ctx.Done(): return }`).
    pub(super) fn wait(&self, cancel: &CancellationToken) {
        let mut opened = self.mu.lock().expect("gate mutex poisoned");
        while !*opened {
            if cancel.is_cancelled() {
                return;
            }
            opened = self.cv
                .wait_timeout(opened, TICK)
                .expect("condvar wait poisoned")
                .0;
        }
    }
}

/// Real-time stand-in for `synctest.Wait()` quiescence: polls `cond` until
/// true or [`WAIT`] elapses.
pub(super) fn wait_until(cond: impl Fn() -> bool, what: &str) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("timed out waiting for {what}");
}
