//! Adapted ports of `charm.land/bubbletea/v2@v2.0.10` `tea_test.go`
//! program tests (`TestTeaModel`, `TestTeaQuit`, `TestTeaBatchMsg`,
//! `TestTeaSequenceMsg`, `TestTeaSequenceMsgWithBatchMsg`,
//! `TestTeaNestedSequenceMsg`, `TestTeaSend`).
//!
//! The Go program drives a real terminal event loop; the Rust [`Program`]
//! is headless, so input arrives through [`ProgramHandle`] and frames are
//! captured with `on_frame`. `TestTeaNoRun`, `TestTeaKill`, the context and
//! panic tests and the capability queries have no Rust counterpart (ledger).

use std::sync::{Arc, Mutex};

use crate::tea::{
    batch, msg, quit, sequence, tick, BatchMsg, KeyMod, KeyPressMsg, Model, Msg, Program,
    ProgramOptions, QuitMsg, SequenceMsg, View, WindowSizeMsg, KEY_ENTER,
};

/// Go's `incrementMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IncrementMsg;

/// Go's `testModel` (tea_test.go): counts `incrementMsg`s, quits on
/// "q"/"ctrl+c". Frame counting lives in the `on_frame` hook (the
/// headless program only calls `View` when a renderer is attached).
#[derive(Default)]
struct TestModel {
    counter: Option<i32>,
    got_raw: bool,
    got_key: bool,
    set_program: bool,
    shutdown: bool,
}

impl Model for TestModel {
    fn init(&mut self) -> crate::tea::Cmd {
        crate::tea::Cmd::none()
    }

    fn update(&mut self, m: Msg) -> crate::tea::Cmd {
        if m.is::<IncrementMsg>() {
            let n = self.counter.unwrap_or(0) + 1;
            self.counter = Some(n);
            return crate::tea::Cmd::none();
        }
        if let Some(k) = m.downcast_ref::<KeyPressMsg>() {
            if k.key().code == 'q' as u32 || k.key().keystroke() == "ctrl+c" {
                self.got_key = true;
                return quit();
            }
        }
        if m.is::<crate::tea::RawMsg>() {
            self.got_raw = true;
        }
        crate::tea::Cmd::none()
    }

    fn view(&mut self) -> View {
        View::new("success")
    }

    fn set_program(&mut self, _program: crate::tea::ProgramHandle) {
        self.set_program = true;
    }

    fn shutdown(&mut self) {
        self.shutdown = true;
    }
}

fn inc() -> crate::tea::Cmd {
    crate::tea::Cmd::from_fn(|| Some(msg(IncrementMsg)))
}

/// `TestTeaModel` + `TestTeaQuit` + `TestTeaWaitQuit` (adapted): the model
/// renders (via the `on_frame` hook — the headless program only calls
/// `View` when a renderer is attached), receives messages and quitting
/// stops the program.
#[tokio::test]
async fn program_runs_model_and_quits_on_key() {
    let frames = Arc::new(Mutex::new(0usize));
    let f = frames.clone();
    let p = Program::new(
        TestModel::default(),
        ProgramOptions {
            on_frame: Some(Box::new(move |_| *f.lock().unwrap() += 1)),
            on_raw: None,
        },
    );
    let h = p.handle();
    // Go feeds "q" through the input reader; a headless program gets it
    // through the handle (buffered until the loop starts, like Go's
    // blocking Send).
    h.send_value(KeyPressMsg::rune('q'));
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert!(model.got_key, "update saw the key press");
    assert!(
        *frames.lock().unwrap() >= 2,
        "frame after init and after update"
    );
}

/// `TestTeaBatchMsg`: a `BatchMsg` delivered to the loop runs its commands
/// concurrently and the model sees both messages. Like the Go test (which
/// polls the counter before quitting), the model quits once both
/// increments landed — sending `Quit` immediately would race the batch
/// task's messages back to the loop.
#[tokio::test]
async fn batch_msg_increments_counter() {
    #[derive(Default)]
    struct Counter {
        n: i32,
    }
    impl Model for Counter {
        fn init(&mut self) -> crate::tea::Cmd {
            crate::tea::Cmd::none()
        }
        fn update(&mut self, m: Msg) -> crate::tea::Cmd {
            if m.is::<IncrementMsg>() {
                self.n += 1;
                if self.n >= 2 {
                    return quit();
                }
            }
            crate::tea::Cmd::none()
        }
        fn view(&mut self) -> View {
            View::new("")
        }
    }
    let p = Program::new(Counter::default(), ProgramOptions::default());
    let h = p.handle();
    h.send(msg(BatchMsg(vec![inc(), inc()])));
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert_eq!(model.n, 2);
}

/// `TestTeaSequenceMsg`: commands run one at a time, in order; the trailing
/// `Quit` stops the program after both increments.
#[tokio::test]
async fn sequence_msg_increments_in_order() {
    let p = Program::new(TestModel::default(), ProgramOptions::default());
    let h = p.handle();
    h.send(msg(SequenceMsg(vec![inc(), inc(), quit()])));
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert_eq!(model.counter, Some(2));
}

/// `TestTeaSequenceMsgWithBatchMsg`: a batch nested inside a sequence
/// completes before the sequence moves on (counter 3, deterministic).
#[tokio::test]
async fn sequence_with_batch_msg() {
    let p = Program::new(TestModel::default(), ProgramOptions::default());
    let h = p.handle();
    let batch_cmd = crate::tea::Cmd::from_fn(|| Some(msg(BatchMsg(vec![inc(), inc()]))));
    h.send(msg(SequenceMsg(vec![batch_cmd, inc(), quit()])));
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert_eq!(model.counter, Some(3));
}

/// `TestTeaNestedSequenceMsg`: `sequence{inc, Sequence(inc, inc,
/// Batch(inc, inc)), Quit}` ends at counter 5 — nested containers run to
/// completion inside the sequence task, like Go's `execSequenceMsg`.
#[tokio::test]
async fn nested_sequence_msg() {
    let p = Program::new(TestModel::default(), ProgramOptions::default());
    let h = p.handle();
    let inner = sequence(vec![inc(), inc(), batch(vec![inc(), inc()])]);
    h.send(msg(SequenceMsg(vec![inc(), inner, quit()])));
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert_eq!(model.counter, Some(5));
}

/// `TestTeaSend` (adapted): sending before the program runs is buffered
/// (Go blocks; the unbounded channel defers), and sending after the
/// program stopped is a no-op.
#[tokio::test]
async fn send_before_and_after_run() {
    let p = Program::new(TestModel::default(), ProgramOptions::default());
    let h = p.handle();
    h.send_value(KeyPressMsg::rune('q'));
    let model = p.run().await;
    assert!(model.got_key);

    // The program has stopped; this must not panic or block.
    h.send_value(KeyPressMsg::rune('q'));
    h.quit();
}

/// `on_frame`: the view is rendered after `init` and after every update
/// (Go's renderer writes a frame per update).
#[tokio::test]
async fn on_frame_captures_views() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let f = frames.clone();
    let p = Program::new(
        TestModel::default(),
        ProgramOptions {
            on_frame: Some(Box::new(move |v| f.lock().unwrap().push(v.content.clone()))),
            on_raw: None,
        },
    );
    let h = p.handle();
    h.send_value(KeyPressMsg::rune('q'));
    p.run().await;
    let frames = frames.lock().unwrap();
    assert!(frames.iter().all(|s| s == "success"));
    assert!(frames.len() >= 2);
}

/// `tea.Raw` reaches the `on_raw` hook and the model (Go's event loop
/// writes it to the terminal and still runs update with it).
#[tokio::test]
async fn raw_msg_hook_and_update() {
    let raws = Arc::new(Mutex::new(Vec::new()));
    let r = raws.clone();
    let p = Program::new(
        TestModel::default(),
        ProgramOptions {
            on_frame: None,
            on_raw: Some(Box::new(move |m| r.lock().unwrap().push(m.content.clone()))),
        },
    );
    let h = p.handle();
    let m = crate::tea::raw("\x1b[6n").run().await.unwrap();
    h.send(m);
    h.send_value(QuitMsg);
    let model = p.run().await;
    assert_eq!(raws.lock().unwrap().as_slice(), ["\x1b[6n"]);
    assert!(model.got_raw, "model also receives the RawMsg");
}

/// `Model::set_program` / `Model::shutdown`: the headless equivalent of
/// docker-agent's `tuitest` driver wiring (driver.go calls SetProgram
/// before Run and Shutdown after it stops).
#[tokio::test]
async fn set_program_and_shutdown_hooks() {
    let mut p = Program::new(TestModel::default(), ProgramOptions::default());
    let h = p.handle();
    p.model_mut().set_program(h.clone());
    h.send_value(QuitMsg);
    let mut model = p.run().await;
    assert!(model.set_program);
    assert!(!model.shutdown, "run does not shut the model down");
    model.shutdown();
    assert!(model.shutdown);
}

/// The init command runs before the first frame and its messages reach the
/// model (Go `Init` + `handleCommands`).
#[tokio::test]
async fn init_command_runs() {
    #[derive(Default)]
    struct InitModel {
        inited: bool,
    }
    impl Model for InitModel {
        fn init(&mut self) -> crate::tea::Cmd {
            self.inited = true;
            crate::tea::Cmd::msg("ready")
        }
        fn update(&mut self, m: Msg) -> crate::tea::Cmd {
            if m.downcast_ref::<&str>() == Some(&"ready") {
                return quit();
            }
            crate::tea::Cmd::none()
        }
        fn view(&mut self) -> View {
            View::new("")
        }
    }
    let p = Program::new(InitModel::default(), ProgramOptions::default());
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert!(model.inited);
}

/// A model-returned `quit()` stops the program; `WindowSizeMsg`,
/// `PasteMsg`, `FocusMsg`/`BlurMsg` pass through update untouched.
#[tokio::test]
async fn standard_messages_pass_through() {
    #[derive(Default)]
    struct MsgModel {
        seen: Vec<String>,
    }
    impl Model for MsgModel {
        fn init(&mut self) -> crate::tea::Cmd {
            crate::tea::Cmd::none()
        }
        fn update(&mut self, m: Msg) -> crate::tea::Cmd {
            if let Some(k) = m.downcast_ref::<KeyPressMsg>() {
                if k.key().code == KEY_ENTER {
                    self.seen.push("enter".into());
                    return quit();
                }
            }
            if m.is::<WindowSizeMsg>() {
                self.seen.push("size".into());
            }
            if m.is::<crate::tea::PasteMsg>() {
                self.seen.push("paste".into());
            }
            if m.is::<crate::tea::FocusMsg>() {
                self.seen.push("focus".into());
            }
            if m.is::<crate::tea::BlurMsg>() {
                self.seen.push("blur".into());
            }
            crate::tea::Cmd::none()
        }
        fn view(&mut self) -> View {
            View::new("")
        }
    }
    let p = Program::new(MsgModel::default(), ProgramOptions::default());
    let h = p.handle();
    h.send_value(WindowSizeMsg {
        width: 80,
        height: 24,
    });
    h.send_value(crate::tea::PasteMsg {
        content: "hi".into(),
    });
    h.send_value(crate::tea::FocusMsg);
    h.send_value(crate::tea::BlurMsg);
    h.send_value(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE));
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert_eq!(model.seen, vec!["size", "paste", "focus", "blur", "enter"]);
}

/// `tick` from a model update: the program stays alive until the tick
/// fires and the model quits on it (the original Counter flow).
#[tokio::test]
async fn model_tick_round_trip() {
    #[derive(Default)]
    struct Counter {
        n: i32,
        seen: Vec<i32>,
    }
    impl Model for Counter {
        fn init(&mut self) -> crate::tea::Cmd {
            batch(vec![crate::tea::Cmd::msg(1i32), crate::tea::Cmd::msg(2i32)])
        }
        fn update(&mut self, m: Msg) -> crate::tea::Cmd {
            if let Some(v) = m.downcast_ref::<i32>() {
                self.n += v;
                self.seen.push(*v);
                if self.n == 3 {
                    return sequence(vec![
                        crate::tea::Cmd::msg(10i32),
                        tick(std::time::Duration::from_millis(5), |_| msg(20i32)),
                    ]);
                }
                if self.n == 33 {
                    return quit();
                }
            }
            crate::tea::Cmd::none()
        }
        fn view(&mut self) -> View {
            View::new(self.n.to_string())
        }
    }
    let p = Program::new(Counter::default(), ProgramOptions::default());
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert_eq!(model.n, 33);
    assert_eq!(&model.seen[2..], &[10, 20]);
}

/// `ctrl+c` quits like "q" (Go `testModel` matches both strings).
#[tokio::test]
async fn ctrl_c_quits() {
    let p = Program::new(TestModel::default(), ProgramOptions::default());
    let h = p.handle();
    h.send_value(KeyPressMsg::new('c' as u32, KeyMod::CTRL));
    let model = tokio::time::timeout(std::time::Duration::from_secs(5), p.run())
        .await
        .expect("program hung");
    assert!(model.got_key);
}
