//! Port of docker-agent `pkg/tui/animation/transition.go`: value
//! transitions on the animation clock, easing functions, and
//! elapsed-time sampling.

use std::sync::Arc;
use std::time::Duration;

use super::coordinator::Runtime;
use crate::tea::Cmd;

/// `EasingFunc` maps a linear progress value in [0,1] to an eased value
/// in [0,1].
pub type EasingFunc = fn(f64) -> f64;

/// `EaseOutCubic` decelerates toward the end — fast start, slow finish.
pub fn ease_out_cubic(t: f64) -> f64 {
    let t = 1.0 - t;
    1.0 - t * t * t
}

/// `EaseOutQuint` decelerates more aggressively than cubic.
pub fn ease_out_quint(t: f64) -> f64 {
    let t = 1.0 - t;
    1.0 - t * t * t * t * t
}

/// `EaseInOutCubic` accelerates then decelerates symmetrically.
pub fn ease_in_out_cubic(t: f64) -> f64 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let t = -2.0 * t + 2.0;
        1.0 - t * t * t / 2.0
    }
}

/// `Linear` performs no easing — constant speed.
pub fn linear(t: f64) -> f64 {
    t
}

/// `Transition` animates a value from 0 to 1 over an animation-clock
/// duration using an easing function. It integrates with the owning
/// animation runtime: starting a transition registers an active
/// animation, and finishing or cancelling it unregisters.
///
/// ```text
/// let tr = Runtime::transition(&ar);
/// let cmd = tr.start(MEDIUM_DURATION, Some(ease_out_cubic));
/// // On each TickMsg:
/// if tr.running() {
///     tr.tick();
///     let current = from + (to - from) * tr.value();
/// }
/// ```
///
/// Go also allows a zero-value `Transition` that panics on first use
/// ("unbound"); the Rust type requires an explicit runtime binding.
pub struct Transition {
    ar: Arc<Runtime>,
    running: bool,
    started_at: Duration,
    elapsed: Duration,
    duration: Duration,
    easing: Option<EasingFunc>,
}

impl Transition {
    /// `NewTransition`: returns an idle transition owned by an animation
    /// runtime.
    pub fn new(ar: Arc<Runtime>) -> Self {
        Transition {
            ar,
            running: false,
            started_at: Duration::ZERO,
            elapsed: Duration::ZERO,
            duration: Duration::ZERO,
            easing: None,
        }
    }

    /// `Transition.SetRuntime`: binds an idle transition to a program's
    /// animation runtime. Go panics on nil (type-enforced) or on rebinding
    /// a running transition.
    pub fn set_runtime(&mut self, ar: Arc<Runtime>) {
        if self.running {
            panic!("animation: cannot rebind running transition");
        }
        self.ar = ar;
    }

    /// `Transition.Start`: begins the transition over the given duration
    /// using the provided easing function. If a transition is already
    /// running it is replaced without re-registering. Returns a command to
    /// start the tick chain when this is the first registration.
    pub fn start(&mut self, duration: Duration, easing: Option<EasingFunc>) -> Cmd {
        let duration = if duration.is_zero() {
            Duration::from_nanos(1)
        } else {
            duration
        };
        let easing = Some(easing.unwrap_or(linear));
        let was_running = self.running;
        self.running = true;
        self.started_at = self.ar.now();
        self.elapsed = Duration::ZERO;
        self.duration = duration;
        self.easing = easing;
        if !was_running {
            return self.ar.start();
        }
        Cmd::none()
    }

    /// `Transition.Tick`: samples the animation-runtime-owned clock. When
    /// the transition completes it stops automatically and unregisters
    /// from the coordinator.
    pub fn tick(&mut self) {
        if !self.running {
            return;
        }
        self.elapsed = self.current_elapsed();
        if self.elapsed >= self.duration {
            self.elapsed = self.duration;
            self.running = false;
            self.ar.unregister();
        }
    }

    /// `Transition.Cancel`: stops the transition immediately and
    /// unregisters from the coordinator. Safe to call when not running.
    pub fn cancel(&mut self) {
        if !self.running {
            return;
        }
        self.running = false;
        self.ar.unregister();
    }

    /// `Transition.Running`: whether the transition is in progress.
    pub fn running(&self) -> bool {
        self.running
    }

    /// `Transition.Elapsed`: the elapsed time within the transition.
    pub fn elapsed(&self) -> Duration {
        if self.running {
            return self.current_elapsed();
        }
        self.elapsed
    }

    /// `Transition.Duration`: the configured transition duration.
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// `Transition.Progress`: the linear progress in [0, 1].
    pub fn progress(&self) -> f64 {
        progress_at(self.elapsed(), self.duration, None)
    }

    /// `Transition.Value`: the eased progress in [0, 1]. Returns 0 before
    /// start, and 1 after the transition completes.
    pub fn value(&self) -> f64 {
        progress_at(self.elapsed(), self.duration, self.easing)
    }

    /// `Transition.Lerp`: the linearly-interpolated value between `from`
    /// and `to` at the current eased progress:
    /// `from + (to-from) * Value()`. Go's `int` maps to `i64`.
    pub fn lerp(&self, from: i64, to: i64) -> i64 {
        let v = self.value();
        from + round((to - from) as f64 * v)
    }

    fn current_elapsed(&self) -> Duration {
        let elapsed = self.ar.now().saturating_sub(self.started_at);
        if self.duration > Duration::ZERO && elapsed > self.duration {
            return self.duration;
        }
        elapsed
    }
}

/// `ProgressAt`: maps elapsed time to clamped progress in [0, 1],
/// optionally applying easing. A nonpositive duration returns 0 (an
/// unconfigured effect).
pub fn progress_at(elapsed: Duration, duration: Duration, ease: Option<EasingFunc>) -> f64 {
    if duration.is_zero() || elapsed.is_zero() {
        return 0.0;
    }
    if elapsed >= duration {
        return 1.0;
    }
    let progress = elapsed.as_secs_f64() / duration.as_secs_f64();
    match ease {
        Some(ease) => ease(progress),
        None => progress,
    }
}

fn round(f: f64) -> i64 {
    if f >= 0.0 {
        (f + 0.5) as i64
    } else {
        -((-f + 0.5) as i64)
    }
}