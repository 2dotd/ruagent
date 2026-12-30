//! Subset of `charm.land/bubbletea/v2`: the Elm-style message/command
//! contract every docker-agent TUI component is written against, plus a
//! headless async [`Program`].
//!
//! - [`Msg`] is any `Send` value boxed as `dyn Any` (Go `tea.Msg` = `any`);
//!   match on it with `msg.downcast_ref::<T>()`.
//! - [`Cmd`] is an optional async thunk producing at most one `Msg` (Go
//!   `tea.Cmd` = `func() tea.Msg`). [`batch`] runs commands concurrently,
//!   [`sequence`] one after another, [`tick`] after a delay, [`raw`]
//!   carries a string for the terminal.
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
        f.write_str(if self.0.is_some() {
            "Cmd(some)"
        } else {
            "Cmd(none)"
        })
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

/// `tea.Sequence`. Like [`batch`], a single surviving command is returned
/// as is (Go `compactCmds`).
pub fn sequence(cmds: Vec<Cmd>) -> Cmd {
    let mut valid: Vec<Cmd> = cmds.into_iter().filter(|c| !c.is_none()).collect();
    match valid.len() {
        0 => Cmd::none(),
        1 => valid.pop().unwrap(),
        _ => Cmd::msg(SequenceMsg(valid)),
    }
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

/// `uv.UnknownOscEvent`: an OSC reply the input parser did not recognise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownOscMsg(pub String);

/// `tea.SuspendMsg`: the program is about to suspend (Ctrl+Z).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuspendMsg;

/// `tea.ResumeMsg`: the program resumed after a suspend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumeMsg;

/// `tea.Suspend`.
pub fn suspend() -> Cmd {
    Cmd::msg(SuspendMsg)
}

/// `tea.KeyboardEnhancementsMsg`: the terminal's reported key flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyboardEnhancementsMsg {
    pub flags: u32,
}

/// `tea.BackgroundColorMsg`: the terminal background polarity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackgroundColorMsg {
    pub dark: bool,
}

/// `uv.DarkColorSchemeEvent` / `uv.LightColorSchemeEvent` (DEC mode 2031).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorSchemeMsg {
    pub dark: bool,
}

/// `tea.RequestBackgroundColor`: OSC 11 query.
pub fn request_background_color() -> Cmd {
    raw("\x1b]11;?\x07")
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

/// `tea.RawMsg`: a string for the terminal printed without any
/// intermediate processing (Go `RawMsg{Msg any}`; the renderer
/// `fmt.Sprint`s it, the Rust subset carries the string directly).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawMsg {
    pub content: String,
}

/// `tea.Raw`: a command carrying a raw string for the terminal (escape
/// sequences, queries). The program forwards it to
/// [`ProgramOptions::on_raw`] and then to the model, like Go's event loop.
pub fn raw(content: impl Into<String>) -> Cmd {
    Cmd::msg(RawMsg {
        content: content.into(),
    })
}

/// `tea.SetClipboardMsg`: writes `content` to the terminal's system
/// clipboard (OSC 52). Produced by [`set_clipboard`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SetClipboardMsg(pub String);

/// `tea.SetClipboard`.
pub fn set_clipboard(content: impl Into<String>) -> Cmd {
    Cmd::msg(SetClipboardMsg(content.into()))
}

/// `tea.FocusMsg` / `tea.BlurMsg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusMsg;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlurMsg;

/// `tea.ProgressBarState` (terminal progress indicator, OSC 9;4). Go's
/// out-of-range states read back as `"Unknown"`; the enum makes those
/// unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ProgressBarState {
    #[default]
    None,
    Default,
    Error,
    Indeterminate,
    Warning,
}

impl ProgressBarState {
    /// `ProgressBarState.String`.
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Default => "Default",
            Self::Error => "Error",
            Self::Indeterminate => "Indeterminate",
            Self::Warning => "Warning",
        }
    }
}

/// `tea.ProgressBar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProgressBar {
    pub state: ProgressBarState,
    /// Clamped to 0..=100 by [`new_progress_bar`].
    pub value: i32,
}

/// `tea.NewProgressBar`: the value is clamped to 0..=100 (ignored for
/// [`ProgressBarState::None`] / [`ProgressBarState::Indeterminate`]).
pub fn new_progress_bar(state: ProgressBarState, value: i32) -> ProgressBar {
    ProgressBar {
        state,
        value: value.clamp(0, 100),
    }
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
