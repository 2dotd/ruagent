//! Port of `pkg/board/tui/animation_test.go`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruagent_tui::animation::{Runtime, Scheduler};
use ruagent_tui::tea::{self, BatchMsg, Cmd, KeyMod, Msg};

use super::super::*;
use super::*;
use crate::model::CardStatus;

/// Go `boardAnimationClock`: a tick delivers at whatever the clock reads
/// when its command runs.
#[derive(Clone)]
struct BoardClock(Arc<Mutex<SystemTime>>);

impl BoardClock {
    fn new() -> Self {
        BoardClock(Arc::new(Mutex::new(UNIX_EPOCH + Duration::from_secs(1))))
    }

    fn advance(&self, d: Duration) {
        *self.0.lock().unwrap() += d;
    }
}

impl Scheduler for BoardClock {
    fn now(&self) -> SystemTime {
        *self.0.lock().unwrap()
    }

    fn tick(
        &self,
        _delay: Duration,
        create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>,
    ) -> Cmd {
        let now = Arc::clone(&self.0);
        Cmd::from_fn(move || Some(create_msg(*now.lock().unwrap())))
    }
}

fn spinner_model(
    clock: &BoardClock,
    card: Card,
    columns: Vec<Column>,
) -> (BoardModel, Arc<Runtime>) {
    let ar = Runtime::with_scheduler(Arc::new(clock.clone()));
    let mut m = BoardModel {
        columns,
        animation_runtime: Some(Arc::clone(&ar)),
        spinner_animation: Some(Runtime::subscribe(&ar)),
        ..Default::default()
    };
    m.cards.insert("column".into(), vec![card]);
    (m, ar)
}

fn running() -> Card {
    Card {
        status: CardStatus::running(),
        ..Default::default()
    }
}

fn set_status(m: &mut BoardModel, s: CardStatus) {
    m.cards.get_mut("column").unwrap()[0].status = s;
}

async fn step(m: &mut BoardModel, cmd: Cmd) -> Cmd {
    assert!(!cmd.is_none(), "expected a pending tick");
    let msg = cmd.run().await.expect("tick message");
    m.update(msg)
}

#[tokio::test]
async fn board_spinner_samples_only_while_busy() {
    let clock = BoardClock::new();
    let (mut m, ar) = spinner_model(&clock, running(), Vec::new());
    let mut cmd = m.sync_spinner();
    let first = m.spinner_glyph();

    clock.advance(Duration::from_millis(80));
    cmd = step(&mut m, cmd).await;
    assert_eq!(m.spinner_glyph(), first);
    clock.advance(Duration::from_millis(175));
    let _ = step(&mut m, cmd).await;
    assert_eq!(m.spinner_glyph(), "⠹");

    set_status(&mut m, CardStatus::waiting());
    assert!(m.sync_spinner().is_none());
    assert!(!ar.has_active());
    clock.advance(Duration::from_secs(3600));
    set_status(&mut m, CardStatus::running());
    let cmd = m.sync_spinner();
    clock.advance(Duration::from_millis(80));
    let _ = step(&mut m, cmd).await;
    assert_eq!(m.spinner_glyph(), "⠹");
}

async fn spinner_pauses_for_shell(err: Option<&str>) {
    let clock = BoardClock::new();
    let dir = tempfile::TempDir::new().unwrap();
    let card = Card {
        worktree: dir.path().to_string_lossy().into_owned(),
        ..running()
    };
    let (mut m, ar) = spinner_model(&clock, card, vec![column("column", "")]);
    let tick = m.sync_spinner();
    assert!(!tick.is_none());
    clock.advance(Duration::from_millis(80));
    let stale = step(&mut m, tick).await;
    assert!(!stale.is_none());

    let shell = m.update(key("s"));
    assert!(!shell.is_none());
    clock.advance(Duration::from_secs(3600));
    let next = step(&mut m, stale).await;
    assert!(
        next.is_none(),
        "the pending tick cannot advance the clock while the shell owns the terminal"
    );
    assert_eq!(ar.now(), Duration::from_millis(80));

    let mut resumed = m.update(tea::msg(ShellDoneMsg {
        err: err.map(str::to_string),
    }));
    assert!(!resumed.is_none());
    match err {
        None => assert!(m.flash.is_empty()),
        Some(_) => {
            assert_eq!(m.flash, "shell: failed to start");
            assert!(m.is_err);
            let mut batch = run_as::<BatchMsg>(resumed).await;
            assert_eq!(batch.0.len(), 2);
            resumed = batch.0.remove(0); // the other command only expires the error flash
        }
    }
    clock.advance(Duration::from_millis(40));
    let next = step(&mut m, resumed).await;
    assert!(!next.is_none());
    assert_eq!(ar.now(), Duration::from_millis(120));
}

#[tokio::test]
async fn board_spinner_pauses_for_shell_success() {
    spinner_pauses_for_shell(None).await;
}

#[tokio::test]
async fn board_spinner_pauses_for_shell_error() {
    spinner_pauses_for_shell(Some("failed to start")).await;
}

#[tokio::test]
async fn board_spinner_across_terminal_suspend() {
    let clock = BoardClock::new();
    let (mut m, ar) = spinner_model(&clock, running(), Vec::new());
    let tick = m.sync_spinner();
    assert!(!tick.is_none());
    clock.advance(Duration::from_millis(80));
    let pending = step(&mut m, tick).await;
    assert!(!pending.is_none());

    let suspend = m.update(key_mod('z' as u32, KeyMod::CTRL));
    assert!(!suspend.is_none());
    let msg = m.before_terminal_suspend(suspend.run().await.unwrap());
    assert!(msg.is::<SuspendMsg>());
    if cfg!(windows) {
        assert!(m.update(msg).is_none());
        clock.advance(Duration::from_millis(40));
        let next = step(&mut m, pending).await;
        assert!(
            !next.is_none(),
            "a no-op suspend must not invalidate the pending tick"
        );
        assert_eq!(ar.now(), Duration::from_millis(120));
        return;
    }

    // The driver blocks for the suspend between the filter and update.
    clock.advance(Duration::from_secs(3600));
    let resumed = m.update(msg);
    assert!(!resumed.is_none());
    let next = step(&mut m, pending).await;
    assert!(
        next.is_none(),
        "the tick queued before suspend cannot reuse the resumed clock"
    );
    assert!(
        m.update(tea::msg(ResumeMsg)).is_none(),
        "the subsequent resume notification must not start a second tick chain"
    );
    clock.advance(Duration::from_millis(40));
    let next = step(&mut m, resumed).await;
    assert!(!next.is_none());
    assert_eq!(ar.now(), Duration::from_millis(120));
}
