//! Port of `docker-agent/pkg/tui/dialog/mcp_prompt_input.go`.

use std::any::Any;
use std::collections::HashMap;

use ruagent_runtime::runtime::mcp::{PromptArgument, PromptInfo};

use crate::bubbles::key::{self, Binding};
use crate::core::input::Text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, close_dialog_cmd, content_start_row, handle_quit, render_help_keys,
    render_separator, render_title, BaseDialog,
};
use crate::dialog::common::dialog::Dialog;
use crate::lipgloss::{self, Position};
use crate::messages::{MCPPromptMsg, ThemeChangedMsg};
use crate::styles;
use crate::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg,
};

#[derive(Debug, Clone)]
struct McpPromptInputKeyMap {
    up: Binding,
    down: Binding,
    enter: Binding,
    escape: Binding,
    tab: Binding,
}

impl Default for McpPromptInputKeyMap {
    fn default() -> Self {
        Self {
            up: Binding::new()
                .with_keys(&["up", "shift+tab"])
                .with_help("↑/shift+tab", "previous field"),
            down: Binding::new()
                .with_keys(&["down", "tab"])
                .with_help("↓/tab", "next field"),
            enter: Binding::new()
                .with_keys(&["enter"])
                .with_help("enter", "execute"),
            escape: Binding::new()
                .with_keys(&["esc"])
                .with_help("esc", "cancel"),
            tab: Binding::new()
                .with_keys(&["tab"])
                .with_help("tab", "next field"),
        }
    }
}

/// Dialog for collecting MCP prompt parameters (`MCPPromptInputDialog`).
pub struct McpPromptInputDialog {
    base: BaseDialog,
    prompt_name: String,
    prompt_info: PromptInfo,
    pub(crate) inputs: Vec<Text>,
    arguments: Vec<PromptArgument>,
    current_input: usize,
    key_map: McpPromptInputKeyMap,
}

/// Creates a new MCP prompt input dialog (`NewMCPPromptInputDialog`).
pub fn new_mcp_prompt_input_dialog(prompt_name: &str, prompt_info: PromptInfo) -> Box<dyn Dialog> {
    Box::new(McpPromptInputDialog::new_inner(prompt_name, prompt_info))
}

impl McpPromptInputDialog {
    pub(crate) fn new_inner(prompt_name: &str, prompt_info: PromptInfo) -> Self {
        let st = styles::current();
        let mut inputs = Vec::with_capacity(prompt_info.arguments.len());
        let mut arguments = Vec::with_capacity(prompt_info.arguments.len());

        for arg in &prompt_info.arguments {
            let mut ti = Text::new_text();
            ti.set_styles(st.dialog_input_style.clone());
            ti.placeholder = arg.description.clone();
            ti.char_limit = 500;
            ti.set_width(50);

            inputs.push(ti);
            arguments.push(arg.clone());
        }

        if let Some(first) = inputs.first_mut() {
            first.focus();
        }

        Self {
            base: BaseDialog::new(),
            prompt_name: prompt_name.to_string(),
            prompt_info,
            inputs,
            arguments,
            current_input: 0,
            key_map: McpPromptInputKeyMap::default(),
        }
    }

    #[allow(dead_code)] // used by tui.go cursor routing once ported
    pub fn cursor_input(&mut self) -> Option<&mut Text> {
        self.inputs.get_mut(self.current_input)
    }

    fn dimensions(&self) -> (i32, i32) {
        let dialog_width = (self.base.width() * 80 / 100).clamp(60, 120);
        let content_width =
            dialog_width - styles::current().dialog_style.get_horizontal_frame_size() as i32;
        (dialog_width, content_width)
    }

    fn handle_mouse_click(&mut self, msg: &MouseClickMsg) -> Cmd {
        if self.inputs.is_empty() {
            return Cmd::none();
        }

        let (dialog_row, _) = self.position();
        let (_, content_width) = self.dimensions();

        let st = styles::current();
        let title = render_title(
            &format!("MCP Prompt: {}", self.prompt_name),
            content_width,
            st.dialog_title_style.clone(),
        );
        let mut header_parts = vec![title];
        if !self.prompt_info.description.is_empty() {
            header_parts.push(String::new());
            header_parts.push(
                st.dialog_content_style
                    .clone()
                    .width(content_width.max(0) as usize)
                    .render(&self.prompt_info.description),
            );
        }
        header_parts.push(render_separator(content_width));
        let refs: Vec<&str> = header_parts.iter().map(String::as_str).collect();
        let mut y = content_start_row(dialog_row, &lipgloss::join_vertical(Position::Left, &refs));

        let click_y = msg.0.y;
        for i in 0..self.inputs.len() {
            if click_y == y || click_y == y + 1 {
                self.inputs[self.current_input].blur();
                self.current_input = i;
                self.inputs[self.current_input].focus();
                return Cmd::none();
            }
            y += 2;
            if i + 1 < self.inputs.len() {
                y += 1;
            }
        }

        Cmd::none()
    }
}

impl Sizeable for McpPromptInputDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for McpPromptInputDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.base.set_size(ws.width as i32, ws.height as i32);
        }
        if msg.is::<ThemeChangedMsg>() {
            let st = styles::current();
            for input in &mut self.inputs {
                input.set_styles(st.dialog_input_style.clone());
            }
            return Cmd::none();
        }
        if msg.is::<PasteMsg>() {
            if let Some(input) = self.inputs.get_mut(self.current_input) {
                return input.update(&msg);
            }
            return Cmd::none();
        }
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            if click.0.button == MouseButton::Left {
                return self.handle_mouse_click(click);
            }
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(k, &[&self.key_map.escape]) {
                return close_dialog_cmd();
            }
            if key::matches(k, &[&self.key_map.up]) {
                if self.current_input > 0 {
                    self.inputs[self.current_input].blur();
                    self.current_input -= 1;
                    self.inputs[self.current_input].focus();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.down, &self.key_map.tab]) {
                if self.current_input + 1 < self.inputs.len() {
                    self.inputs[self.current_input].blur();
                    self.current_input += 1;
                    self.inputs[self.current_input].focus();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.enter]) {
                let mut arguments = HashMap::new();
                for (i, input) in self.inputs.iter().enumerate() {
                    arguments.insert(
                        self.arguments[i].name.clone(),
                        input.value().trim().to_string(),
                    );
                }
                let all_filled = self
                    .arguments
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| !arg.required || !self.inputs[i].value().trim().is_empty());
                if all_filled {
                    return tea::sequence(vec![
                        close_dialog_cmd(),
                        Cmd::msg(MCPPromptMsg {
                            prompt_name: self.prompt_name.clone(),
                            arguments,
                        }),
                    ]);
                }
                return Cmd::none();
            }
            if let Some(input) = self.inputs.get_mut(self.current_input) {
                return input.update(&msg);
            }
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, content_width) = self.dimensions();
        let st = styles::current();

        let title = render_title(
            &format!("MCP Prompt: {}", self.prompt_name),
            content_width,
            st.dialog_title_style.clone(),
        );
        let description = if self.prompt_info.description.is_empty() {
            String::new()
        } else {
            st.dialog_content_style
                .clone()
                .width(content_width.max(0) as usize)
                .render(&self.prompt_info.description)
        };
        let separator = render_separator(content_width);

        let mut inputs_list = Vec::new();
        if self.inputs.is_empty() {
            inputs_list.push(
                st.dialog_content_style
                    .clone()
                    .italic(true)
                    .align(&[Position::Center])
                    .width(content_width.max(0) as usize)
                    .render("No required parameters"),
            );
        } else {
            let num_inputs = self.inputs.len();
            for i in 0..num_inputs {
                let arg = &self.arguments[i];
                let mut label = arg.name.clone();
                if arg.required {
                    label.push_str(" *");
                }
                let mut label_style = st.dialog_content_style.clone();
                if i == self.current_input {
                    label_style = label_style.bold(true);
                }
                inputs_list.push(label_style.render(&label));
                self.inputs[i].set_width(content_width.max(0) as usize);
                inputs_list.push(self.inputs[i].view());

                if i + 1 < num_inputs {
                    inputs_list.push(String::new());
                }
            }
        }

        let keys: Vec<String> = ["↑/↓", "navigate", "enter", "execute", "esc", "cancel"]
            .into_iter()
            .map(String::from)
            .collect();
        let help = render_help_keys(content_width, &keys);

        let mut parts = vec![title];
        if !description.is_empty() {
            parts.push(String::new());
            parts.push(description);
        }
        parts.push(separator);
        parts.extend(inputs_list);
        parts.push(String::new());
        parts.push(help);

        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        st.dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&lipgloss::join_vertical(Position::Left, &refs))
    }
}

impl Dialog for McpPromptInputDialog {
    fn position(&mut self) -> (i32, i32) {
        let dialog_width = (self.base.width() * 80 / 100).clamp(60, 120);
        let dialog_height = 15 + self.inputs.len() as i32 * 3;
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            dialog_height,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
