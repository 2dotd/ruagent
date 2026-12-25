//! Ports of `charm.land/bubbletea/v2@v2.0.10` `commands_test.go`
//! (`TestTick`, `TestBatch`, `TestSequence` + `testMultipleCommands`
//! subtests) and `tea_test.go` (`TestProgressBarStateStringOutOfRange`).
//!
//! `TestEvery` is not ported: docker-agent never calls `tea.Every`, and
//! its wall-clock-boundary sync has no tokio equivalent yet (ledger).

use std::time::Duration;

use crate::tea::{
    batch, msg, new_progress_bar, quit, raw, sequence, tick, BatchMsg, Cmd, Msg, ProgressBar,
    ProgressBarState, QuitMsg, RawMsg, SequenceMsg,
};

/// `TestTick`: the command fires after the delay and delivers its message.
#[tokio::test]
async fn tick_delivers_message() {
    let expected = "tick";
    let start = tokio::time::Instant::now();
    let m: Msg = tick(Duration::from_millis(5), move |_| msg(expected))
        .run()
        .await
        .expect("tick produced a message");
    assert_eq!(m.downcast_ref::<&str>(), Some(&expected));
    // The fire time handed to the callback is at least the delay after
    // the command was created (Go passes the timer's fire time).
    assert!(start.elapsed() >= Duration::from_millis(5));
}

/// `TestTick` via a program: the tick message reaches the model.
#[tokio::test]
async fn tick_message_reaches_model() {
    #[derive(Default)]
    struct Ticker {
        got: bool,
    }
    impl crate::tea::Model for Ticker {
        fn init(&mut self) -> Cmd {
            tick(Duration::from_millis(5), |_| msg("tick"))
        }
        fn update(&mut self, m: Msg) -> Cmd {
            if m.downcast_ref::<&str>() == Some(&"tick") {
                self.got = true;
                return quit();
            }
            Cmd::none()
        }
        fn view(&mut self) -> crate::tea::View {
            crate::tea::View::new("")
        }
    }
    let p = crate::tea::Program::new(Ticker::default(), crate::tea::ProgramOptions::default());
    let model = tokio::time::timeout(Duration::from_secs(5), p.run())
        .await
        .expect("program did not hang");
    assert!(model.got);
}

/// `testMultipleCommands` "nil cmd" + "empty cmd" subtests for `Batch`.
#[test]
fn batch_nil_and_empty_are_none() {
    assert!(batch(vec![]).is_none());
    assert!(batch(vec![Cmd::none()]).is_none());
    assert!(batch(vec![Cmd::none(), Cmd::none()]).is_none());
}

/// `testMultipleCommands` "single cmd" subtest for `Batch`: one surviving
/// command is returned as is (Go `compactCmds`).
#[tokio::test]
async fn batch_single_command_passes_through() {
    let cmd = batch(vec![Cmd::none(), quit()]);
    assert!(!cmd.is_none());
    let m = cmd.run().await.expect("command produced a message");
    assert!(m.is::<QuitMsg>());
}

/// `testMultipleCommands` "mixed nil cmds" subtest for `Batch`: the two
/// non-nil commands survive as a `BatchMsg`.
#[tokio::test]
async fn batch_mixed_nils_keep_two() {
    let cmd = batch(vec![
        Cmd::none(),
        quit(),
        Cmd::none(),
        quit(),
        Cmd::none(),
        Cmd::none(),
    ]);
    let m = cmd.run().await.expect("batch produced a message");
    let b = m.downcast::<BatchMsg>().expect("BatchMsg");
    assert_eq!(b.0.len(), 2);
    for c in b.0 {
        let m = c.run().await.unwrap();
        assert!(m.is::<QuitMsg>());
    }
}

/// `testMultipleCommands` subtests for `Sequence`.
#[tokio::test]
async fn sequence_compacts_like_batch() {
    // nil / empty
    assert!(sequence(vec![]).is_none());
    assert!(sequence(vec![Cmd::none()]).is_none());
    // single: passed through as is
    let cmd = sequence(vec![Cmd::none(), quit()]);
    let m = cmd.run().await.expect("command produced a message");
    assert!(m.is::<QuitMsg>());
    // mixed nils
    let cmd = sequence(vec![
        Cmd::none(),
        quit(),
        Cmd::none(),
        quit(),
        Cmd::none(),
        Cmd::none(),
    ]);
    let m = cmd.run().await.expect("sequence produced a message");
    let s = m.downcast::<SequenceMsg>().expect("SequenceMsg");
    assert_eq!(s.0.len(), 2);
}

/// `tea.Raw` / `tea.RawMsg`: the command carries the string untouched.
#[tokio::test]
async fn raw_command_carries_content() {
    let cmd = raw("\x1b]7501;?\x1b\\");
    let m = cmd.run().await.expect("raw produced a message");
    let r = m.downcast::<RawMsg>().expect("RawMsg");
    assert_eq!(r.content, "\x1b]7501;?\x1b\\");
}

/// `TestProgressBarStateStringOutOfRange` (adapted): every state has a
/// known name. Go's out-of-range values (`-1`, `5`, `100`) read back as
/// `"Unknown"`; the Rust enum makes those unrepresentable (deviation).
#[test]
fn progress_bar_state_names() {
    let states = [
        ProgressBarState::None,
        ProgressBarState::Default,
        ProgressBarState::Error,
        ProgressBarState::Indeterminate,
        ProgressBarState::Warning,
    ];
    for s in states {
        assert_ne!(s.name(), "Unknown");
    }
    assert_eq!(ProgressBarState::None.name(), "None");
    assert_eq!(ProgressBarState::Default.name(), "Default");
    assert_eq!(ProgressBarState::Error.name(), "Error");
    assert_eq!(ProgressBarState::Indeterminate.name(), "Indeterminate");
    assert_eq!(ProgressBarState::Warning.name(), "Warning");
}

/// `tea.NewProgressBar`: value clamped to 0..=100; default is None/0.
#[test]
fn new_progress_bar_clamps_value() {
    assert_eq!(new_progress_bar(ProgressBarState::Default, 42).value, 42);
    assert_eq!(new_progress_bar(ProgressBarState::Error, -5).value, 0);
    assert_eq!(new_progress_bar(ProgressBarState::Warning, 150).value, 100);
    assert_eq!(
        new_progress_bar(ProgressBarState::Indeterminate, 7).value,
        7
    );

    let d = ProgressBar::default();
    assert_eq!(d.state, ProgressBarState::None);
    assert_eq!(d.value, 0);
}

/// `tea.Quit` is a command producing `QuitMsg` (Go `Quit`).
#[tokio::test]
async fn quit_command_produces_quit_msg() {
    let m = quit().run().await.expect("quit produced a message");
    assert!(m.is::<QuitMsg>());
}
