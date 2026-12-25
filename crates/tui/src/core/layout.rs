//! Port of `pkg/tui/core/layout`: component contracts.

use crate::bubbles::help::KeyMap;
use crate::bubbles::key::Binding;
use crate::tea::{Cmd, Msg};

/// Components that can be resized.
pub trait Sizeable {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd;
}

/// Components that can receive focus.
pub trait Focusable {
    fn focus(&mut self) -> Cmd;
    fn blur(&mut self) -> Cmd;
}

pub trait Positionable {
    fn set_position(&mut self, x: i32, y: i32) -> Cmd;
}

/// Components that provide help information.
pub trait Help {
    fn bindings(&self) -> Vec<Binding>;
    fn help(&self) -> Box<dyn KeyMap>;
}

/// Base interface of TUI components (Go `layout.Model`). Update mutates in
/// place; `view` renders an ANSI string.
pub trait Model: Sizeable + Send {
    fn init(&mut self) -> Cmd;
    fn update(&mut self, msg: Msg) -> Cmd;
    fn view(&mut self) -> String;
}

/// Components with a simplified view for collapsed reasoning blocks.
pub trait CollapsedViewer {
    fn collapsed_view(&self) -> String;
}
