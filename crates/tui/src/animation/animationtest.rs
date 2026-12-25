//! Port of docker-agent `pkg/tui/animation/animationtest`: a
//! deterministic [`Scheduler`] for tests.
//!
//! Go's `Clock` exposes `NowTime`/`Pending` fields and re-callable
//! `tea.Cmd`s; this port keeps the same observable contract (scheduled
//! ticks are queued, [`Clock::step`] pops and delivers the next one,
//! [`Clock::advance`] moves the clock without delivering) behind private
//! state, because Rust futures are single-shot.
//!
//! Go's clock is a `time.Time`, so test gaps like `50ms - TickRate` can
//! be negative. Rust `Duration` is unsigned; [`Clock::advance_nanos`] is
//! the signed escape hatch those tests need.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::coordinator::{Runtime, Scheduler};
use crate::tea::{Cmd, Msg};

struct PendingTick {
    factory: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>,
    delay: Duration,
}

/// `Clock`: a deterministic animation scheduler for tests.
pub struct Clock {
    // Signed nanos since the Unix epoch: see the module docs.
    now_nanos: Arc<Mutex<i128>>,
    pending: Arc<Mutex<Vec<PendingTick>>>,
}

impl Clock {
    /// `NewClock`'s clock half: starts at `start`.
    pub fn new(start: SystemTime) -> Arc<Self> {
        let nanos = start
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as i128)
            .unwrap_or(0);
        Arc::new(Clock {
            now_nanos: Arc::new(Mutex::new(nanos)),
            pending: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// `Clock.Advance`: moves the clock forward without delivering a
    /// scheduled tick.
    pub fn advance(&self, d: Duration) {
        self.advance_nanos(d.as_nanos() as i128);
    }

    /// Signed advance (nanos); Go tests express gaps like
    /// `50ms - TickRate` through `time.Time`'s negative `Add`.
    pub fn advance_nanos(&self, nanos: i128) {
        *self.now_nanos.lock().unwrap() += nanos;
    }

    /// `Clock.Step`: pops the next pending tick command, advances the
    /// clock by its delay, and returns its message. Panics when no tick
    /// is pending (Go: `t.Fatal("expected pending animation tick")`).
    pub fn step(&self) -> Msg {
        let entry = {
            let mut pending = self.pending.lock().unwrap();
            assert!(
                !pending.is_empty(),
                "expected pending animation tick"
            );
            pending.remove(0)
        };
        let delivered = self.deliver_at(entry.delay);
        (entry.factory)(delivered)
    }

    fn deliver_at(&self, delay: Duration) -> SystemTime {
        let mut nanos = self.now_nanos.lock().unwrap();
        *nanos += delay.as_nanos() as i128;
        to_system_time(*nanos)
    }
}

impl Scheduler for Clock {
    fn now(&self) -> SystemTime {
        to_system_time(*self.now_nanos.lock().unwrap())
    }

    fn tick(&self, delay: Duration, create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>) -> Cmd {
        // Queue the tick so `step` can deliver it, and hand the runtime a
        // command over the same factory: running the command advances the
        // clock by the delay, exactly like Go's re-callable closure.
        self.pending.lock().unwrap().push(PendingTick {
            factory: Arc::clone(&create_msg),
            delay,
        });
        let now_nanos = Arc::clone(&self.now_nanos);
        Cmd::from_fn(move || {
            let delivered = {
                let mut nanos = now_nanos.lock().unwrap();
                *nanos += delay.as_nanos() as i128;
                to_system_time(*nanos)
            };
            Some(create_msg(delivered))
        })
    }
}

/// `animationtest.NewClock`: returns a Clock starting at `start` and an
/// animation Runtime wired to it. Go defaults a zero start to
/// `Unix(1, 0)`; Rust callers pass the start explicitly.
pub fn new_clock(start: SystemTime) -> (Arc<Clock>, Arc<Runtime>) {
    let clock = Clock::new(start);
    let ar = Runtime::with_scheduler(Arc::clone(&clock) as Arc<dyn Scheduler>);
    (clock, ar)
}

fn to_system_time(nanos: i128) -> SystemTime {
    let clamped = nanos.max(0) as u128;
    let secs = (clamped / 1_000_000_000) as u64;
    let subsec = (clamped % 1_000_000_000) as u32;
    UNIX_EPOCH + Duration::new(secs, subsec)
}