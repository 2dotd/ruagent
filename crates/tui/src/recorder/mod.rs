//! Port of `docker-agent/pkg/tui/recorder` (`recorder.go`, `generate.go`,
//! `write.go`): turns a live `docker-agent run --record` TUI session into a
//! ready-to-edit tuitest e2e test.
//!
//! The [`Recorder`] wraps the real top-level TUI model and, for every
//! keystroke and mouse click, records the input together with a snapshot of
//! the frame the user was looking at when they acted. After the session ends,
//! [`Recorder::generate_test`] replays those events into the tuitest DSL:
//! typing bursts become `Type(...)`, special keys become `Press(...)`, clicks
//! become `ClickText(...)`, and the frame snapshots are diffed to synthesize
//! `WaitFor(Contains(...))` synchronization points.

mod generate;
mod write;

pub use generate::{test_name_from_path, GenerateOptions};

use std::time::Instant;

use crate::internal::ansiline;
use crate::tea::{
    Cmd, KeyPressMsg, Model, MouseButton, MouseClickMsg, Msg, ProgramHandle, View, WindowSizeMsg,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventKind {
    Key,
    Click,
}

/// One recorded user input plus the frame the user was looking at when they
/// acted (captured before the input is applied to the model).
#[derive(Debug, Clone)]
struct Event {
    kind: EventKind,
    key: KeyPressMsg,
    x: i32,
    y: i32,
    at: Instant,
    frame: String,
}

/// `Recorder` is a `tea.Model` wrapping the real TUI model. All `tea.Model`
/// methods run on the Bubble Tea message-loop task; `generate_test` must only
/// be called after the program has returned.
pub struct Recorder {
    inner: Box<dyn Model>,
    events: Vec<Event>,
    width: usize,
    height: usize,
    now: fn() -> Instant, // test seam
}

/// Wraps `inner` so its user input is recorded (`New`).
pub fn new(inner: Box<dyn Model>) -> Recorder {
    Recorder {
        inner,
        events: Vec::new(),
        width: 0,
        height: 0,
        now: Instant::now,
    }
}

impl Recorder {
    /// Reports whether any user input was recorded (`HasInput`). When false
    /// there is nothing worth generating a test from.
    pub fn has_input(&self) -> bool {
        !self.events.is_empty()
    }

    fn frame(&mut self) -> String {
        ansiline::plain_frame(&self.inner.view().content)
    }
}

impl Model for Recorder {
    fn init(&mut self) -> Cmd {
        self.inner.init()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(m) = msg.downcast_ref::<WindowSizeMsg>() {
            if m.width > 0 && m.height > 0 {
                self.width = m.width;
                self.height = m.height;
            }
        } else if let Some(m) = msg.downcast_ref::<KeyPressMsg>() {
            let key = m.clone();
            let at = (self.now)();
            let frame = self.frame();
            self.events.push(Event {
                kind: EventKind::Key,
                key,
                x: 0,
                y: 0,
                at,
                frame,
            });
        } else if let Some(m) = msg.downcast_ref::<MouseClickMsg>() {
            if m.0.button == MouseButton::Left {
                let x = m.0.x;
                let y = m.0.y;
                let at = (self.now)();
                let frame = self.frame();
                self.events.push(Event {
                    kind: EventKind::Click,
                    key: KeyPressMsg::default(),
                    x,
                    y,
                    at,
                    frame,
                });
            }
        }
        self.inner.update(msg)
    }

    fn view(&mut self) -> View {
        self.inner.view()
    }

    /// Forwards the running program to the wrapped model so the session
    /// supervisor can route runtime events back through it (`SetProgram`).
    fn set_program(&mut self, program: ProgramHandle) {
        self.inner.set_program(program);
    }
}

#[cfg(test)]
#[path = "recorder_test.rs"]
mod recorder_test;
