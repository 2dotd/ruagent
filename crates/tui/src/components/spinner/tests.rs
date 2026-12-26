//! Ports of `spinner_test.go` and `theme_refresh_test.go`.
//!
//! Go's benchmarks are skipped (ledger: no Rust counterpart harness in
//! this wave). The three theme tests mutate the global theme; Go runs
//! them sequentially (`t.Parallel` tests yield to them), so they share
//! a [`THEME_LOCK`] here.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::animation::{animationtest, Scheduler, TICK_RATE};
use crate::lipgloss::color;
use crate::tea::msg;

/// Serializes the tests that mutate the global theme (Go runs them
/// sequentially; `t.Parallel` tests yield to them). Async-aware lock:
/// the dots-cache test holds it across await points, and
/// `clippy::await_holding_lock` forbids `std` guards there (same
/// rationale as the service wave's legacy-facade lock).
static THEME_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `TestSpinnerCopyDoesNotLeakAnimationSubscription`.
#[test]
fn test_spinner_copy_does_not_leak_animation_subscription() {
    let ar = Runtime::new();
    let mut s1 = Spinner::new(Arc::clone(&ar), Mode::SpinnerOnly, Style::default());
    let cmd = s1.init();
    assert!(!cmd.is_none());
    assert!(ar.has_active());

    // Copy the spinner and stop via the copy; the shared subscription
    // still stops the runtime.
    let s2 = s1.clone();
    s2.stop();
    assert!(!ar.has_active());
}

/// `TestLightSweepSamplesElapsedPositionAndDwell`.
#[test]
fn test_light_sweep_samples_elapsed_position_and_dwell() {
    let mut s = Spinner::new(Runtime::new(), Mode::Both, Style::default());
    s.set_message("test".to_string());
    const RIGHT: isize = 7;
    let outbound = SPINNER_LIGHT_STEP_DURATION * 10;
    let reverse = outbound + SPINNER_LIGHT_PAUSE_DURATION;
    let cycle = reverse + SPINNER_LIGHT_STEP_DURATION * 12;
    let cases: [(Duration, isize); 9] = [
        (Duration::ZERO, -3),
        (
            SPINNER_LIGHT_STEP_DURATION + Duration::from_millis(17),
            -2,
        ),
        (outbound - Duration::from_nanos(1), RIGHT - 1),
        (outbound, RIGHT),
        (reverse - Duration::from_nanos(1), RIGHT),
        (reverse + SPINNER_LIGHT_STEP_DURATION, RIGHT - 1),
        (cycle - Duration::from_nanos(1), -4),
        (cycle, -3),
        (
            cycle * 1_000_000 + reverse + SPINNER_LIGHT_STEP_DURATION * 2,
            RIGHT - 2,
        ),
    ];
    for (elapsed, want) in cases {
        assert_eq!(want, s.light_position_at(elapsed), "elapsed {elapsed:?}");
    }
}

/// `TestUpdateTickReportsFrameBoundaryOnly`.
#[tokio::test]
async fn test_update_tick_reports_frame_boundary_only() {
    let (clock, ar) = animationtest::new_clock(UNIX_EPOCH + Duration::from_secs(1));
    let mut s = Spinner::new(Arc::clone(&ar), Mode::SpinnerOnly, Style::default());
    assert!(!s.init().is_none());

    // Advance within the first 100ms frame: no frame change, not dirty.
    clock.advance_nanos(
        Duration::from_millis(16).as_nanos() as i128 - TICK_RATE.as_nanos() as i128,
    );
    let delivered = *clock
        .step()
        .downcast::<TickMsg>()
        .expect("expected an animation TickMsg");
    let (tick, ok) = ar.accept(delivered);
    assert!(ok);
    assert!(!s.update_tick(&tick));
    assert!(!tick.is_dirty());

    // Cross the 100ms frame boundary: the frame changes and marks the
    // tick dirty.
    let _ = ar.continue_();
    clock.advance(Duration::from_millis(100) - TICK_RATE);
    let delivered = *clock
        .step()
        .downcast::<TickMsg>()
        .expect("expected an animation TickMsg");
    let (tick, ok) = ar.accept(delivered);
    assert!(ok);
    assert!(s.update_tick(&tick));
    assert!(tick.is_dirty());
}

/// `spinnerClock` (`theme_refresh_test.go`): a scheduler whose ticks
/// fire at the clock's current time, ignoring the requested delay.
struct SpinnerClock {
    now: Arc<Mutex<SystemTime>>,
}

impl SpinnerClock {
    fn new(now: SystemTime) -> Arc<Self> {
        Arc::new(SpinnerClock {
            now: Arc::new(Mutex::new(now)),
        })
    }

    fn advance(&self, d: Duration) {
        *self.now.lock().unwrap() += d;
    }
}

impl Scheduler for SpinnerClock {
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

/// The light-sweep expected rendering for the label-theme test: the
/// raw frame plus each message character at its palette distance from
/// the sweep head (position 1 of "ABCDE").
fn want_label_view(s: &Spinner, fixed_style: &Style) -> String {
    let current = styles::current();
    format!(
        "{} {}",
        fixed_style.render(s.raw_frame()),
        [
            current.spinner_text_bright_style.render("A"),
            current.spinner_text_brightest_style.render("B"),
            current.spinner_text_bright_style.render("C"),
            current.spinner_text_dim_style.render("D"),
            current.spinner_text_dimmest_style.render("E"),
        ]
        .concat()
    )
}

/// `TestSpinnerLabelFollowsThemeChange`.
#[tokio::test]
async fn test_spinner_label_follows_theme_change() {
    let _lock = THEME_LOCK.lock().await;
    let original = styles::current_theme();
    let dark = styles::default_theme();
    styles::apply_theme(Some(Arc::new(dark.clone())));
    let fixed_style = styles::current().spinner_dots_accent_style.clone();
    let ar = Runtime::new_snapshot_runtime(SPINNER_LIGHT_STEP_DURATION * 4);
    let mut s = Spinner::new(Arc::clone(&ar), Mode::Both, fixed_style.clone());
    s.set_message("ABCDE".to_string());
    s.light_started_at = Duration::ZERO;
    assert_eq!(1, s.light_position_at(ar.now()));

    let before = s.view();
    assert_eq!(want_label_view(&s, &fixed_style), before);

    // A file reload can change colors without changing the theme ref.
    let mut reloaded = dark.clone();
    reloaded.colors.accent = "#123456".to_string();
    reloaded.colors.spinner_brightest = "#234567".to_string();
    reloaded.colors.spinner_bright = "#345678".to_string();
    reloaded.colors.spinner_dim = "#456789".to_string();
    styles::apply_theme(Some(Arc::new(reloaded)));
    let after = s.view();
    assert_eq!(want_label_view(&s, &fixed_style), after);
    assert_ne!(before, after);
    assert_eq!(
        1,
        s.light_position_at(ar.now()),
        "the theme change does not reset the light sweep"
    );

    styles::apply_theme(Some(original));
}

/// Go's `advance` closure: move the clock, deliver the scheduled tick,
/// feed it to the spinner, and return the next scheduled command.
async fn advance_frame(clock: &SpinnerClock, ar: &Arc<Runtime>, s: &mut Spinner, cmd: Cmd) -> Cmd {
    clock.advance(SPINNER_FRAME_DURATION);
    let delivered = *cmd
        .run()
        .await
        .expect("command produced a message")
        .downcast::<TickMsg>()
        .expect("expected an animation TickMsg");
    let (tick, ok) = ar.accept(delivered);
    assert!(ok);
    s.update(msg(tick.clone()));
    assert!(tick.is_dirty());
    ar.continue_()
}

/// Go's `checkCache`: every pre-rendered frame matches `style`'s
/// render of the chat frame set.
fn check_cache(s: &Spinner, style: &Style) {
    let frames = CHAT.frames();
    for i in 0..frames.len() {
        let frame = frames.get(i).unwrap_or("");
        assert_eq!(style.render(frame), s.styled_spinner_frames[i]);
    }
}

/// `TestSpinnerDotsCacheFollowsThemeChanges`.
#[tokio::test]
async fn test_spinner_dots_cache_follows_theme_changes() {
    let _lock = THEME_LOCK.lock().await;
    let original = styles::current_theme();
    let dark = styles::default_theme();
    styles::apply_theme(Some(Arc::new(dark.clone())));
    let old_style = styles::current().spinner_dots_accent_style.clone();
    let clock = SpinnerClock::new(UNIX_EPOCH + Duration::from_secs(1));
    let ar = Runtime::with_scheduler(Arc::clone(&clock) as Arc<dyn Scheduler>);
    let style_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&style_calls);
    let mut s = Spinner::new_themed(Arc::clone(&ar), Mode::SpinnerOnly, move || {
        calls.fetch_add(1, Ordering::SeqCst);
        styles::current().spinner_dots_accent_style.clone()
    });
    let mut cmd = s.init();

    check_cache(&s, &old_style);
    let frames = CHAT.frames();
    let n = frames.len();
    for i in 0..n {
        if i > 0 {
            cmd = advance_frame(&clock, &ar, &mut s, cmd).await;
        }
        let frame = frames.get(i).unwrap_or("");
        assert_eq!(old_style.render(frame), s.view());
    }
    assert_eq!(
        1,
        style_calls.load(Ordering::SeqCst),
        "the entire first cycle uses the pre-rendered frames"
    );
    let last = s.raw_frame().to_string();

    // A file reload can change colors without changing the theme ref.
    let mut reloaded = dark.clone();
    reloaded.colors.accent = "#123456".to_string();
    styles::apply_theme(Some(Arc::new(reloaded)));
    let new_style = styles::current().spinner_dots_accent_style.clone();
    assert_ne!(
        old_style.render(last.as_str()),
        new_style.render(last.as_str())
    );
    assert_eq!(
        last,
        s.raw_frame(),
        "theme changes do not advance or reset the clock"
    );
    assert_eq!(new_style.render(last.as_str()), s.view());
    check_cache(&s, &new_style);
    for i in 0..n {
        cmd = advance_frame(&clock, &ar, &mut s, cmd).await;
        let frame = frames.get(i).unwrap_or("");
        assert_eq!(new_style.render(frame), s.view());
    }
    assert_eq!(
        2,
        style_calls.load(Ordering::SeqCst),
        "the entire frame set is rebuilt once after applying a theme"
    );

    s.stop();
    styles::apply_theme(Some(original));
}

/// `TestFixedSpinnerDotsKeepExplicitStyleAcrossThemeChanges`.
#[tokio::test]
async fn test_fixed_spinner_dots_keep_explicit_style_across_theme_changes() {
    let _lock = THEME_LOCK.lock().await;
    let original = styles::current_theme();
    let style = Style::default().foreground(color("#abcdef"));
    let ar = Runtime::new_snapshot_runtime(SPINNER_FRAME_DURATION);
    let mut s = Spinner::new_with_frames(
        Arc::clone(&ar),
        Mode::SpinnerOnly,
        style.clone(),
        Frames::new(vec!["x".to_string(), "y".to_string()]),
    );
    assert_eq!(style.render("y"), s.view());
    styles::apply_theme_ref(styles::DEFAULT_LIGHT_THEME_REF);
    assert_eq!(style.render("y"), s.view());
    assert_eq!(style.render("y"), s.reset().view());
    styles::apply_theme(Some(original));
}