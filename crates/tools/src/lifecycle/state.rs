//! Port of `pkg/tools/lifecycle/state.go`.

use std::fmt;
use std::sync::RwLock;
use std::time::Instant;

use super::Error;

/// High-level lifecycle state of a toolset. Same state machine as Go:
///
/// ```text
/// Stopped ──Start()──▶ Starting ──ok──▶ Ready
///    ▲                    │ err          │ Wait()/Close()
///    │                    ▼              ▼
///    └─────── Stop() ── Failed ◀──── Restarting ──ok──▶ Ready
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct State(pub i32);

impl State {
    pub const STOPPED: State = State(0);
    pub const STARTING: State = State(1);
    pub const READY: State = State(2);
    pub const DEGRADED: State = State(3);
    pub const RESTARTING: State = State(4);
    pub const FAILED: State = State(5);

    /// Requires external action (Start/Restart/Stop) to leave.
    pub fn is_terminal(self) -> bool {
        self == Self::STOPPED || self == Self::FAILED
    }

    /// Can serve requests (Ready or Degraded).
    pub fn is_usable(self) -> bool {
        self == Self::READY || self == Self::DEGRADED
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.0 {
            0 => "stopped",
            1 => "starting",
            2 => "ready",
            3 => "degraded",
            4 => "restarting",
            5 => "failed",
            n => return write!(f, "state({n})"),
        };
        f.write_str(name)
    }
}

/// Copyable snapshot of a [`Tracker`].
#[derive(Debug, Clone)]
pub struct StateInfo {
    pub state: State,
    pub since: Instant,
    pub last_error: Option<Error>,
    pub restart_count: i32,
}

#[derive(Debug)]
struct TrackerInner {
    state: State,
    since: Instant,
    last_err: Option<Error>,
    restart_count: i32,
}

/// Thread-safe state holder shared by all transports. Transition validity is
/// the supervisor's job. `Default` starts in `Stopped`, like the Go zero value.
#[derive(Debug)]
pub struct Tracker(RwLock<TrackerInner>);

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self(RwLock::new(TrackerInner {
            state: State::STOPPED,
            since: Instant::now(),
            last_err: None,
            restart_count: 0,
        }))
    }

    /// Transition to `s`, clearing the last error. Same-state set is a no-op.
    pub fn set(&self, s: State) {
        let mut t = self.0.write().unwrap();
        if t.state == s {
            return;
        }
        t.state = s;
        t.since = Instant::now();
        t.last_err = None;
    }

    /// Transition to `s` and record `err` as the last error.
    pub fn fail(&self, s: State, err: Option<Error>) {
        let mut t = self.0.write().unwrap();
        t.state = s;
        t.since = Instant::now();
        t.last_err = err;
    }

    pub fn inc_restarts(&self) -> i32 {
        let mut t = self.0.write().unwrap();
        t.restart_count += 1;
        t.restart_count
    }

    pub fn reset_restarts(&self) {
        self.0.write().unwrap().restart_count = 0;
    }

    pub fn snapshot(&self) -> StateInfo {
        let t = self.0.read().unwrap();
        StateInfo {
            state: t.state,
            since: t.since,
            last_error: t.last_err.clone(),
            restart_count: t.restart_count,
        }
    }

    pub fn state(&self) -> State {
        self.0.read().unwrap().state
    }

    pub fn last_error(&self) -> Option<Error> {
        self.0.read().unwrap().last_err.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn state_string() {
        let cases = [
            (State::STOPPED, "stopped"),
            (State::STARTING, "starting"),
            (State::READY, "ready"),
            (State::DEGRADED, "degraded"),
            (State::RESTARTING, "restarting"),
            (State::FAILED, "failed"),
            (State(99), "state(99)"),
            (State(-1), "state(-1)"),
        ];
        for (s, want) in cases {
            assert_eq!(s.to_string(), want);
        }
    }

    #[test]
    fn state_is_terminal() {
        assert!(State::STOPPED.is_terminal());
        assert!(State::FAILED.is_terminal());
        assert!(!State::STARTING.is_terminal());
        assert!(!State::READY.is_terminal());
        assert!(!State::DEGRADED.is_terminal());
        assert!(!State::RESTARTING.is_terminal());
    }

    #[test]
    fn state_is_usable() {
        assert!(State::READY.is_usable());
        assert!(State::DEGRADED.is_usable());
        assert!(!State::STOPPED.is_usable());
        assert!(!State::STARTING.is_usable());
        assert!(!State::RESTARTING.is_usable());
        assert!(!State::FAILED.is_usable());
    }

    #[test]
    fn tracker_new_is_stopped() {
        let snap = Tracker::new().snapshot();
        assert_eq!(snap.state, State::STOPPED);
        assert!(snap.last_error.is_none());
        assert_eq!(snap.restart_count, 0);
    }

    #[test]
    fn tracker_default_is_stopped() {
        let t = Tracker::default();
        assert_eq!(t.state(), State::STOPPED);
        assert!(t.last_error().is_none());
    }

    #[test]
    fn tracker_set_clears_error() {
        let t = Tracker::new();
        t.fail(State::RESTARTING, Some(Error::msg("boom")));
        assert!(t.last_error().is_some());
        t.set(State::READY);
        assert_eq!(t.state(), State::READY);
        assert!(t.last_error().is_none());
    }

    #[test]
    fn tracker_set_same_state_is_noop() {
        let t = Tracker::new();
        t.set(State::READY);
        let first = t.snapshot();
        t.set(State::READY);
        assert_eq!(first.since, t.snapshot().since);
    }

    #[test]
    fn tracker_fail_records_error() {
        let boom = Error::msg("transport reset");
        let t = Tracker::new();
        t.fail(State::RESTARTING, Some(boom.clone()));
        let snap = t.snapshot();
        assert_eq!(snap.state, State::RESTARTING);
        assert!(snap.last_error.unwrap().is_same(&boom));
    }

    #[test]
    fn tracker_restart_counter() {
        let t = Tracker::new();
        assert_eq!(t.inc_restarts(), 1);
        assert_eq!(t.inc_restarts(), 2);
        assert_eq!(t.inc_restarts(), 3);
        t.reset_restarts();
        assert_eq!(t.snapshot().restart_count, 0);
    }

    #[test]
    fn tracker_concurrent() {
        let t = Arc::new(Tracker::new());
        let handles: Vec<_> = (0..100)
            .map(|_| {
                let t = t.clone();
                std::thread::spawn(move || {
                    t.set(State::STARTING);
                    t.set(State::READY);
                    t.fail(State::RESTARTING, Some(Error::msg("boom")));
                    t.inc_restarts();
                    let _ = t.snapshot();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(t.snapshot().restart_count, 100);
    }
}
