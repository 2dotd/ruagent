//! Port of `docker-agent/pkg/tui/dialog/command_palette.go`.

use std::any::Any;

use crate::bubbles::key;
use crate::commands::{Category, Item};
use crate::components::scrollview;
use crate::components::toolcommon::truncate_text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{close_dialog_cmd, handle_quit, new_content};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::picker::{GroupedList, PickerCore, PickerLayout};
use crate::lipgloss;
use crate::messages::ThemeChangedMsg;
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg};

const COMMAND_QUERY_NO_MATCH: i32 = 1 << 30;

const COMMAND_PALETTE_LAYOUT: PickerLayout = PickerLayout {
    width_percent: 80,
    min_width: 50,
    max_width: 120,
    height_percent: 70,
    max_height: 30,
    list_overhead: 8,
    list_start_offset: 6,
};

/// Command palette dialog (`commandPaletteDialog`).
pub(crate) struct CommandPaletteDialog {
    pub(crate) core: PickerCore,
    categories: Vec<Category>,
    pub(crate) filtered: Vec<Item>,
}

/// Creates a new command palette dialog (`NewCommandPaletteDialog`).
pub fn new_command_palette_dialog(categories: Vec<Category>) -> Box<dyn Dialog> {
    let mut d = CommandPaletteDialog {
        core: PickerCore::new(COMMAND_PALETTE_LAYOUT, "Type to search commands…"),
        categories,
        filtered: Vec::new(),
    };
    d.core.text_input.char_limit = 100;
    d.filter_commands();
    Box::new(d)
}

/// Reports whether `d` is the command palette dialog (`IsCommandPalette`).
pub fn is_command_palette(d: &mut dyn Dialog) -> bool {
    d.is_command_palette()
}

impl CommandPaletteDialog {
    fn execute_selected(&self) -> Cmd {
        let Some(selected_cmd) = self.filtered.get(self.core.selected) else {
            return Cmd::none();
        };
        let mut cmds = vec![close_dialog_cmd()];
        if let Some(exec) = &selected_cmd.execute {
            cmds.push(exec(""));
        }
        tea::sequence(cmds)
    }

    pub(crate) fn filter_commands(&mut self) {
        let query = self.core.text_input.value().trim().to_lowercase();

        self.filtered.clear();
        for cat in &self.categories {
            for cmd in &cat.commands {
                if query.is_empty() || command_query_score(cmd, &query) < COMMAND_QUERY_NO_MATCH {
                    self.filtered.push(cmd.clone());
                }
            }
        }
        if !query.is_empty() {
            self.filtered
                .sort_by_key(|item| command_query_score(item, &query));
        }

        if query.is_empty() || self.core.selected >= self.filtered.len() {
            self.core.selected = 0;
        }
        self.core.scrollview.set_scroll_offset(0);
    }

    fn build_list(&self, content_width: i32) -> GroupedList {
        let mut gl = GroupedList::new();
        let mut last_category: Option<&str> = None;

        for (i, cmd) in self.filtered.iter().enumerate() {
            if last_category != Some(cmd.category.as_str()) {
                if last_category.is_some() {
                    gl.add_non_item(String::new());
                }
                gl.add_non_item(self.render_category_header(&cmd.category, content_width));
                last_category = Some(cmd.category.as_str());
            }
            gl.add_item(self.render_command(cmd, i == self.core.selected, content_width));
        }

        gl
    }

    fn render_category_header(&self, category: &str, content_width: i32) -> String {
        if content_width <= 0 {
            return category.to_string();
        }
        styles::current()
            .palette_category_style
            .clone()
            .margin_top(0)
            .render(category)
    }

    #[cfg(test)]
    pub(crate) fn find_selected_line(&self) -> usize {
        self.build_list(0).line_for_item(self.core.selected)
    }

    #[cfg(test)]
    pub(crate) fn build_lines(&self, content_width: i32) -> (Vec<String>, Vec<Option<usize>>) {
        let gl = self.build_list(content_width);
        let map = gl.line_to_item().to_vec();
        (gl.into_lines(), map)
    }

    fn render_command(&self, cmd: &Item, selected: bool, content_width: i32) -> String {
        if content_width <= 0 {
            return String::new();
        }

        let st = styles::current();
        let (action_style, desc_style) = if selected {
            (
                &st.palette_selected_action_style,
                &st.palette_selected_desc_style,
            )
        } else {
            (
                &st.palette_unselected_action_style,
                &st.palette_unselected_desc_style,
            )
        };

        let label = format!(" {}", cmd.label);
        let content = action_style.render(&label);
        if cmd.description.is_empty() {
            return content;
        }

        const SEPARATOR: &str = " • ";
        let available_width =
            content_width - lipgloss::width(&content) as i32 - lipgloss::width(SEPARATOR) as i32;
        if available_width <= 0 {
            return content;
        }
        format!(
            "{content}{}",
            desc_style.render(&format!(
                "{SEPARATOR}{}",
                truncate_text(&cmd.description, available_width as isize)
            ))
        )
    }
}

fn command_query_score(cmd: &Item, query: &str) -> i32 {
    let label = cmd.label.to_lowercase();
    let description = cmd.description.to_lowercase();
    let slash_command = cmd.slash_command.to_lowercase();
    let trimmed_slash = slash_command.strip_prefix('/').unwrap_or(&slash_command);

    command_field_query_score(&label, query, 0)
        .min(command_field_query_score(&slash_command, query, 100))
        .min(command_field_query_score(trimmed_slash, query, 100))
        .min(command_field_query_score(&description, query, 1000))
}

fn command_field_query_score(value: &str, query: &str, base: i32) -> i32 {
    if value.is_empty() {
        return COMMAND_QUERY_NO_MATCH;
    }
    if value == query {
        return base;
    }
    if value.starts_with(query) {
        return base + 10;
    }
    let Some(index) = value.find(query) else {
        return COMMAND_QUERY_NO_MATCH;
    };
    if is_command_query_word_start(value, index) {
        base + 100 + index as i32
    } else {
        base + 200 + index as i32
    }
}

fn is_command_query_word_start(value: &str, index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let Some(previous) = value[..index].chars().next_back() else {
        return true;
    };
    matches!(previous, ' ' | '-' | '_' | '/' | '.')
        || previous.is_whitespace()
        || previous.is_ascii_punctuation()
}

impl Sizeable for CommandPaletteDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.core.set_size(width, height)
    }
}

impl Model for CommandPaletteDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.core.scrollview.update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<ThemeChangedMsg>() {
            self.core.refresh_input_styles();
            return Cmd::none();
        }
        if msg.is::<PasteMsg>() {
            let cmd = self.core.update_input(&msg);
            self.filter_commands();
            return cmd;
        }
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            let gl = self.build_list(0);
            let (dbl, _) = self
                .core
                .handle_list_click(click, Some(&|line| gl.item_for_line(line)));
            if dbl {
                return self.execute_selected();
            }
            return Cmd::none();
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(key);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(key, &[&self.core.key_map.escape]) {
                return close_dialog_cmd();
            }
            if key::matches(key, &[&self.core.key_map.up]) {
                let gl = self.build_list(0);
                let len = self.filtered.len();
                self.core
                    .navigate(-1, len, Some(&|idx| gl.line_for_item(idx)));
                return Cmd::none();
            }
            if key::matches(key, &[&self.core.key_map.down]) {
                let gl = self.build_list(0);
                let len = self.filtered.len();
                self.core
                    .navigate(1, len, Some(&|idx| gl.line_for_item(idx)));
                return Cmd::none();
            }
            if key::matches(key, &[&self.core.key_map.enter]) {
                return self.execute_selected();
            }
            let cmd = self.core.update_input(&msg);
            self.filter_commands();
            return cmd;
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, _, content_width) = self.core.dialog_size();
        self.core
            .text_input
            .set_width(content_width.max(0) as usize);

        let gl = self.build_list(content_width);
        self.core.update_scrollview_position();
        let len = gl.lines().len();
        self.core.scrollview.set_content(gl.into_lines(), len);

        let scrollable_content = if self.filtered.is_empty() {
            self.core
                .render_empty_state("No commands found", content_width)
        } else {
            self.core.scrollview.view()
        };

        let mut content = new_content(self.core.region_width(content_width));
        content
            .add_title("Commands")
            .add_space()
            .add_content(&self.core.text_input.view())
            .add_separator()
            .add_content(&scrollable_content)
            .add_space();
        let keys: Vec<String> = ["↑/↓", "navigate", "enter", "execute", "esc", "close"]
            .into_iter()
            .map(String::from)
            .collect();
        content.add_help_keys(&keys);

        styles::current()
            .dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for CommandPaletteDialog {
    fn position(&mut self) -> (i32, i32) {
        self.core.position()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn is_command_palette(&self) -> bool {
        true
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.core.scrollview)
    }
}

#[cfg(test)]
#[path = "command_palette_test.rs"]
mod command_palette_test;
