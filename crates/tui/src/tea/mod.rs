//! Subset of `charm.land/bubbletea/v2`: the Elm-style message/command
//! contract every docker-agent TUI component is written against, plus a
//! headless async [`Program`].
//!
//! - [`Msg`] is any `Send` value boxed as `dyn Any` (Go `tea.Msg` = `any`);
//!   match on it with `msg.downcast_ref::<T>()`.
//! - [`Cmd`] is an optional async thunk producing at most one `Msg` (Go
//!   `tea.Cmd` = `func() tea.Msg`). [`batch`] runs commands concurrently,
//!   [`sequence`] one after another, [`tick`] after a delay.
//! - [`Model`] updates in place and returns a `Cmd` (Go returns a new model).
//! - Views are ANSI strings (lipgloss), so Go goldens stay byte-exact.

mod key;
mod mouse;
mod program;

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

pub use key::*;
pub use mouse::*;
pub use program::{Program, ProgramHandle, ProgramOptions};

/// A message (Go `tea.Msg`).
pub type Msg = Box<dyn Any + Send>;

/// Boxes a value as a [`Msg`].
pub fn msg<T: Any + Send>(value: T) -> Msg {
    Box::new(value)
}

type CmdFuture = Pin<Box<dyn Future<Output = Option<Msg>> + Send>>;

/// A command (Go `tea.Cmd`); `Cmd::none()` is Go's `nil`.
#[derive(Default)]
pub struct Cmd(pub(crate) Option<CmdFuture>);

impl std::fmt::Debug for Cmd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "Cmd(some)" } else { "Cmd(none)" })
    }
}

impl Cmd {
    pub fn none() -> Cmd {
        Cmd(None)
    }

    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }

    /// A command running `fut`; `None` output sends nothing.
    pub fn new<F>(fut: F) -> Cmd
    where
        F: Future<Output = Option<Msg>> + Send + 'static,
    {
        Cmd(Some(Box::pin(fut)))
    }

    /// A synchronous command (runs on the runtime when executed).
    pub fn from_fn<F>(f: F) -> Cmd
    where
        F: FnOnce() -> Option<Msg> + Send + 'static,
    {
        Cmd::new(async move { f() })
    }

    /// `core.CmdHandler`: a command returning `value`.
    pub fn msg<T: Any + Send>(value: T) -> Cmd {
        Cmd::new(async move { Some(msg(value)) })
    }

    /// Awaits the command (tests).
    pub async fn run(self) -> Option<Msg> {
        match self.0 {
            Some(f) => f.await,
            None => None,
        }
    }
}

/// Internal message: run commands concurrently.
pub struct BatchMsg(pub Vec<Cmd>);
/// Internal message: run commands in order, each after the previous finished.
pub struct SequenceMsg(pub Vec<Cmd>);

/// `tea.Batch`: `none` commands are dropped; a single command is returned as is.
pub fn batch(cmds: Vec<Cmd>) -> Cmd {
    let mut valid: Vec<Cmd> = cmds.into_iter().filter(|c| !c.is_none()).collect();
    match valid.len() {
        0 => Cmd::none(),
        1 => valid.pop().unwrap(),
        _ => Cmd::msg(BatchMsg(valid)),
    }
}

/// `tea.Sequence`.
pub fn sequence(cmds: Vec<Cmd>) -> Cmd {
    let valid: Vec<Cmd> = cmds.into_iter().filter(|c| !c.is_none()).collect();
    if valid.is_empty() {
        return Cmd::none();
    }
    Cmd::msg(SequenceMsg(valid))
}

/// `tea.Tick`: after `d`, calls `f` with the fire time.
pub fn tick<F>(d: Duration, f: F) -> Cmd
where
    F: FnOnce(Instant) -> Msg + Send + 'static,
{
    Cmd::new(async move {
        tokio::time::sleep(d).await;
        Some(f(Instant::now()))
    })
}

/// `tea.QuitMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuitMsg;

/// `tea.Quit`.
pub fn quit() -> Cmd {
    Cmd::msg(QuitMsg)
}

/// `tea.WindowSizeMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowSizeMsg {
    pub width: usize,
    pub height: usize,
}

/// `tea.PasteMsg`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PasteMsg {
    pub content: String,
}

/// `tea.FocusMsg` / `tea.BlurMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusMsg;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlurMsg;

/// `tea.ProgressBar` (terminal progress indicator, OSC 9;4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProgressBar {
    pub state: u8,
    pub value: u8,
}

/// `tea.View`: what a top-level model renders.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    pub content: String,
    pub progress_bar: Option<ProgressBar>,
    pub alt_screen: bool,
    pub window_title: String,
}

impl View {
    pub fn new(content: impl Into<String>) -> Self {
        View {
            content: content.into(),
            ..Default::default()
        }
    }
}

/// `tea.Model`. Update mutates in place (Go returns the next model).
/// `set_program` and `shutdown` replace Go's optional `SetProgram` /
/// `Shutdown` interfaces probed by the program and the test driver.
pub trait Model: Send {
    fn init(&mut self) -> Cmd;
    fn update(&mut self, msg: Msg) -> Cmd;
    fn view(&mut self) -> View;

    /// Receives a handle to the running program (Go `SetProgram`).
    fn set_program(&mut self, _program: ProgramHandle) {}

    /// Releases resources that outlive the program (Go `Shutdown`).
    fn shutdown(&mut self) {}
}

#[cfg(test)]
mod tests;
