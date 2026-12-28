//! Port of `docker-agent/pkg/tui/dialog/common/base.go`.

use crate::bubbles::key::{self, Binding};
use crate::core;
use crate::core::layout::Sizeable;
use crate::lipgloss::{self, Position, Style};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg};

use super::dialog::center_position;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfirmKeyMap {
    pub yes: Binding,
    pub no: Binding,
}

pub fn default_confirm_key_map() -> ConfirmKeyMap {
    ConfirmKeyMap {
        yes: Binding::new().with_keys(&["y", "Y"]).with_help("Y", "yes"),
        no: Binding::new().with_keys(&["n", "N"]).with_help("N", "no"),
    }
}

/// `BaseDialog` holds size state and shared sizing/positioning helpers.
#[derive(Debug, Clone, Copy, Default)]
pub struct BaseDialog {
    pub width: i32,
    pub height: i32,
}

impl BaseDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_size(&mut self, width: i32, height: i32) -> Cmd {
        self.width = width;
        self.height = height;
        Cmd::none()
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn compute_dialog_width(&self, percent: i32, min_width: i32, max_width: i32) -> i32 {
        let mut width = self.width * percent / 100;
        if width < min_width {
            width = 20.max((self.width - 4).min(min_width));
        }
        if width > max_width {
            width = max_width.min(self.width - 4);
        }
        width
    }

    pub fn content_width(&self, dialog_width: i32, padding_x: i32) -> i32 {
        let frame_horizontal = (padding_x * 2) + 2;
        10.max(dialog_width - frame_horizontal)
    }

    pub fn center_dialog(&self, rendered_dialog: &str) -> (i32, i32) {
        let dialog_width = lipgloss::width(rendered_dialog) as i32;
        let dialog_height = lipgloss::height(rendered_dialog) as i32;
        center_position(self.width, self.height, dialog_width, dialog_height)
    }
}

impl Sizeable for BaseDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        BaseDialog::set_size(self, width as i32, height as i32)
    }
}

pub(crate) fn style_with_width(style: Style, width: i32) -> Style {
    if width > 0 {
        style.width(width as usize)
    } else {
        style
    }
}

/// `ContentStartRow`: absolute row where content starts inside a dialog.
pub fn content_start_row(dialog_row: i32, header_content: &str) -> i32 {
    let st = styles::current();
    let frame_top =
        st.dialog_style.get_border_top_size() as i32 + st.dialog_style.get_padding()[0] as i32;
    dialog_row + frame_top + lipgloss::height(header_content) as i32
}

/// `ContentEndRow`: absolute row of the last content line inside a dialog.
pub fn content_end_row(dialog_row: i32, dialog_height: i32) -> i32 {
    let st = styles::current();
    let frame_bottom =
        st.dialog_style.get_border_bottom_size() as i32 + st.dialog_style.get_padding()[2] as i32;
    dialog_row + dialog_height - 1 - frame_bottom
}

pub fn render_title(title: &str, content_width: i32, style: Style) -> String {
    style_with_width(style, content_width).render(title)
}

pub fn render_separator(content_width: i32) -> String {
    let separator_width = content_width.max(1) as usize;
    let st = styles::current();
    style_with_width(st.dialog_separator_style.clone(), content_width)
        .align(&[Position::Center])
        .render(&"─".repeat(separator_width))
}

pub fn render_group_separator(label: &str, content_width: i32) -> String {
    let prefix = format!("── {} ", label.trim());
    let dashes = (content_width - lipgloss::width(&prefix) as i32 - 2).max(0) as usize;
    styles::current()
        .muted_style
        .render(&format!("{prefix}{}", "─".repeat(dashes)))
}

pub fn render_help(text: &str, content_width: i32) -> String {
    let st = styles::current();
    style_with_width(st.dialog_help_style.clone(), content_width)
        .align(&[Position::Center])
        .render(text)
}

fn help_keys_line(bindings: &[String]) -> String {
    if bindings.is_empty() || bindings.len() % 2 != 0 {
        return String::new();
    }
    let st = styles::current();
    let mut parts = Vec::with_capacity(bindings.len() / 2);
    for i in (0..bindings.len()).step_by(2) {
        let key_part = st.highlight_white_style.render(&bindings[i]);
        let desc_part = st.secondary_style.render(&bindings[i + 1]);
        parts.push(format!("{key_part} {desc_part}"));
    }
    parts.join("  ")
}

pub fn render_help_keys(content_width: i32, bindings: &[String]) -> String {
    if bindings.is_empty() || bindings.len() % 2 != 0 {
        return String::new();
    }
    let st = styles::current();
    style_with_width(st.base_style.clone(), content_width)
        .align(&[Position::Center])
        .render(&help_keys_line(bindings))
}

pub fn help_keys_width(bindings: &[String]) -> i32 {
    lipgloss::width(&help_keys_line(bindings)) as i32
}

pub fn handle_quit(msg: &KeyPressMsg) -> Cmd {
    let keys = core::get_keys();
    if key::matches(msg, &[&keys.quit]) {
        tea::quit()
    } else {
        Cmd::none()
    }
}

/// Deviation: Go's callbacks return `(layout.Model, tea.Cmd)`; Rust's
/// `Model::update` mutates in place, so callbacks return only the command.
pub fn handle_confirm_keys<FYes, FNo>(
    msg: &KeyPressMsg,
    key_map: &ConfirmKeyMap,
    mut on_yes: FYes,
    mut on_no: FNo,
) -> (bool, Cmd)
where
    FYes: FnMut() -> Cmd,
    FNo: FnMut() -> Cmd,
{
    if key::matches(msg, &[&key_map.yes]) {
        (true, on_yes())
    } else if key::matches(msg, &[&key_map.no]) {
        (true, on_no())
    } else {
        (false, Cmd::none())
    }
}

/// `Content` builds dialog content with consistent spacing and styling.
#[derive(Debug, Clone, Default)]
pub struct Content {
    width: i32,
    parts: Vec<String>,
}

impl Content {
    pub fn new(content_width: i32) -> Self {
        Self {
            width: content_width,
            parts: Vec::new(),
        }
    }

    pub fn add_title(&mut self, title: &str) -> &mut Self {
        let style = styles::current().dialog_title_style.clone();
        self.parts.push(render_title(title, self.width, style));
        self
    }

    pub fn add_separator(&mut self) -> &mut Self {
        self.parts.push(render_separator(self.width));
        self
    }

    pub fn add_space(&mut self) -> &mut Self {
        self.parts.push(String::new());
        self
    }

    pub fn add_question(&mut self, question: &str) -> &mut Self {
        let style = style_with_width(styles::current().dialog_question_style.clone(), self.width);
        self.parts.push(style.render(question));
        self
    }

    pub fn add_content(&mut self, content: &str) -> &mut Self {
        self.parts.push(content.to_string());
        self
    }

    pub fn add_help_keys(&mut self, bindings: &[String]) -> &mut Self {
        self.parts.push(render_help_keys(self.width, bindings));
        self
    }

    pub fn add_help(&mut self, text: &str) -> &mut Self {
        self.parts.push(render_help(text, self.width));
        self
    }

    pub fn build(&self) -> String {
        let parts: Vec<&str> = self.parts.iter().map(String::as_str).collect();
        lipgloss::join_vertical(Position::Left, &parts)
    }
}
