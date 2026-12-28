//! Port of docker-agent `pkg/tui/animation/coordinator.go`: the
//! animation tick message, the scheduling boundary ([`Scheduler`]), the
//! program-scoped [`Runtime`], and the legacy package-level facade.
//!
//! Go's `*Runtime` nil-guards (`mustExist`, nil `Scheduler` panics) are
//! enforced by Rust's type system instead: a [`Runtime`] always exists
//! once constructed, and a scheduler is always bound.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime};

use crate::tea::{msg, tick as tea_tick, Cmd, Msg};

/// `TickMsg`: broadcast to all animated components on each animation
/// frame. Components handle it to update their animation state.
#[derive(Debug, Clone, Default)]
pub struct TickMsg {
    /// `TickMsg.Frame`: retained for compatibility with components that
    /// have not yet adopted elapsed-time animation. Program runtimes use
    /// their accepted tick count; legacy standalone ticks use the
    /// compatibility coordinator count.
    pub frame: usize,

    pub(crate) identity: Option<Arc<RuntimeIdentity>>,
    /// Identifies the current tick chain so stale or parallel chains are
    /// rejected.
    pub(crate) generation: u64,

    /// The timestamp the scheduler supplies when this timer fires.
    pub(crate) delivered_at: Option<SystemTime>,
    /// When the animation runtime created this tick's timer. It is the
    /// first tick's elapsed-time baseline; later ticks use
    /// `last_delivered_at`.
    pub(crate) timer_started_at: Option<SystemTime>,
    pub(crate) dirty: Option<Arc<AtomicBool>>,
    pub(crate) elapsed_before_tick: Duration,
    pub(crate) elapsed_after_tick: Duration,
}

impl TickMsg {
    /// `TickMsg.MarkDirty`: records that this accepted tick changed
    /// visible output. TickMsg copies share the marker, so root can decide
    /// after complete fanout whether a new view must be composed.
    pub fn mark_dirty(&self) {
        if let Some(dirty) = &self.dirty {
            dirty.store(true, Ordering::Relaxed);
        }
    }

    /// `TickMsg.Dirty`: reports whether any visible component marked this
    /// accepted tick dirty. (Go `Dirty` → `is_dirty`: the field and method
    /// would otherwise share a name.)
    pub fn is_dirty(&self) -> bool {
        self.dirty
            .as_ref()
            .is_some_and(|dirty| dirty.load(Ordering::Relaxed))
    }

    /// `TickMsg.ElapsedBounds`: the animation clock immediately before and
    /// after this accepted tick.
    pub fn elapsed_bounds(&self) -> (Duration, Duration) {
        (self.elapsed_before_tick, self.elapsed_after_tick)
    }
}

/// `runtimeIdentity`: an opaque per-runtime token; ticks are matched to
/// their runtime by pointer identity.
#[derive(Debug)]
pub(crate) struct RuntimeIdentity(());

/// `Scheduler` provides the wall clock and delayed message delivery used
/// by a runtime. Embedders may supply a deterministic scheduler while
/// preserving the exact production tick lease and acceptance path.
///
/// `create_msg` is `Send + Sync` (not merely `FnOnce`) so deterministic
/// test schedulers can expose the same scheduled tick both as the `Cmd`
/// the runtime runs and as a re-runnable step (Go's `tea.Cmd` is a
/// re-callable func; Rust futures are single-shot).
pub trait Scheduler: Send + Sync + 'static {
    /// `Scheduler.Now`.
    fn now(&self) -> SystemTime;

    /// `Scheduler.Tick`: arranges for `create_msg` to produce the tick
    /// message after `delay`. The factory is boxed (`Arc<dyn Fn>`) so the
    /// trait stays dyn compatible; deterministic test schedulers re-run it
    /// from `step` (Go's `tea.Cmd` is a re-callable func).
    fn tick(&self, delay: Duration, create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>) -> Cmd;
}

/// `wallScheduler`: delegates to [`crate::tea::tick`]. Go stamps the
/// message with tea.Tick's delivery time; the Rust `tea::tick` stamps a
/// tokio `Instant` (no portable `Instant`→`SystemTime` conversion), so the
/// wall scheduler stamps `SystemTime::now()` at delivery instead.
struct WallScheduler;

impl Scheduler for WallScheduler {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn tick(&self, delay: Duration, create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>) -> Cmd {
        tea_tick(delay, move |_| create_msg(SystemTime::now()))
    }
}

pub(crate) struct Inner {
    pub(crate) identity: Arc<RuntimeIdentity>,
    pub(crate) elapsed: Duration,
    pub(crate) active: i32,
    pub(crate) paused: bool,
    pub(crate) generation: u64,

    pub(crate) tick_scheduled: bool,
    pub(crate) last_delivered_at: Option<SystemTime>,
    pub(crate) accepted_ticks: u64,
}

/// `Runtime`: an isolated program-scoped animation runtime. Go shares it
/// through `*Runtime`; Rust shares it through [`Arc`].
pub struct Runtime {
    pub(crate) inner: Mutex<Inner>,
    scheduler: Arc<dyn Scheduler>,
}

impl Runtime {
    /// `NewRuntime`: creates an isolated program-scoped animation runtime.
    pub fn new() -> Arc<Runtime> {
        Runtime::with_scheduler(Arc::new(WallScheduler))
    }

    /// `NewRuntimeWithScheduler`: creates a runtime using the supplied
    /// production scheduling boundary. Tick creation, leases, and
    /// acceptance remain owned by Runtime; only time acquisition and
    /// delayed delivery are delegated.
    pub fn with_scheduler(scheduler: Arc<dyn Scheduler>) -> Arc<Runtime> {
        Arc::new(Runtime {
            inner: Mutex::new(Inner {
                identity: Arc::new(RuntimeIdentity(())),
                elapsed: Duration::ZERO,
                active: 0,
                paused: false,
                generation: 0,
                tick_scheduled: false,
                last_delivered_at: None,
                accepted_ticks: 0,
            }),
            scheduler,
        })
    }

    /// `NewSnapshotRuntime`: renders at a fixed elapsed time and is used
    /// by the lean TUI for its current frame.
    pub fn new_snapshot_runtime(elapsed: Duration) -> Arc<Runtime> {
        let r = Runtime::new();
        r.lock().elapsed = elapsed;
        r
    }

    /// `Runtime.Subscribe`: creates an inactive subscription owned by
    /// this animation runtime.
    pub fn subscribe(ar: &Arc<Runtime>) -> crate::animation::Subscription {
        crate::animation::Subscription::new(Arc::clone(ar))
    }

    /// `Runtime.Transition`: creates an idle transition owned by this
    /// animation runtime.
    pub fn transition(ar: &Arc<Runtime>) -> crate::animation::Transition {
        crate::animation::Transition::new(Arc::clone(ar))
    }

    /// `Runtime.Register`: increments this animation runtime's active
    /// animation count.
    pub fn register(&self) {
        self.lock().active += 1;
    }

    /// `Runtime.Unregister`: decrements this animation runtime's active
    /// animation count.
    pub fn unregister(&self) {
        let mut inner = self.lock();
        if inner.active > 0 {
            inner.active -= 1;
        }
        if inner.active == 0 {
            abandon_lease(&mut inner);
            inner.last_delivered_at = None;
        }
    }

    /// `Runtime.HasActive`: reports whether this animation runtime has
    /// active animations.
    pub fn has_active(&self) -> bool {
        self.active_count() > 0
    }

    /// `Runtime.ActiveCount`: returns this animation runtime's active
    /// animation count.
    pub fn active_count(&self) -> i32 {
        self.lock().active
    }

    /// `Runtime.Continue` (`continue_`): schedules the next tick when
    /// animations remain active. The root calls it exactly once after
    /// fanout of an accepted TickMsg.
    pub fn continue_(&self) -> Cmd {
        let mut inner = self.lock();
        if inner.active == 0 {
            abandon_lease(&mut inner);
            inner.last_delivered_at = None;
            return Cmd::none();
        }
        self.tick_locked(&mut inner)
    }

    /// `Runtime.Accept`: consumes this animation runtime's current tick
    /// lease and advances its clock. Returns the tick (with frame, dirty
    /// marker and elapsed bounds stamped) and whether it was accepted.
    pub fn accept(&self, msg: TickMsg) -> (TickMsg, bool) {
        let mut inner = self.lock();
        let current = msg
            .identity
            .as_ref()
            .is_some_and(|id| Arc::ptr_eq(id, &inner.identity))
            && msg.generation == inner.generation
            && inner.tick_scheduled;
        if !current {
            return (msg, false);
        }
        inner.accepted_ticks += 1;
        // Frame is the legacy representation of the monotonically
        // increasing tick count (Go: `int(r.acceptedTicks)`).
        let mut msg = msg;
        msg.frame = inner.accepted_ticks as usize;
        inner.tick_scheduled = false;
        let delivered = msg.delivered_at;
        let delta = match (delivered, inner.last_delivered_at) {
            (Some(delivered), Some(last)) => {
                delivered.duration_since(last).unwrap_or(Duration::ZERO)
            }
            // First tick of a chain: baseline is the timer creation time.
            (Some(delivered), None) => delivered
                .duration_since(msg.timer_started_at.unwrap_or(delivered))
                .unwrap_or(Duration::ZERO),
            (None, _) => Duration::ZERO,
        };
        // Go: `if delta <= 0 { delta = TickRate }` — a zero (or backward)
        // delta still advances the clock one tick.
        let delta = if delta.is_zero() {
            super::TICK_RATE
        } else {
            delta
        };
        inner.last_delivered_at = delivered;
        msg.elapsed_before_tick = inner.elapsed;
        inner.elapsed += delta;
        msg.elapsed_after_tick = inner.elapsed;
        msg.dirty = Some(Arc::new(AtomicBool::new(false)));
        (msg, true)
    }

    /// `Runtime.Now`: returns elapsed time accepted by this animation
    /// runtime.
    pub fn now(&self) -> Duration {
        self.lock().elapsed
    }

    /// `Runtime.Pause`: freezes the animation clock and invalidates
    /// queued ticks without releasing subscriptions. New animations can
    /// register but cannot schedule work.
    pub fn pause(&self) {
        let mut inner = self.lock();
        inner.paused = true;
        abandon_lease(&mut inner);
        inner.last_delivered_at = None;
    }

    /// `Runtime.Resume`: restarts at most one tick chain, excluding time
    /// spent paused.
    pub fn resume(&self) -> Cmd {
        let mut inner = self.lock();
        if !inner.paused {
            return Cmd::none();
        }
        inner.paused = false;
        if inner.active == 0 {
            return Cmd::none();
        }
        self.tick_locked(&mut inner)
    }

    /// `Runtime.EnsureRunning`: replaces a potentially lost outstanding
    /// tick command.
    pub fn ensure_running(&self) -> Cmd {
        let mut inner = self.lock();
        if inner.active == 0 {
            abandon_lease(&mut inner);
            inner.last_delivered_at = None;
            return Cmd::none();
        }
        inner.generation += 1;
        inner.tick_scheduled = false;
        self.tick_locked(&mut inner)
    }

    /// `Runtime.Stop`: invalidates all queued ticks and releases every
    /// registration owned by this program. Program teardown calls it
    /// after component cleanup as a final ownership boundary; a late
    /// queued TickMsg can then never revive the chain.
    pub fn stop(&self) {
        let mut inner = self.lock();
        inner.active = 0;
        abandon_lease(&mut inner);
        inner.last_delivered_at = None;
    }

    /// `Runtime.start` (unexported in Go): activates one animation; the
    /// first registration also schedules the tick chain. Used by
    /// [`crate::animation::Subscription`] and
    /// [`crate::animation::Transition`].
    pub(crate) fn start(&self) -> Cmd {
        let mut inner = self.lock();
        let was_empty = inner.active == 0;
        inner.active += 1;
        if was_empty {
            self.tick_locked(&mut inner)
        } else {
            Cmd::none()
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    fn tick_locked(&self, inner: &mut Inner) -> Cmd {
        if inner.paused || inner.tick_scheduled {
            return Cmd::none();
        }
        inner.tick_scheduled = true;
        let identity = Arc::clone(&inner.identity);
        let generation = inner.generation;
        let timer_started_at = self.scheduler.now();
        self.scheduler.tick(
            super::TICK_RATE,
            Arc::new(move |delivered_at| {
                msg(TickMsg {
                    frame: 0,
                    identity: Some(Arc::clone(&identity)),
                    generation,
                    delivered_at: Some(delivered_at),
                    timer_started_at: Some(timer_started_at),
                    dirty: None,
                    elapsed_before_tick: Duration::ZERO,
                    elapsed_after_tick: Duration::ZERO,
                })
            }),
        )
    }

    // -- Legacy facade internals (coordinator.go "legacy" section). --

    fn legacy_continue(this: &Arc<Runtime>) -> Cmd {
        let mut inner = this.lock();
        if inner.active == 0 {
            abandon_lease(&mut inner);
            return Cmd::none();
        }
        legacy_tick_locked(this, &mut inner)
    }

    fn legacy_start(this: &Arc<Runtime>) -> Cmd {
        let mut inner = this.lock();
        let was_empty = inner.active == 0;
        inner.active += 1;
        if was_empty {
            legacy_tick_locked(this, &mut inner)
        } else {
            Cmd::none()
        }
    }

    fn legacy_is_current(this: &Arc<Runtime>, msg: &TickMsg) -> bool {
        let inner = this.lock();
        msg.identity
            .as_ref()
            .is_some_and(|id| Arc::ptr_eq(id, &inner.identity))
            && msg.generation == inner.generation
    }
}

/// `legacyTickLocked`: preserves the facade contract in which delivery
/// itself consumes the outstanding lease; legacy callers do not call
/// `Runtime.Accept`. The scheduled closure re-locks the runtime when it
/// fires (Go captures `r` and locks `r.mu` inside the callback).
fn legacy_tick_locked(this: &Arc<Runtime>, inner: &mut Inner) -> Cmd {
    if inner.tick_scheduled {
        return Cmd::none();
    }
    inner.tick_scheduled = true;
    let identity = Arc::clone(&inner.identity);
    let generation = inner.generation;
    let runtime = Arc::clone(this);
    this.scheduler.tick(
        super::TICK_RATE,
        Arc::new(move |_| {
            let mut inner = runtime.lock();
            let mut tick_msg = TickMsg {
                frame: 0,
                identity: Some(Arc::clone(&identity)),
                generation,
                delivered_at: None,
                timer_started_at: None,
                dirty: None,
                elapsed_before_tick: Duration::ZERO,
                elapsed_after_tick: Duration::ZERO,
            };
            if tick_msg
                .identity
                .as_ref()
                .is_some_and(|id| Arc::ptr_eq(id, &inner.identity))
                && generation == inner.generation
                && inner.tick_scheduled
            {
                inner.accepted_ticks += 1;
                // Frame is the legacy representation of the accepted tick count.
                tick_msg.frame = inner.accepted_ticks as usize;
                inner.tick_scheduled = false;
            }
            msg(tick_msg)
        }),
    )
}

fn abandon_lease(inner: &mut Inner) {
    if inner.tick_scheduled {
        inner.generation += 1;
        inner.tick_scheduled = false;
    }
}

/// `legacyRuntime`: retains the pre-animation-runtime package API for
/// incremental adoption. New programs should own an animation Runtime
/// and pass it to components explicitly.
fn legacy_slot() -> &'static Mutex<Arc<Runtime>> {
    static LEGACY: OnceLock<Mutex<Arc<Runtime>>> = OnceLock::new();
    LEGACY.get_or_init(|| Mutex::new(Runtime::new()))
}

fn legacy_runtime() -> Arc<Runtime> {
    Arc::clone(&legacy_slot().lock().unwrap())
}

/// Test-only counterpart of Go's `resetLegacyRuntime`: swaps the facade
/// runtime so each facade test starts from an isolated, deterministic
/// chain.
#[cfg(test)]
pub(crate) fn reset_legacy_runtime(runtime: Arc<Runtime>) {
    *legacy_slot().lock().unwrap() = runtime;
}

/// `animation.Register`.
pub fn register() {
    legacy_runtime().register();
}

/// `animation.Unregister`.
pub fn unregister() {
    legacy_runtime().unregister();
}

/// `animation.HasActive`.
pub fn has_active() -> bool {
    legacy_runtime().has_active()
}

/// `animation.StartTick`: preserves the facade contract in which
/// delivery itself consumes the outstanding lease.
pub fn start_tick() -> Cmd {
    Runtime::legacy_continue(&legacy_runtime())
}

/// `animation.StartTickIfFirst`.
pub fn start_tick_if_first() -> Cmd {
    Runtime::legacy_start(&legacy_runtime())
}

/// `animation.IsCurrentGen`: reports whether msg belongs to the package
/// facade's current tick chain. It is a side-effect-free compatibility
/// check; facade tick delivery, not this predicate, consumes the
/// outstanding lease.
pub fn is_current_gen(msg: &TickMsg) -> bool {
    Runtime::legacy_is_current(&legacy_runtime(), msg)
}

/// `Coordinator` is retained as a compatibility facade for callers that
/// own an isolated coordinator. New code should use the animation
/// [`Runtime`].
#[derive(Default)]
pub struct Coordinator {
    ar: Option<Arc<Runtime>>,
}

impl Coordinator {
    fn bound_runtime(&mut self) -> Arc<Runtime> {
        if self.ar.is_none() {
            self.ar = Some(Runtime::new());
        }
        Arc::clone(self.ar.as_ref().unwrap())
    }

    pub fn register(&mut self) {
        self.bound_runtime().register();
    }
    pub fn unregister(&mut self) {
        self.bound_runtime().unregister();
    }
    pub fn has_active(&mut self) -> bool {
        self.bound_runtime().has_active()
    }
    /// `Coordinator.StartTick`.
    pub fn start_tick(&mut self) -> Cmd {
        let ar = self.bound_runtime();
        Runtime::legacy_continue(&ar)
    }
    /// `Coordinator.StartTickIfFirst`.
    pub fn start_tick_if_first(&mut self) -> Cmd {
        let ar = self.bound_runtime();
        Runtime::legacy_start(&ar)
    }
}

/// `TickRate` is the shared interval between animation ticks
/// (`time.Second / 14` ≈ 71.4 ms; 14 Hz sampling per doc.go).
pub const TICK_RATE: Duration = Duration::from_nanos(1_000_000_000 / 14);