//! Port of `docker-agent/pkg/tui/dialog/exit_confirmation.go`.

use crate::bubbles::key::{self, Binding};
use crate::core;
use crate::core::layout::{Model, Sizeable};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

use super::base::close_dialog_cmd;
use super::base::BaseDialog; // alias kept in sync with Go's root package
use super::common::base::style_with_width;
use super::common::dialog::{CloseDialogMsg, Dialog};

/// `ExitConfirmedMsg` is sent when the user confirms they want to exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExitConfirmedMsg;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ConfirmationKeyMap {
    pub(crate) yes: Binding,
    pub(crate) no: Binding,
    pub(crate) esc: Binding,
}

pub(crate) fn new_confirmation_key_map<S: AsRef<str>>(yes_keys: &[S]) -> ConfirmationKeyMap {
    ConfirmationKeyMap {
        yes: Binding::new().with_keys(yes_keys).with_help("Y", "yes"),
        no: Binding::new().with_keys(&["n", "N"]).with_help("N", "no"),
        esc: Binding::new()
            .with_keys(&["esc"])
            .with_help("Esc", "cancel"),
    }
}

pub(crate) struct ExitConfirmationDialog {
    base: BaseDialog,
    pub(crate) key_map: ConfirmationKeyMap,
}

/// `NewExitConfirmationDialog` creates a new exit confirmation dialog.
pub fn new_exit_confirmation_dialog() -> Box<dyn Dialog> {
    // Pressing the quit key again confirms exit.
    let quit_keys = core::get_keys().quit.keys().to_vec();
    let mut yes_keys = vec!["y".to_string(), "Y".to_string()];
    yes_keys.extend(quit_keys);
    Box::new(ExitConfirmationDialog {
        base: BaseDialog::new(),
        key_map: new_confirmation_key_map(&yes_keys),
    })
}

pub(crate) fn update_confirmation<C: std::any::Any + Send>(
    base: &mut BaseDialog,
    keys: &ConfirmationKeyMap,
    msg: &Msg,
    confirmed: C,
) -> Cmd {
    if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
        return base.set_size(ws.width as i32, ws.height as i32);
    }
    if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
        if key::matches(key, &[&keys.yes]) {
            return tea::sequence(vec![
                Cmd::msg(CloseDialogMsg::default()),
                Cmd::msg(confirmed),
            ]);
        }
        if key::matches(key, &[&keys.no]) || key::matches(key, &[&keys.esc]) {
            return close_dialog_cmd();
        }
    }
    Cmd::none()
}

pub(crate) fn view_confirmation(base: &BaseDialog, title: &str, question: &str) -> String {
    let dialog_width = base.compute_dialog_width(50, 30, 50);
    let content_width = base.content_width(dialog_width, 2);

    let mut content = super::base::Content::new(content_width);
    content
        .add_title(title)
        .add_separator()
        .add_space()
        .add_question(question)
        .add_space()
        .add_help_keys(&[
            "Y".to_string(),
            "yes".to_string(),
            "N".to_string(),
            "no".to_string(),
        ]);
    let content = content.build();

    let style =
        style_with_width(styles::current().dialog_style.clone(), dialog_width).padding(&[1, 2]);
    style.render(&content)
}

impl ExitConfirmationDialog {
    fn update_dialog(&mut self, msg: Msg) -> Cmd {
        update_confirmation(&mut self.base, &self.key_map, &msg, ExitConfirmedMsg)
    }

    fn view_dialog(&mut self) -> String {
        view_confirmation(&self.base, "Exit", "Do you want to exit?")
    }
}

impl Sizeable for ExitConfirmationDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for ExitConfirmationDialog {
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

impl Dialog for ExitConfirmationDialog {
    fn position(&mut self) -> (i32, i32) {
        let view = self.view_dialog();
        self.base.center_dialog(&view)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn is_exit_confirmation(&self) -> bool {
        true
    }
}
