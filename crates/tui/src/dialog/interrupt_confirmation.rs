//! Port of `docker-agent/pkg/tui/dialog/interrupt_confirmation.go`.

use crate::core::layout::{Model, Sizeable};
use crate::tea::{Cmd, Msg};

use super::base::BaseDialog;
use super::common::dialog::Dialog;
use super::exit_confirmation::{
    new_confirmation_key_map, update_confirmation, view_confirmation, ConfirmationKeyMap,
};

/// `InterruptConfirmedMsg` is sent when the user confirms they want to
/// interrupt the current stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InterruptConfirmedMsg;

pub(crate) struct InterruptConfirmationDialog {
    base: BaseDialog,
    key_map: ConfirmationKeyMap,
}

/// `NewInterruptConfirmationDialog` creates a new interrupt confirmation
/// dialog.
pub fn new_interrupt_confirmation_dialog() -> Box<dyn Dialog> {
    Box::new(InterruptConfirmationDialog {
        base: BaseDialog::new(),
        key_map: new_confirmation_key_map(&["y", "Y"]),
    })
}

impl InterruptConfirmationDialog {
    fn update_dialog(&mut self, msg: Msg) -> Cmd {
        update_confirmation(&mut self.base, &self.key_map, &msg, InterruptConfirmedMsg)
    }

    fn view_dialog(&mut self) -> String {
        view_confirmation(&self.base, "Interrupt", "Stop the current response?")
    }
}

impl Sizeable for InterruptConfirmationDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for InterruptConfirmationDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.update_dialog(msg)
    }

    fn view(&mut self) -> String {
        self.view_dialog()
    }
}

impl Dialog for InterruptConfirmationDialog {
    fn position(&mut self) -> (i32, i32) {
        let view = self.view_dialog();
        self.base.center_dialog(&view)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
