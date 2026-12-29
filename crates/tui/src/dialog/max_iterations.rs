//! Port of `docker-agent/pkg/tui/dialog/max_iterations.go`.

use ruagent_runtime::runtime::ResumeRequest;

use crate::core::layout::{Model, Sizeable};
use crate::dialog::toolconfirmation::RuntimeResumeMsg;
use crate::lipgloss;
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

use super::base::{
    default_confirm_key_map, handle_confirm_keys, handle_quit, BaseDialog, ConfirmKeyMap, Content,
};
use super::common::base::style_with_width;
use super::common::dialog::{CloseDialogMsg, Dialog};

const MAX_ITER_DIALOG_WIDTH_PERCENT: i32 = 60;
const MAX_ITER_DIALOG_MIN_WIDTH: i32 = 36;
const MAX_ITER_DIALOG_MAX_WIDTH: i32 = 84;

pub(crate) struct MaxIterationsDialog {
    base: BaseDialog,
    max_iterations: i32,
    key_map: ConfirmKeyMap,
}

/// `NewMaxIterationsDialog` creates a new max iterations confirmation dialog.
pub fn new_max_iterations_dialog(max_iterations: i32) -> Box<dyn Dialog> {
    Box::new(MaxIterationsDialog {
        base: BaseDialog::new(),
        max_iterations,
        key_map: default_confirm_key_map(),
    })
}

impl MaxIterationsDialog {
    fn update_dialog(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.base.set_size(ws.width as i32, ws.height as i32);
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(key);
            if !quit.is_none() {
                return quit;
            }
            let (handled, cmd) = handle_confirm_keys(
                key,
                &self.key_map,
                || {
                    tea::sequence(vec![
                        Cmd::msg(CloseDialogMsg::default()),
                        Cmd::msg(RuntimeResumeMsg {
                            request: ResumeRequest::approve(),
                        }),
                    ])
                },
                || {
                    tea::sequence(vec![
                        Cmd::msg(CloseDialogMsg::default()),
                        Cmd::msg(RuntimeResumeMsg {
                            request: ResumeRequest::reject(""),
                        }),
                    ])
                },
            );
            if handled {
                return cmd;
            }
        }
        Cmd::none()
    }

    fn view_dialog(&self) -> String {
        let st = styles::current();
        let dialog_width = self.base.compute_dialog_width(
            MAX_ITER_DIALOG_WIDTH_PERCENT,
            MAX_ITER_DIALOG_MIN_WIDTH,
            MAX_ITER_DIALOG_MAX_WIDTH,
        );
        let content_width =
            dialog_width - st.dialog_warning_style.get_horizontal_frame_size() as i32;

        let info_text = format!("Max Iterations: {}", self.max_iterations);
        let message_text =
            "The agent may be stuck in a loop. This can happen with smaller or less capable models.";
        let question_text = "Do you want to continue for 10 more iterations?";

        let info = st
            .dialog_content_style
            .render(&wrap_display_text(&info_text, content_width));
        let message = st
            .dialog_content_style
            .render(&wrap_display_text(message_text, content_width));
        let question = style_with_width(st.dialog_question_style.clone(), content_width)
            .render(&wrap_display_text(question_text, content_width));

        let mut content = Content::new(content_width);
        content
            .add_title("Maximum Iterations Reached")
            .add_separator()
            .add_content(&info)
            .add_space()
            .add_content(&message)
            .add_space()
            .add_content(&question)
            .add_space()
            .add_help_keys(&[
                "Y".to_string(),
                "yes".to_string(),
                "N".to_string(),
                "no".to_string(),
            ]);
        let rendered = content.build();

        style_with_width(st.dialog_warning_style.clone(), dialog_width).render(&rendered)
    }
}

/// `wrapDisplayText` wraps text based on display cell width.
pub(crate) fn wrap_display_text(text: &str, max_width: i32) -> String {
    if max_width <= 0 {
        return text.to_string();
    }
    let max_width = max_width as usize;
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut seen_word = false;
    for word in text.split_whitespace() {
        seen_word = true;
        if lipgloss::width(&current) == 0 {
            current = word.to_string();
            continue;
        }
        if lipgloss::width(&format!("{current} {word}")) <= max_width {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_string();
        }
    }
    if !seen_word {
        return text.to_string();
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines.join("\n")
}

impl Sizeable for MaxIterationsDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for MaxIterationsDialog {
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

impl Dialog for MaxIterationsDialog {
    fn position(&mut self) -> (i32, i32) {
        let view = self.view_dialog();
        self.base.center_dialog(&view)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
#[path = "max_iterations_test.rs"]
mod max_iterations_test;
