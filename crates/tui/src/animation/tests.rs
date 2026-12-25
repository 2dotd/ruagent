//! Ports of docker-agent `pkg/tui/animation` tests:
//! `coordinator_test.go` (13), `pause_test.go` (4),
//! `transition_test.go` (15), `hover_test.go` (4) and
//! `architecture_test.go` (1) — 37 tests total.
//!
//! Go's `synctest` virtual clock maps to one of three deterministic
//! schedulers here:
//!
//! - [`animationtest::Clock`] (port of `animationtest.NewClock`) for the
//!   hover and transition lifecycle tests;
//! - `ManualScheduler` (port of `manualScheduler`, transition_test.go):
//!   stamps delivery with the scheduler's current `now`, ignoring the
//!   delay;
//! - `PauseScheduler` (port of `pauseScheduler`, pause_test.go): stamps
//!   delivery with `now + delay`.
//!
//! Wall-clock runtime tests use `#[tokio::test(start_paused = true)]` so
//! `tea::tick` sleeps complete instantly (the `synctest` equivalent).

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::coordinator::reset_legacy_runtime;
use super::*;
use crate::tea::{Cmd, Msg};

/// Go's `time.Unix(1, 0)` test epoch.
fn start() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1)
}

/// `n * TickRate` (Go multiplies `time.Duration` as an integer).
fn ticks(n: u64) -> Duration {
    Duration::from_nanos(n * TICK_RATE.as_nanos() as u64)
}

/// Go's `runTick` downcast half: extract the [`TickMsg`] from a message.
fn tick_of(m: Msg) -> TickMsg {
    *m.downcast::<TickMsg>().expect("expected an animation TickMsg")
}

/// Go's `runTick(t, cmd)`: run the command and downcast its message.
async fn run_tick(cmd: Cmd) -> TickMsg {
    let m = cmd.run().await.expect("command produced a message");
    tick_of(m)
}

/// Advance a test clock by `millis - TickRate`, mirroring Go's
/// `clock.Advance(50*time.Millisecond - TickRate)`. `Duration` cannot go
/// negative, so the gap goes through `advance_nanos`.
fn advance_to_before_tick(clock: &animationtest::Clock, millis: u64) {
    clock.advance_nanos(
        Duration::from_millis(millis).as_nanos() as i128 - TICK_RATE.as_nanos() as i128,
    );
}

fn hover_keys(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|key| (*key).to_string()).collect()
}

/// Serialize the legacy-facade tests: they share the package-level
/// runtime singleton, which Go resets per test via `resetLegacyRuntime`.
/// The async-aware tokio mutex may be held across await points, which
/// `clippy::await_holding_lock` forbids for `std::sync` guards.
static LEGACY_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `manualScheduler` (transition_test.go): `Now` returns the current
/// `now`; `Tick` ignores the delay and stamps delivery with `now` read
/// at run time.
struct ManualScheduler {
    now: Arc<Mutex<SystemTime>>,
}

impl ManualScheduler {
    fn new() -> Self {
        ManualScheduler {
            now: Arc::new(Mutex::new(start())),
        }
    }

    fn advance(&self, d: Duration) {
        *self.now.lock().unwrap() += d;
    }
}

impl Scheduler for ManualScheduler {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn tick(
        &self,
        _delay: Duration,
        create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>,
    ) -> Cmd {
        let now = Arc::clone(&self.now);
        Cmd::from_fn(move || Some(create_msg(*now.lock().unwrap())))
    }
}

/// `pauseScheduler` (pause_test.go): stamps delivery with `now + delay`
/// read at run time.
struct PauseScheduler {
    now: Arc<Mutex<SystemTime>>,
}

impl PauseScheduler {
    fn new() -> Self {
        PauseScheduler {
            now: Arc::new(Mutex::new(start())),
        }
    }

    fn advance(&self, d: Duration) {
        *self.now.lock().unwrap() += d;
    }
}

impl Scheduler for PauseScheduler {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn tick(
        &self,
        delay: Duration,
        create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>,
    ) -> Cmd {
        let now = Arc::clone(&self.now);
        Cmd::from_fn(move || Some(create_msg(*now.lock().unwrap() + delay)))
    }
}

// -- coordinator_test.go ---------------------------------------------------

/// `TestLegacyFacadeContinuesOnDeliveredTickWithoutAccept`.
#[tokio::test(start_paused = true)]
async fn legacy_facade_continues_on_delivered_tick_without_accept() {
    let _guard = LEGACY_TEST_LOCK.lock().await;
    reset_legacy_runtime(Runtime::new());

    let first = start_tick_if_first();
    assert!(!first.is_none());
    assert!(has_active());

    let first_tick = run_tick(first).await;
    assert_eq!(1, first_tick.frame);
    assert!(is_current_gen(&first_tick));

    let second = start_tick();
    assert!(
        !second.is_none(),
        "legacy delivery must release the lease without Runtime.Accept"
    );
    let second_tick = run_tick(second).await;
    assert_eq!(2, second_tick.frame);
    assert!(is_current_gen(&second_tick));

    unregister();
    assert!(!has_active());
    assert!(start_tick().is_none());
}

/// `TestLegacyIsCurrentGenIsPureAndRejectsStaleTicks`.
#[tokio::test(start_paused = true)]
async fn legacy_is_current_gen_is_pure_and_rejects_stale_ticks() {
    let _guard = LEGACY_TEST_LOCK.lock().await;
    reset_legacy_runtime(Runtime::new());

    let first = start_tick_if_first();
    assert!(!first.is_none());
    let first_tick = run_tick(first).await;
    assert!(is_current_gen(&first_tick));
    assert!(
        is_current_gen(&first_tick),
        "generation checks are side-effect-free"
    );

    let second = start_tick();
    assert!(
        !second.is_none(),
        "generation checks must not interfere with re-arming"
    );
    unregister();
    let stale = run_tick(second).await;
    assert!(!is_current_gen(&stale), "stopped chain is stale");
}

/// `TestAcceptedTickCopiesShareDirtyMarker`.
#[tokio::test(start_paused = true)]
async fn accepted_tick_copies_share_dirty_marker() {
    let ar = Runtime::new();
    let mut sub = Runtime::subscribe(&ar);
    let tick = run_tick(sub.start()).await;
    let (accepted, ok) = ar.accept(tick);
    assert!(ok);
    let accepted_copy = accepted.clone();
    assert!(!accepted.is_dirty());
    accepted_copy.mark_dirty();
    assert!(accepted.is_dirty());
    let (elapsed_before_tick, elapsed_after_tick) = accepted.elapsed_bounds();
    assert!(elapsed_before_tick < elapsed_after_tick);
    sub.stop();
}

/// `TestRejectedTickCannotBecomeDirty`.
#[tokio::test(start_paused = true)]
async fn rejected_tick_cannot_become_dirty() {
    let first = Runtime::new();
    let second = Runtime::new();
    let mut sub = Runtime::subscribe(&first);
    let tick = run_tick(sub.start()).await;
    let (rejected, ok) = second.accept(tick);
    assert!(!ok);
    rejected.mark_dirty();
    assert!(!rejected.is_dirty());
    sub.stop();
}

/// `TestRuntimeIsolationAndOwnerToken`.
#[tokio::test(start_paused = true)]
async fn runtime_isolation_and_owner_token() {
    let first = Runtime::new();
    let second = Runtime::new();
    let mut first_sub = Runtime::subscribe(&first);
    let mut second_sub = Runtime::subscribe(&second);
    let first_cmd = first_sub.start();
    let second_cmd = second_sub.start();
    assert!(!first_cmd.is_none());
    assert!(!second_cmd.is_none());

    let first_tick = run_tick(first_cmd).await;
    let second_tick = run_tick(second_cmd).await;
    let (_, ok) = second.accept(first_tick.clone());
    assert!(!ok, "runtime identity rejects another runtime's tick");
    assert_eq!(Duration::ZERO, second.now());
    let (_, ok) = first.accept(first_tick);
    assert!(ok);
    assert!(first.now() > Duration::ZERO);
    assert_eq!(Duration::ZERO, second.now());
    let (_, ok) = second.accept(second_tick);
    assert!(ok);
}

/// `TestRuntimeStopDoesNotAffectAnotherRuntime`.
#[tokio::test(start_paused = true)]
async fn runtime_stop_does_not_affect_another_runtime() {
    let first = Runtime::new();
    let second = Runtime::new();
    let mut first_sub = Runtime::subscribe(&first);
    let mut second_sub = Runtime::subscribe(&second);
    let first_cmd = first_sub.start();
    let second_cmd = second_sub.start();
    first_sub.stop();
    assert!(!first.has_active());
    assert!(second.has_active());
    assert!(first.continue_().is_none());
    let second_tick = run_tick(second_cmd).await;
    let (_, ok) = second.accept(second_tick);
    assert!(ok);
    assert!(!second.continue_().is_none());
    second_sub.stop();
    drop(first_cmd);
}

/// `TestRuntimeAcceptOnlyOnce`.
#[tokio::test(start_paused = true)]
async fn runtime_accept_only_once() {
    let ar = Runtime::new();
    let mut sub = Runtime::subscribe(&ar);
    let tick = run_tick(sub.start()).await;
    let (_, ok) = ar.accept(tick.clone());
    assert!(ok);
    let elapsed = ar.now();
    let (_, ok) = ar.accept(tick);
    assert!(!ok);
    assert_eq!(elapsed, ar.now());
    sub.stop();
}

/// `TestRuntimeTransitionUsesOwnedClock`.
#[test]
fn runtime_transition_uses_owned_clock() {
    let (clock, ar) = animationtest::new_clock(start());
    let mut tr = Runtime::transition(&ar);
    let _cmd = tr.start(TICK_RATE, Some(linear));
    let tick = tick_of(clock.step());
    let (_, ok) = ar.accept(tick);
    assert!(ok);
    tr.tick();
    assert!(!tr.running());
    assert_eq!(0, ar.active_count());
}

/// `TestTickOwnerIsImmutableAcrossRecovery`.
#[tokio::test(start_paused = true)]
async fn tick_owner_is_immutable_across_recovery() {
    let ar = Runtime::new();
    let mut sub = Runtime::subscribe(&ar);
    let stale_cmd = sub.start();
    let fresh_cmd = ar.ensure_running();
    let stale = run_tick(stale_cmd).await;
    let fresh = run_tick(fresh_cmd).await;
    let (_, ok) = ar.accept(stale);
    assert!(!ok);
    let (_, ok) = ar.accept(fresh);
    assert!(ok);
    sub.stop();
}

/// `TestRuntimeStopInvalidatesQueuedTickAndQuiesces`.
#[tokio::test(start_paused = true)]
async fn runtime_stop_invalidates_queued_tick_and_quiesces() {
    let ar = Runtime::new();
    let mut sub = Runtime::subscribe(&ar);
    let queued = sub.start();
    assert!(!queued.is_none());

    ar.stop();
    assert_eq!(0, ar.active_count());
    assert!(
        ar.continue_().is_none(),
        "stopped animation runtime schedules no successor"
    );

    let queued_tick = run_tick(queued).await;
    let (_, accepted) = ar.accept(queued_tick);
    assert!(!accepted, "queued generation is stale after teardown");
    assert_eq!(
        Duration::ZERO,
        ar.now(),
        "rejected queued tick does not advance the clock"
    );
}

/// `TestExactlyOneContinuationPerAcceptedTick`.
#[tokio::test(start_paused = true)]
async fn exactly_one_continuation_per_accepted_tick() {
    let ar = Runtime::new();
    let mut sub = Runtime::subscribe(&ar);
    let first = sub.start();
    let first_tick = run_tick(first).await;
    let (_, accepted) = ar.accept(first_tick);
    assert!(accepted);

    let successor = ar.continue_();
    assert!(!successor.is_none());
    assert!(
        ar.continue_().is_none(),
        "a live lease deduplicates parallel continuations"
    );
    sub.stop();
    let successor_tick = run_tick(successor).await;
    let (_, accepted) = ar.accept(successor_tick);
    assert!(!accepted, "last unregister invalidates queued successor");
    assert!(ar.continue_().is_none());
}

/// `TestTabBusySpinnerIsOneCellBraille`.
#[test]
fn tab_busy_spinner_is_one_cell_braille() {
    for frame in TAB_BUSY.frames() {
        let runes: Vec<char> = frame.chars().collect();
        assert_eq!(1, runes.len());
        assert!(runes[0] >= '\u{2800}');
        assert!(runes[0] <= '\u{28ff}');
    }
}

/// `TestRuntimeNowAdvancesByDeliveredTime`.
#[test]
fn runtime_now_advances_by_delivered_time() {
    let ar = Runtime::new();
    ar.register();
    let base = SystemTime::now();
    let identity = {
        let mut inner = ar.inner.lock().unwrap();
        inner.tick_scheduled = true;
        inner.generation = 2;
        inner.last_delivered_at = Some(base);
        Arc::clone(&inner.identity)
    };
    let tick = TickMsg {
        frame: 0,
        identity: Some(identity),
        generation: 2,
        delivered_at: Some(base + Duration::from_millis(125)),
        timer_started_at: None,
        dirty: None,
        elapsed_before_tick: Duration::ZERO,
        elapsed_after_tick: Duration::ZERO,
    };
    let (_, ok) = ar.accept(tick);
    assert!(ok);
    assert_eq!(Duration::from_millis(125), ar.now());
    ar.unregister();
}

// -- pause_test.go ----------------------------------------------------------

/// `TestRuntimePausePreservesSubscriptionsAndRejectsQueuedTicks`.
#[tokio::test]
async fn runtime_pause_preserves_subscriptions_and_rejects_queued_ticks() {
    let clock = Arc::new(PauseScheduler::new());
    let ar = Runtime::with_scheduler(Arc::clone(&clock) as Arc<dyn Scheduler>);
    let mut sub = Runtime::subscribe(&ar);
    let queued = sub.start();
    ar.pause();
    ar.pause();
    assert_eq!(1, ar.active_count());
    let queued_tick = run_tick(queued).await;
    let (_, ok) = ar.accept(queued_tick);
    assert!(!ok);
    assert_eq!(Duration::ZERO, ar.now());
    assert!(ar.continue_().is_none());
    assert!(ar.ensure_running().is_none());

    let mut next = Runtime::subscribe(&ar);
    assert!(next.start().is_none(), "new work cannot schedule while paused");
    assert_eq!(2, ar.active_count());
    assert!(!ar.resume().is_none());
    assert!(ar.resume().is_none(), "duplicate focus events cannot fork the chain");
    assert!(
        ar.continue_().is_none(),
        "resume owns the only outstanding tick"
    );
    sub.stop();
    next.stop();
}

/// `TestRuntimePauseWhileIdlePreventsNewTickChains`.
#[test]
fn runtime_pause_while_idle_prevents_new_tick_chains() {
    let ar = Runtime::new();
    ar.pause();
    let mut sub = Runtime::subscribe(&ar);
    assert!(sub.start().is_none());
    sub.stop();
    assert!(
        sub.start().is_none(),
        "zero-to-one registration must also respect pause"
    );
    sub.stop();
    assert!(
        ar.resume().is_none(),
        "completed hidden work needs no tick on focus"
    );
    assert!(!sub.start().is_none(), "visible new work starts normally");
    sub.stop();
}

/// `TestRuntimeResumeExcludesHiddenTime`.
#[tokio::test]
async fn runtime_resume_excludes_hidden_time() {
    let clock = Arc::new(PauseScheduler::new());
    let ar = Runtime::with_scheduler(Arc::clone(&clock) as Arc<dyn Scheduler>);
    let mut sub = Runtime::subscribe(&ar);
    let first = run_tick(sub.start()).await;
    let (_, ok) = ar.accept(first);
    assert!(ok);
    assert_eq!(TICK_RATE, ar.now());
    let stale = ar.continue_();
    ar.pause();
    clock.advance(Duration::from_secs(3600));
    let resumed = ar.resume();
    let stale_tick = run_tick(stale).await;
    let (_, ok) = ar.accept(stale_tick);
    assert!(!ok, "a pre-blur tick must remain stale after resume");
    let resumed_tick = run_tick(resumed).await;
    let (_, ok) = ar.accept(resumed_tick);
    assert!(ok);
    assert_eq!(
        ticks(2),
        ar.now(),
        "fades must not jump by the time spent hidden"
    );
    sub.stop();
}

/// `TestRuntimeRestartExcludesIdleTimeAfterLastSubscriberCancels`.
#[tokio::test]
async fn runtime_restart_excludes_idle_time_after_last_subscriber_cancels() {
    let clock = Arc::new(PauseScheduler::new());
    let ar = Runtime::with_scheduler(Arc::clone(&clock) as Arc<dyn Scheduler>);
    let mut sub = Runtime::subscribe(&ar);
    let mut other = Runtime::subscribe(&ar);
    let first = run_tick(sub.start()).await;
    let (_, ok) = ar.accept(first);
    assert!(ok);
    assert!(other.start().is_none());
    clock.advance(ticks(2));
    let queued = ar.continue_();
    sub.stop();
    let queued_tick = run_tick(queued).await;
    let (_, ok) = ar.accept(queued_tick);
    assert!(ok, "the remaining subscription keeps its lease");
    assert_eq!(
        ticks(3),
        ar.now(),
        "cancelling one subscriber preserves timing"
    );
    let stale = ar.continue_();
    other.stop();
    clock.advance(Duration::from_secs(3600));
    let restarted = sub.start();
    let stale_tick = run_tick(stale).await;
    let (_, ok) = ar.accept(stale_tick);
    assert!(!ok, "last cancellation invalidates its queued tick");
    let restarted_tick = run_tick(restarted).await;
    let (_, ok) = ar.accept(restarted_tick);
    assert!(ok);
    assert_eq!(
        ticks(4),
        ar.now(),
        "new animations start without counting idle time"
    );
    sub.stop();
}

// -- transition_test.go -----------------------------------------------------

fn transition_clock() -> (Arc<animationtest::Clock>, Arc<Runtime>, Transition) {
    let (clock, ar) = animationtest::new_clock(start());
    let tr = Runtime::transition(&ar);
    (clock, ar, tr)
}

/// Go's `tickTransition`: deliver the next tick, accept it, sample the
/// transition, then re-arm via `Runtime.Continue`.
fn tick_transition(clock: &animationtest::Clock, ar: &Arc<Runtime>, tr: &mut Transition) {
    let tick = tick_of(clock.step());
    let (_, ok) = ar.accept(tick);
    assert!(ok, "tick accepted");
    tr.tick();
    let _cmd = ar.continue_();
}

/// `TestTransition_BasicLifecycle`.
#[test]
fn transition_basic_lifecycle() {
    let (clock, ar, mut tr) = transition_clock();
    assert!(!tr.running());
    assert!(tr.value().abs() < 1e-9);

    let _cmd = tr.start(ticks(10), Some(linear));
    assert!(tr.running());
    assert_eq!(1, ar.active_count());

    for _ in 0..10 {
        tick_transition(&clock, &ar, &mut tr);
    }

    assert!(!tr.running(), "should stop after all ticks");
    assert!((tr.value() - 1.0).abs() < 1e-9);
    assert_eq!(0, ar.active_count(), "should unregister on completion");
}

/// `TestTransition_Cancel`.
#[test]
fn transition_cancel() {
    let (clock, ar, mut tr) = transition_clock();
    let _cmd = tr.start(ticks(20), Some(linear));
    assert!(tr.running());

    for _ in 0..5 {
        tick_transition(&clock, &ar, &mut tr);
    }
    tr.cancel();

    assert!(!tr.running());
    assert_eq!(0, ar.active_count());
}

/// `TestTransition_CancelWhenNotRunning`.
#[test]
fn transition_cancel_when_not_running() {
    let (_clock, ar, mut tr) = transition_clock();
    tr.cancel();
    assert_eq!(0, ar.active_count());
}

/// `TestTransition_Restart`.
#[test]
fn transition_restart() {
    let (clock, ar, mut tr) = transition_clock();
    let _cmd = tr.start(ticks(10), Some(linear));
    for _ in 0..5 {
        tick_transition(&clock, &ar, &mut tr);
    }

    // Restart while running; this should not double-register.
    let restart_cmd = tr.start(ticks(10), Some(linear));
    assert!(restart_cmd.is_none());
    assert!(tr.running());
    assert_eq!(1, ar.active_count());
    assert!(tr.value().abs() < 1e-9, "should reset to 0");
}

/// `TestTransition_Lerp`.
#[test]
fn transition_lerp() {
    let (clock, ar, mut tr) = transition_clock();
    let _cmd = tr.start(ticks(4), Some(linear));

    assert_eq!(0, tr.lerp(0, 100));

    tick_transition(&clock, &ar, &mut tr);
    assert_eq!(25, tr.lerp(0, 100));

    tick_transition(&clock, &ar, &mut tr);
    assert_eq!(50, tr.lerp(0, 100));

    tick_transition(&clock, &ar, &mut tr);
    assert_eq!(75, tr.lerp(0, 100));

    tick_transition(&clock, &ar, &mut tr);
    assert_eq!(100, tr.lerp(0, 100));
}

/// `TestTransition_LerpReverse`.
#[test]
fn transition_lerp_reverse() {
    let (clock, ar, mut tr) = transition_clock();
    let _cmd = tr.start(ticks(2), Some(linear));

    assert_eq!(200, tr.lerp(200, 0));

    tick_transition(&clock, &ar, &mut tr);
    assert_eq!(100, tr.lerp(200, 0));

    tick_transition(&clock, &ar, &mut tr);
    assert_eq!(0, tr.lerp(200, 0));
}

/// `TestEaseOutCubic_BoundsAndMonotonicity`.
#[test]
fn ease_out_cubic_bounds_and_monotonicity() {
    assert!(ease_out_cubic(0.0).abs() < 1e-9);
    assert!((ease_out_cubic(1.0) - 1.0).abs() < 1e-9);

    let mut prev = 0.0;
    for i in 1..=100 {
        let v = ease_out_cubic(i as f64 / 100.0);
        assert!(v >= prev, "must be monotonically increasing");
        prev = v;
    }
}

/// `TestEaseOutCubic_FastStartSlowEnd`.
#[test]
fn ease_out_cubic_fast_start_slow_end() {
    let first_half = ease_out_cubic(0.5);
    // Ease-out covers more than half the distance in the first half of time.
    assert!(first_half > 0.5, "ease-out should cover >50% in the first half");
}

/// `TestEaseOutQuint_BoundsAndMonotonicity`.
#[test]
fn ease_out_quint_bounds_and_monotonicity() {
    assert!(ease_out_quint(0.0).abs() < 1e-9);
    assert!((ease_out_quint(1.0) - 1.0).abs() < 1e-9);

    let mut prev = 0.0;
    for i in 1..=100 {
        let v = ease_out_quint(i as f64 / 100.0);
        assert!(v >= prev);
        prev = v;
    }
}

/// `TestEaseInOutCubic_BoundsAndSymmetry`.
#[test]
fn ease_in_out_cubic_bounds_and_symmetry() {
    assert!(ease_in_out_cubic(0.0).abs() < 1e-9);
    assert!((ease_in_out_cubic(0.5) - 0.5).abs() < 1e-9);
    assert!((ease_in_out_cubic(1.0) - 1.0).abs() < 1e-9);
}

/// `TestTransition_EaseOutCubic_Integration`.
#[test]
fn transition_ease_out_cubic_integration() {
    let (clock, ar, mut tr) = transition_clock();
    let _cmd = tr.start(ticks(10), Some(ease_out_cubic));

    // Values should increase monotonically and ease out.
    let mut prev = 0.0;
    for _ in 0..10 {
        tick_transition(&clock, &ar, &mut tr);
        let v = tr.value();
        assert!(v >= prev);
        prev = v;
    }
    assert!((prev - 1.0).abs() < 1e-9);
}

/// `TestTransition_TickWhenNotRunning`.
#[test]
fn transition_tick_when_not_running() {
    let (_clock, ar, mut tr) = transition_clock();
    tr.tick();
    assert_eq!(0, ar.active_count());
}

/// `TestTransition_ZeroTicks`.
#[test]
fn transition_zero_ticks() {
    let (clock, ar, mut tr) = transition_clock();
    let _cmd = tr.start(Duration::ZERO, Some(linear));
    assert!(tr.running());

    tick_transition(&clock, &ar, &mut tr);
    assert!(!tr.running());
    assert!((tr.value() - 1.0).abs() < 1e-9);
}

/// Go's `advance` closure (transition_test.go): move the manual clock,
/// run the scheduled command, accept its tick, sample the transition and
/// re-arm. `Cmd` is single-shot in Rust (Go's `tea.Cmd` is re-callable),
/// so the helper consumes the command and returns the successor.
async fn advance_manual(
    clock: &ManualScheduler,
    ar: &Arc<Runtime>,
    tr: &mut Transition,
    cmd: Cmd,
    gap: Duration,
) -> Cmd {
    clock.advance(gap);
    let m = cmd.run().await.expect("scheduled tick produced a message");
    let (_, ok) = ar.accept(tick_of(m));
    assert!(ok, "tick accepted");
    tr.tick();
    ar.continue_()
}

/// `TestTransitionAndSpinnerSampleElapsedTime`.
#[tokio::test]
async fn transition_and_spinner_sample_elapsed_time() {
    let sample_sets = vec![
        vec![Duration::from_millis(80), Duration::from_millis(170)],
        vec![Duration::from_millis(250)],
    ];
    for samples in sample_sets {
        let clock = Arc::new(ManualScheduler::new());
        let ar = Runtime::with_scheduler(Arc::clone(&clock) as Arc<dyn Scheduler>);
        let mut tr = Runtime::transition(&ar);
        let mut cmd = tr.start(Duration::from_millis(500), Some(ease_out_cubic));
        for gap in samples {
            cmd = advance_manual(&clock, &ar, &mut tr, cmd, gap).await;
        }
        assert_eq!(88, tr.lerp(0, 100));
        assert_eq!(2, CHAT.frame_index_at(ar.now()));

        ar.pause();
        clock.advance(Duration::from_secs(3600));
        assert_eq!(88, tr.lerp(0, 100));
        cmd = ar.resume();
        cmd = advance_manual(
            &clock,
            &ar,
            &mut tr,
            cmd,
            Duration::from_millis(50),
        )
        .await;
        assert_eq!(
            3,
            CHAT.frame_index_at(ar.now()),
            "hidden time must not advance the phase"
        );
        cmd = advance_manual(&clock, &ar, &mut tr, cmd, Duration::from_secs(3600)).await;
        assert_eq!(100, tr.lerp(0, 100), "a long stall clamps a completed transition");
        assert_eq!(
            3,
            CHAT.frame_index_at(ar.now()),
            "a long stall samples the elapsed phase directly"
        );
        assert!(cmd.is_none());
    }
}

/// `TestRuntimeExcludesIdleTimeBetweenSubscriptions`.
#[tokio::test]
async fn runtime_excludes_idle_time_between_subscriptions() {
    let clock = Arc::new(ManualScheduler::new());
    let ar = Runtime::with_scheduler(Arc::clone(&clock) as Arc<dyn Scheduler>);
    let mut sub = Runtime::subscribe(&ar);
    let cmd = sub.start();
    clock.advance(TICK_RATE);
    let (_, ok) = ar.accept(run_tick(cmd).await);
    assert!(ok);
    sub.stop();
    clock.advance(Duration::from_secs(3600));
    let cmd = sub.start();
    clock.advance(TICK_RATE);
    let (_, ok) = ar.accept(run_tick(cmd).await);
    assert!(ok);
    assert_eq!(ticks(2), ar.now());
}

// -- hover_test.go ----------------------------------------------------------

/// `TestHoverFadeLifecycle`.
#[test]
fn hover_fade_lifecycle() {
    let (clock, ar) = animationtest::new_clock(start());
    let mut h = HoverFade::new(
        Some(Arc::clone(&ar)),
        Duration::from_millis(100),
        Some(linear),
    );

    // Hover two targets simultaneously under a single shared subscription.
    assert!(!h.set(&hover_keys(&["a", "b"])).is_none());
    assert_eq!(1, ar.active_count());

    advance_to_before_tick(&clock, 50);
    let (_, ok) = ar.accept(tick_of(clock.step()));
    assert!(ok);
    assert!(h.tick());
    assert_eq!(1, ar.active_count());
    assert!((h.fraction(&"a".to_string()) - 0.5).abs() < 0.01);
    assert!((h.fraction(&"b".to_string()) - 0.5).abs() < 0.01);

    // Dropping "b" fades it back to 0 and prunes it once settled; the
    // subscription stops automatically when all fades finish.
    assert!(h.set(&hover_keys(&["a"])).is_none());
    assert_eq!(1, ar.active_count());
    let _ = ar.continue_();
    clock.advance(Duration::from_millis(100));
    let (_, ok) = ar.accept(tick_of(clock.step()));
    assert!(ok);
    assert!(h.tick());
    assert_eq!(0, ar.active_count());
    assert!((h.fraction(&"a".to_string()) - 1.0).abs() < 0.01);
    assert_eq!(0.0, h.fraction(&"b".to_string()));
    assert_eq!(1, h.len());
    assert!(!h.tick());

    // Clear resets remaining settled state.
    assert!(h.clear());
    assert_eq!(0, h.len());
    assert_eq!(0, ar.active_count());
}

/// `TestHoverFadeMultiKeySweepSingleSubscription`.
#[test]
fn hover_fade_multi_key_sweep_single_subscription() {
    let (clock, ar) = animationtest::new_clock(start());
    let mut h = HoverFade::new(
        Some(Arc::clone(&ar)),
        Duration::from_millis(100),
        Some(linear),
    );

    // Sweep a -> b -> c -> none without ever registering more than 1
    // subscription.
    assert!(!h.set(&hover_keys(&["a"])).is_none());
    assert_eq!(1, ar.active_count());

    advance_to_before_tick(&clock, 50);
    let (_, ok) = ar.accept(tick_of(clock.step()));
    assert!(ok);
    assert!(h.tick());
    assert!((h.fraction(&"a".to_string()) - 0.5).abs() < 0.01);

    assert!(h.set(&hover_keys(&["b"])).is_none());
    assert_eq!(1, ar.active_count());
    let _ = ar.continue_();
    advance_to_before_tick(&clock, 50);
    let (_, ok) = ar.accept(tick_of(clock.step()));
    assert!(ok);
    assert!(h.tick());
    // "a" started fading from 0.5 to 0 over 100ms, so after 50ms it is
    // at 0.25.
    assert!((h.fraction(&"a".to_string()) - 0.25).abs() < 0.01);
    assert!((h.fraction(&"b".to_string()) - 0.5).abs() < 0.01);

    assert!(h.set(&hover_keys(&["c"])).is_none());
    assert_eq!(1, ar.active_count());
    let _ = ar.continue_();
    clock.advance(Duration::from_millis(100));
    let (_, ok) = ar.accept(tick_of(clock.step()));
    assert!(ok);
    assert!(h.tick());
    assert_eq!(0, ar.active_count());
    assert_eq!(0.0, h.fraction(&"a".to_string()));
    assert_eq!(0.0, h.fraction(&"b".to_string()));
    assert!((h.fraction(&"c".to_string()) - 1.0).abs() < 0.01);
    assert_eq!(1, h.len());

    // Sweeping off restarts the shared subscription and prunes "c" when
    // done.
    assert!(!h.set(&hover_keys(&[])).is_none());
    assert_eq!(1, ar.active_count());
    clock.advance(Duration::from_millis(100));
    let (_, ok) = ar.accept(tick_of(clock.step()));
    assert!(ok);
    assert!(h.tick());
    assert_eq!(0, ar.active_count());
    assert_eq!(0, h.len());
}

/// `TestHoverFadeFramerateIndependent`.
#[test]
fn hover_fade_framerate_independent() {
    let elapsed = Duration::from_millis(60);

    let (clock_fast, ar_fast) = animationtest::new_clock(start());
    let mut fast = HoverFade::new(
        Some(Arc::clone(&ar_fast)),
        Duration::from_millis(120),
        Some(ease_out_cubic),
    );
    assert!(!fast.set(&hover_keys(&["pill"])).is_none());
    for _ in 0..3 {
        advance_to_before_tick(&clock_fast, 20);
        let (_, ok) = ar_fast.accept(tick_of(clock_fast.step()));
        assert!(ok);
        assert!(fast.tick());
        let _ = ar_fast.continue_();
    }

    let (clock_slow, ar_slow) = animationtest::new_clock(start());
    let mut slow = HoverFade::new(
        Some(Arc::clone(&ar_slow)),
        Duration::from_millis(120),
        Some(ease_out_cubic),
    );
    assert!(!slow.set(&hover_keys(&["pill"])).is_none());
    clock_slow.advance_nanos(elapsed.as_nanos() as i128 - TICK_RATE.as_nanos() as i128);
    let (_, ok) = ar_slow.accept(tick_of(clock_slow.step()));
    assert!(ok);
    assert!(slow.tick());

    let fast_fraction = fast.fraction(&"pill".to_string());
    let slow_fraction = slow.fraction(&"pill".to_string());
    assert!((fast_fraction - slow_fraction).abs() < 1e-9);
}

/// `TestHoverFadeNilRuntime`.
#[test]
fn hover_fade_nil_runtime() {
    let mut h = HoverFade::<String>::new(None, Duration::from_millis(100), Some(linear));
    assert!(h.set(&hover_keys(&["a"])).is_none());
    assert_eq!(0.0, h.fraction(&"a".to_string()));
    assert_eq!(0, h.len());
    assert!(!h.tick());
    assert!(!h.clear());
}

// -- architecture_test.go ---------------------------------------------------

/// `TestSingleGlobalTimingSourceArchitecture`: the animation package has
/// one global timing source — no alternate per-component timing APIs.
/// Go skips its own test file; this port skips `tests.rs` for the same
/// reason (the forbidden-symbol list lives in it).
#[test]
fn single_global_timing_source_architecture() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/animation");
    let forbidden = [
        "SubscribeEvery",
        "NewSubscriptionEvery",
        "startEvery",
        "registerEvery",
        "unregisterEvery",
        "ScheduledFor",
    ];
    let entries = std::fs::read_dir(&root).expect("read the animation package directory");
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        if path.file_name().and_then(|name| name.to_str()) == Some("tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("read package source");
        for symbol in forbidden {
            assert!(
                !text.contains(symbol),
                "{} contains forbidden alternate timing API {symbol:?}",
                path.display()
            );
        }
    }
    assert!(TICK_RATE > Duration::ZERO, "global TickRate must be positive");
}
