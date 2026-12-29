//! Port of `pkg/tui/core/layout`: component contracts.

use std::any::Any;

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
pub trait Model: Sizeable + Send + Any {
    fn init(&mut self) -> Cmd;
    fn update(&mut self, msg: Msg) -> Cmd;
    fn view(&mut self) -> String;

    fn collapsed_view(&mut self) -> String {
        self.view()
    }

    fn expanded_view(&mut self) -> String {
        self.view()
    }

    fn stop_animation(&mut self) {}

    fn is_toggle_at(&self, _line: usize, _col: usize) -> bool {
        false
    }

    fn toggle_at(&mut self, _line: usize, _col: usize) {}

    fn take_animation_cmd(&mut self) -> Cmd {
        Cmd::none()
    }

    fn preview_lines(&mut self) -> Option<(Vec<String>, bool)> {
        None
    }

    fn reasoning_active(&self) -> bool {
        false
    }

    fn adopt_work_owner(&mut self, _owner: u64) {}

    fn release_work_owner(&mut self, _owner: u64) {}

    fn set_hovered(&mut self, _hovered: bool) {}

    fn set_selected(&mut self, _selected: bool) {}

    fn set_hovered_at(&mut self, _line: isize, _hovered: bool) -> bool {
        false
    }

    fn set_hovered_position_at(&mut self, line: isize, _col: isize, hovered: bool) -> bool {
        self.set_hovered_at(line, hovered)
    }

    fn wheel_at(&mut self, _line: usize, _col: usize, _delta: isize) -> bool {
        false
    }

    fn mouse_at(&mut self, _line: usize, _col: usize, _msg: Msg) -> (bool, Cmd) {
        (false, Cmd::none())
    }

    fn is_body_dragging(&self) -> bool {
        false
    }
}

/// Components with a simplified view for collapsed reasoning blocks.
pub trait CollapsedViewer {
    fn collapsed_view(&self) -> String;
}
