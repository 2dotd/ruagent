//! Port of `docker-agent/pkg/tui/recorder/recorder_test.go`.

use std::sync::{Arc, Mutex};

use crate::tea::{
    self, Cmd, Key, KeyPressMsg, Model, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, Msg,
    Program, ProgramHandle, ProgramOptions, View, WindowSizeMsg,
};

use super::{new, EventKind};

/// Minimal `tea.Model` whose render is controlled by the test, so frame
/// snapshots can be asserted precisely (`fakeModel`). The state is behind
/// `Arc<Mutex<_>>` so tests keep a handle after the recorder takes ownership.
#[derive(Clone, Default)]
pub(super) struct FakeModel {
    content: Arc<Mutex<String>>,
    program: Arc<Mutex<Option<ProgramHandle>>>,
}

impl FakeModel {
    pub(super) fn new(content: &str) -> Self {
        Self {
            content: Arc::new(Mutex::new(content.to_string())),
            program: Arc::new(Mutex::new(None)),
        }
    }

    pub(super) fn set_content(&self, content: &str) {
        *self.content.lock().unwrap() = content.to_string();
    }

    pub(super) fn program(&self) -> Option<ProgramHandle> {
        self.program.lock().unwrap().clone()
    }
}

impl Model for FakeModel {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, _msg: Msg) -> Cmd {
        Cmd::none()
    }

    fn view(&mut self) -> View {
        View::new(self.content.lock().unwrap().clone())
    }

    fn set_program(&mut self, program: ProgramHandle) {
        *self.program.lock().unwrap() = Some(program);
    }
}

fn key(code: char, text: &str) -> KeyPressMsg {
    KeyPressMsg(Key {
        code: code as u32,
        text: text.to_string(),
        ..Default::default()
    })
}

#[test]
fn test_recorder_captures_input_with_pre_event_frame() {
    let inner = FakeModel::new("first frame");
    let mut r = new(Box::new(inner.clone()));

    r.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    r.update(tea::msg(key('a', "a")));

    inner.set_content("second frame");
    r.update(tea::msg(MouseClickMsg(Mouse::at(3, 0, MouseButton::Left))));

    assert_eq!(r.events.len(), 2);
    assert_eq!(r.width, 100);
    assert_eq!(r.height, 30);

    assert_eq!(r.events[0].kind, EventKind::Key);
    assert_eq!(
        r.events[0].frame, "first frame",
        "frame must be captured before the event is applied"
    );

    assert_eq!(r.events[1].kind, EventKind::Click);
    assert_eq!(r.events[1].x, 3);
    assert_eq!(r.events[1].frame, "second frame");
}

#[test]
fn test_recorder_ignores_non_left_clicks_and_other_messages() {
    let mut r = new(Box::new(FakeModel::default()));

    r.update(tea::msg(MouseClickMsg(Mouse::at(1, 1, MouseButton::Right))));
    r.update(tea::msg(MouseMotionMsg(Mouse::at(1, 1, MouseButton::None))));
    r.update(tea::msg("some runtime event"));

    assert!(!r.has_input());
}

#[test]
fn test_recorder_returns_wrapper_from_update() {
    let mut r = new(Box::new(FakeModel::default()));

    let cmd = r.update(tea::msg(key('a', "a")));
    assert!(cmd.is_none());

    // Rust's `update` mutates the model in place and returns only the Cmd, so
    // the wrapper cannot leave the loop; recording continues on the next
    // message.
    r.update(tea::msg(key('b', "b")));
    assert_eq!(
        r.events.len(),
        2,
        "Update must keep the wrapper in the loop or recording stops after one message"
    );
}

#[test]
fn test_recorder_forwards_set_program() {
    let inner = FakeModel::default();
    let mut r = new(Box::new(inner.clone()));

    let p = Program::new(FakeModel::default(), ProgramOptions::default());
    let handle = p.handle();
    r.set_program(handle.clone());

    // Go asserts pointer identity (`assert.Same`); `ProgramHandle` has no
    // identity comparison in Rust, so assert the handle was forwarded.
    assert!(inner.program().is_some());
}

#[test]
fn test_recorder_strips_ansi_from_frames() {
    let inner = FakeModel::new("\x1b[31mred text\x1b[0m   ");
    let mut r = new(Box::new(inner));

    r.update(tea::msg(key('a', "a")));

    assert_eq!(r.events.len(), 1);
    assert_eq!(r.events[0].frame, "red text");
}
