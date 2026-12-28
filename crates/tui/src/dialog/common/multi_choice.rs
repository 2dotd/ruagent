//! Port of `docker-agent/pkg/tui/dialog/common/multi_choice.go`.

use crate::bubbles::key::{self, Binding};
use crate::core::input::Text;
use crate::core::layout::{Model, Sizeable};
use crate::lipgloss;
use crate::messages::ThemeChangedMsg;
use crate::styles;
use crate::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg,
};

use super::base::{handle_quit, render_separator, style_with_width, BaseDialog};
use super::dialog::{center_position, Dialog};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MultiChoiceOption {
    pub id: String,
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MultiChoiceResult {
    pub option_id: String,
    pub value: String,
    pub is_custom: bool,
    pub is_skipped: bool,
    pub is_cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MultiChoiceResultMsg {
    pub dialog_id: String,
    pub result: MultiChoiceResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MultiChoiceConfig {
    pub dialog_id: String,
    pub title: String,
    pub options: Vec<MultiChoiceOption>,
    pub allow_custom: bool,
    pub allow_secondary: bool,
    pub secondary_label: String,
    pub primary_label: String,
    pub custom_placeholder: String,
}

pub(crate) const SELECTION_NONE: i32 = -1;
pub(crate) const SELECTION_CUSTOM: i32 = -2;

const MULTI_CHOICE_MIN_DIALOG_WIDTH: i32 = 70;
const MULTI_CHOICE_MAX_DIALOG_WIDTH: i32 = 85;
const MULTI_CHOICE_SCREEN_WIDTH_FACTOR: i32 = 90;
const MULTI_CHOICE_MIN_LABEL_WIDTH: i32 = 10;
const MULTI_CHOICE_BUTTON_SPACING: i32 = 2;
const MULTI_CHOICE_MIN_HELP_SPACING: i32 = 2;

pub(crate) fn index_to_display_num(idx: usize) -> usize {
    if idx == 9 {
        0
    } else {
        idx + 1
    }
}

pub(crate) fn format_key_range(num_options: usize) -> String {
    if num_options >= 10 {
        "0-9".to_string()
    } else if num_options == 1 {
        "1".to_string()
    } else {
        format!("1-{num_options}")
    }
}

#[derive(Debug, Clone, Copy)]
struct ClickableRange {
    start_row: i32,
    end_row: i32,
    selection: i32,
}

#[derive(Debug, Clone)]
struct MultiChoiceKeyMap {
    enter: Binding,
    escape: Binding,
    up: Binding,
    down: Binding,
    tab: Binding,
}

fn default_multi_choice_key_map() -> MultiChoiceKeyMap {
    MultiChoiceKeyMap {
        enter: Binding::new().with_keys(&["enter"]),
        escape: Binding::new().with_keys(&["esc"]),
        up: Binding::new().with_keys(&["up"]),
        down: Binding::new().with_keys(&["down"]),
        tab: Binding::new().with_keys(&["tab"]),
    }
}

pub(crate) struct MultiChoiceDialog {
    base: BaseDialog,
    config: MultiChoiceConfig,
    selected: i32,
    pub(crate) custom_input: Text,
    key_map: MultiChoiceKeyMap,
    clickables: Vec<ClickableRange>,
    content_abs_row: i32,
    content_abs_col: i32,
    secondary_btn_col: i32,
    secondary_btn_width: i32,
    primary_btn_col: i32,
    primary_btn_width: i32,
    btn_row: i32,
    tab_override: bool,
}

pub fn new_multi_choice_dialog(config: MultiChoiceConfig) -> Box<dyn Dialog> {
    Box::new(new_multi_choice_dialog_inner(config))
}

pub(crate) fn new_multi_choice_dialog_inner(config: MultiChoiceConfig) -> MultiChoiceDialog {
    let mut config = config;
    if config.secondary_label.is_empty() {
        config.secondary_label = "Skip".to_string();
    }
    if config.primary_label.is_empty() {
        config.primary_label = "Continue".to_string();
    }
    if config.custom_placeholder.is_empty() {
        config.custom_placeholder = "Other...".to_string();
    }

    let mut ti = Text::new_text();
    ti.set_styles(styles::current().dialog_input_style.clone());
    ti.placeholder = config.custom_placeholder.clone();
    ti.char_limit = 500;
    ti.set_width(50);
    ti.prompt = String::new();

    MultiChoiceDialog {
        base: BaseDialog::new(),
        config,
        selected: SELECTION_NONE,
        custom_input: ti,
        key_map: default_multi_choice_key_map(),
        clickables: Vec::new(),
        content_abs_row: 0,
        content_abs_col: 0,
        secondary_btn_col: 0,
        secondary_btn_width: 0,
        primary_btn_col: 0,
        primary_btn_width: 0,
        btn_row: 0,
        tab_override: false,
    }
}

impl MultiChoiceDialog {
    fn has_selection(&self) -> bool {
        if self.selected >= 0 {
            return true;
        }
        self.selected == SELECTION_CUSTOM && !self.custom_input.value().trim().is_empty()
    }

    fn is_secondary_default(&self) -> bool {
        let natural_default = !self.has_selection();
        if self.tab_override {
            !natural_default
        } else {
            natural_default
        }
    }

    fn render_number_box(&self, num: i32) -> (String, i32) {
        let num_style = styles::current()
            .dialog_content_style
            .clone()
            .foreground(styles::current().text_muted);
        let rendered = num_style.padding(&[0, 1]).render(&num.to_string());
        let width = lipgloss::width(&rendered) as i32;
        (rendered, width)
    }

    fn compute_help_and_buttons_width(&self) -> i32 {
        let st = styles::current();
        let help_style = st.dialog_help_style.clone();
        let key_style = help_style.clone().foreground(st.text_secondary);

        let mut num_options = self.config.options.len();
        if self.config.allow_custom {
            num_options += 1;
        }

        let mut help_parts = vec![format!(
            "{} {}",
            key_style.render("Esc"),
            help_style.render("cancel")
        )];
        if num_options > 0 {
            help_parts.push(format!(
                "{} {}",
                key_style.render(&format!("↑/↓ {}", format_key_range(num_options))),
                help_style.render("select")
            ));
        } else {
            help_parts.push(format!(
                "{} {}",
                key_style.render("↑/↓"),
                help_style.render("navigate")
            ));
        }
        let help_text = help_parts.join("  ");
        let help_width = lipgloss::width(&help_text) as i32;

        let btn_style = lipgloss::new_style().padding(&[0, 2]);
        let secondary_btn = btn_style.render(&format!("{} ↵", self.config.secondary_label));
        let primary_btn = btn_style.render(&format!("{} ↵", self.config.primary_label));
        let btn_width = lipgloss::width(&secondary_btn) as i32
            + MULTI_CHOICE_BUTTON_SPACING
            + lipgloss::width(&primary_btn) as i32;

        help_width + MULTI_CHOICE_MIN_HELP_SPACING + btn_width
    }

    fn compute_dialog_width(&self) -> i32 {
        let frame_width = styles::current().dialog_style.get_horizontal_frame_size() as i32;
        let (_, num_box_width) = self.render_number_box(9);

        let mut max_content_width = 0;
        let title_width = lipgloss::width(&self.config.title) as i32;
        if title_width > max_content_width {
            max_content_width = title_width;
        }
        for opt in &self.config.options {
            let opt_width = num_box_width + 1 + lipgloss::width(&opt.label) as i32;
            if opt_width > max_content_width {
                max_content_width = opt_width;
            }
        }
        if self.config.allow_custom {
            let custom_width =
                num_box_width + 1 + lipgloss::width(&self.config.custom_placeholder) as i32 + 1;
            if custom_width > max_content_width {
                max_content_width = custom_width;
            }
        }
        let help_and_btn_width = self.compute_help_and_buttons_width();
        if help_and_btn_width > max_content_width {
            max_content_width = help_and_btn_width;
        }

        let mut dialog_width = (max_content_width + frame_width)
            .clamp(MULTI_CHOICE_MIN_DIALOG_WIDTH, MULTI_CHOICE_MAX_DIALOG_WIDTH);
        let screen_limit = self.base.width * MULTI_CHOICE_SCREEN_WIDTH_FACTOR / 100;
        if dialog_width > screen_limit && screen_limit > MULTI_CHOICE_MIN_DIALOG_WIDTH {
            dialog_width = screen_limit;
        }
        dialog_width
    }

    fn update_dialog(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return Sizeable::set_size(self, ws.width, ws.height);
        }
        if msg.is::<ThemeChangedMsg>() {
            self.custom_input
                .set_styles(styles::current().dialog_input_style.clone());
            return Cmd::none();
        }
        if msg.downcast_ref::<PasteMsg>().is_some() {
            if self.selected == SELECTION_CUSTOM {
                return self.custom_input.update(&msg);
            }
            if self.config.allow_custom {
                self.selected = SELECTION_CUSTOM;
                let _ = self.custom_input.focus();
                return self.custom_input.update(&msg);
            }
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            return self.handle_key_press(&msg, k);
        }
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            if click.0.button == MouseButton::Left {
                return self.handle_mouse_click(click.0.x, click.0.y);
            }
        }
        Cmd::none()
    }

    fn handle_key_press(&mut self, msg: &Msg, key_msg: &KeyPressMsg) -> Cmd {
        let key_str = key_msg.to_string();

        if self.selected == SELECTION_CUSTOM {
            if key::matches(key_msg, &[&self.key_map.escape]) {
                return self.send_result(MultiChoiceResult {
                    is_cancelled: true,
                    ..Default::default()
                });
            }
            if key::matches(key_msg, &[&self.key_map.enter]) {
                return self.submit_default();
            }
            if key::matches(key_msg, &[&self.key_map.up]) {
                self.select_previous();
                return Cmd::none();
            }
            if key::matches(key_msg, &[&self.key_map.down]) {
                self.select_next();
                return Cmd::none();
            }
            if key::matches(key_msg, &[&self.key_map.tab]) {
                self.tab_override = !self.tab_override;
                return Cmd::none();
            }
            return self.custom_input.update(msg);
        }

        let chars: Vec<char> = key_str.chars().collect();
        if chars.len() == 1 && chars[0].is_ascii_digit() {
            let opt_idx: usize = if chars[0] == '0' {
                9
            } else {
                (chars[0] as u8 - b'1') as usize
            };
            if opt_idx < self.config.options.len() {
                self.selected = opt_idx as i32;
                self.custom_input.blur();
                return Cmd::none();
            }
            if self.config.allow_custom && opt_idx == self.config.options.len() {
                self.selected = SELECTION_CUSTOM;
                let _ = self.custom_input.focus();
                return Cmd::none();
            }
        }

        if key::matches(key_msg, &[&self.key_map.escape]) {
            return self.send_result(MultiChoiceResult {
                is_cancelled: true,
                ..Default::default()
            });
        }
        if key::matches(key_msg, &[&self.key_map.enter]) {
            return self.submit_default();
        }
        if key::matches(key_msg, &[&self.key_map.up]) {
            self.select_previous();
            return Cmd::none();
        }
        if key::matches(key_msg, &[&self.key_map.down]) {
            self.select_next();
            return Cmd::none();
        }
        if key::matches(key_msg, &[&self.key_map.tab]) {
            self.tab_override = !self.tab_override;
            return Cmd::none();
        }

        if self.config.allow_custom
            && (chars.len() == 1 || key_str == "backspace" || key_str == "delete")
        {
            self.selected = SELECTION_CUSTOM;
            let _ = self.custom_input.focus();
            return self.custom_input.update(msg);
        }
        Cmd::none()
    }

    fn select_previous(&mut self) {
        if self.selected == SELECTION_NONE {
            if self.config.allow_custom {
                self.selected = SELECTION_CUSTOM;
            } else if !self.config.options.is_empty() {
                self.selected = (self.config.options.len() - 1) as i32;
            }
        } else if self.selected == SELECTION_CUSTOM {
            if !self.config.options.is_empty() {
                self.selected = (self.config.options.len() - 1) as i32;
            } else {
                self.selected = SELECTION_NONE;
            }
        } else if self.selected > 0 {
            self.selected -= 1;
        } else {
            self.selected = SELECTION_NONE;
        }
        self.update_focus();
    }

    fn select_next(&mut self) {
        let max_opt = self.config.options.len() as i32 - 1;
        if self.selected == SELECTION_NONE {
            if !self.config.options.is_empty() {
                self.selected = 0;
            } else if self.config.allow_custom {
                self.selected = SELECTION_CUSTOM;
            }
        } else if self.selected == SELECTION_CUSTOM {
            self.selected = SELECTION_NONE;
        } else if self.selected < max_opt {
            self.selected += 1;
        } else if self.config.allow_custom {
            self.selected = SELECTION_CUSTOM;
        } else {
            self.selected = SELECTION_NONE;
        }
        self.update_focus();
    }

    fn update_focus(&mut self) {
        if self.selected == SELECTION_CUSTOM {
            let _ = self.custom_input.focus();
        } else {
            self.custom_input.blur();
        }
    }

    fn submit_default(&mut self) -> Cmd {
        if self.is_secondary_default() {
            self.submit_secondary()
        } else {
            self.submit_primary()
        }
    }

    fn submit_secondary(&mut self) -> Cmd {
        if !self.config.allow_secondary {
            return Cmd::none();
        }
        self.send_result(MultiChoiceResult {
            option_id: "skip".to_string(),
            is_skipped: true,
            ..Default::default()
        })
    }

    fn submit_primary(&mut self) -> Cmd {
        if self.selected == SELECTION_NONE {
            if self.config.allow_secondary {
                return self.submit_secondary();
            }
            return Cmd::none();
        }
        if self.selected == SELECTION_CUSTOM {
            let value = self.custom_input.value().trim().to_string();
            if value.is_empty() {
                if self.config.allow_secondary {
                    return self.submit_secondary();
                }
                return Cmd::none();
            }
            return self.send_result(MultiChoiceResult {
                option_id: "custom".to_string(),
                value,
                is_custom: true,
                ..Default::default()
            });
        }
        if self.selected >= 0 && (self.selected as usize) < self.config.options.len() {
            let opt = &self.config.options[self.selected as usize];
            let result = MultiChoiceResult {
                option_id: opt.id.clone(),
                value: opt.value.clone(),
                ..Default::default()
            };
            return self.send_result(result);
        }
        Cmd::none()
    }

    fn handle_mouse_click(&mut self, x: i32, y: i32) -> Cmd {
        let rel_y = y - self.content_abs_row;
        let rel_x = x - self.content_abs_col;

        if rel_y == self.btn_row {
            if rel_x >= self.secondary_btn_col
                && rel_x < self.secondary_btn_col + self.secondary_btn_width
            {
                return self.submit_secondary();
            }
            if rel_x >= self.primary_btn_col
                && rel_x < self.primary_btn_col + self.primary_btn_width
            {
                return self.submit_primary();
            }
        }

        let clickables = self.clickables.clone();
        for area in clickables {
            if rel_y >= area.start_row && rel_y <= area.end_row {
                if self.selected == area.selection {
                    self.selected = SELECTION_NONE;
                } else {
                    self.selected = area.selection;
                }
                self.update_focus();
                return Cmd::none();
            }
        }
        Cmd::none()
    }

    fn send_result(&self, result: MultiChoiceResult) -> Cmd {
        tea::sequence(vec![
            Cmd::msg(super::dialog::CloseDialogMsg::default()),
            Cmd::msg(MultiChoiceResultMsg {
                dialog_id: self.config.dialog_id.clone(),
                result,
            }),
        ])
    }

    fn view_dialog(&mut self) -> String {
        let dialog_width = self.compute_dialog_width();
        let content_width = self.base.content_width(dialog_width, 2);
        let mut content = super::base::Content::new(content_width);
        content.add_title(&self.config.title);
        content.add_separator();

        self.clickables.clear();
        let mut row_idx = 0;

        for i in 0..self.config.options.len() {
            let is_selected = self.selected == i as i32;
            let display_num = index_to_display_num(i) as i32;
            let label = self.config.options[i].label.clone();
            let line = self.render_option(display_num, &label, is_selected, content_width);
            content.add_content(&line);
            let line_height = lipgloss::height(&line) as i32;
            self.clickables.push(ClickableRange {
                start_row: row_idx,
                end_row: row_idx + line_height - 1,
                selection: i as i32,
            });
            row_idx += line_height;
        }

        if self.config.allow_custom {
            let is_selected = self.selected == SELECTION_CUSTOM;
            let custom_line = self.render_custom_option(is_selected, content_width);
            content.add_content(&custom_line);
            let line_height = lipgloss::height(&custom_line) as i32;
            self.clickables.push(ClickableRange {
                start_row: row_idx,
                end_row: row_idx + line_height - 1,
                selection: SELECTION_CUSTOM,
            });
            row_idx += line_height;
        }

        content.add_space();
        row_idx += 1;
        content.add_space();
        row_idx += 1;

        let help_and_buttons = self.render_help_and_buttons(content_width);
        content.add_content(&help_and_buttons);
        self.btn_row = row_idx;

        styles::current()
            .dialog_style
            .clone()
            .width(dialog_width as usize)
            .render(&content.build())
    }

    fn render_option(
        &self,
        num: i32,
        label: &str,
        is_selected: bool,
        content_width: i32,
    ) -> String {
        let has_any_selection = self.has_selection();
        let is_faded = has_any_selection && !is_selected;
        let st = styles::current();

        let num_style = st.dialog_content_style.clone().foreground(st.text_muted);
        let label_style = st.dialog_content_style.clone().foreground(st.text_primary);
        let selected_num_style = st
            .dialog_content_style
            .clone()
            .foreground(st.background)
            .background(st.accent)
            .bold(true);
        let selected_label_style = st.dialog_content_style.clone().foreground(st.text_primary);
        let faded_num_style = st
            .dialog_content_style
            .clone()
            .foreground(st.text_muted_gray);
        let faded_label_style = st
            .dialog_content_style
            .clone()
            .foreground(st.text_secondary);

        let num_str = num.to_string();
        let num_box = if is_selected {
            selected_num_style.padding(&[0, 1]).render(&num_str)
        } else if is_faded {
            faded_num_style.padding(&[0, 1]).render(&num_str)
        } else {
            num_style.padding(&[0, 1]).render(&num_str)
        };
        let num_box_width = lipgloss::width(&num_box) as i32;

        let label_width = (content_width - num_box_width - 1).max(MULTI_CHOICE_MIN_LABEL_WIDTH);
        let label_rendered = if is_selected {
            style_with_width(selected_label_style, label_width).render(label)
        } else if is_faded {
            style_with_width(faded_label_style, label_width).render(label)
        } else {
            style_with_width(label_style, label_width).render(label)
        };

        format!("{num_box} {label_rendered}")
    }

    fn render_custom_option(&mut self, is_selected: bool, content_width: i32) -> String {
        let has_any_selection = self.has_selection();
        let is_faded = has_any_selection && !is_selected;
        let st = styles::current();

        let num_style = st.dialog_content_style.clone().foreground(st.text_muted);
        let selected_num_style = st
            .dialog_content_style
            .clone()
            .foreground(st.background)
            .background(st.accent)
            .bold(true);
        let faded_num_style = st
            .dialog_content_style
            .clone()
            .foreground(st.text_muted_gray);

        let display_num = index_to_display_num(self.config.options.len()) as i32;
        let num_str = display_num.to_string();
        let num_box = if is_selected {
            selected_num_style.padding(&[0, 1]).render(&num_str)
        } else if is_faded {
            faded_num_style.padding(&[0, 1]).render(&num_str)
        } else {
            num_style.padding(&[0, 1]).render(&num_str)
        };
        let num_box_width = lipgloss::width(&num_box) as i32;

        let available_width = (content_width - num_box_width - 2).max(MULTI_CHOICE_MIN_LABEL_WIDTH);

        let value = self.custom_input.value().to_string();
        if is_selected {
            self.custom_input.set_width(available_width as usize);
            let view = self.custom_input.view();
            return format!("{num_box} {view}");
        }

        if value.is_empty() {
            let placeholder_style = if is_faded {
                st.dialog_content_style
                    .clone()
                    .foreground(st.text_muted_gray)
                    .italic(true)
            } else {
                st.dialog_content_style
                    .clone()
                    .foreground(st.text_muted)
                    .italic(true)
            };
            return format!(
                "{num_box} {}",
                placeholder_style.render(&self.config.custom_placeholder)
            );
        }

        let text_style = if is_faded {
            st.dialog_content_style
                .clone()
                .foreground(st.text_secondary)
        } else {
            st.dialog_content_style.clone().foreground(st.text_primary)
        };
        let display_text = truncate_with_ellipsis_end(&value, available_width);
        format!("{num_box} {}", text_style.render(&display_text))
    }

    fn render_help_and_buttons(&mut self, content_width: i32) -> String {
        let secondary_is_default = self.is_secondary_default();
        let st = styles::current();
        let help_style = st.dialog_help_style.clone();
        let key_style = help_style.clone().foreground(st.text_secondary);

        let mut num_options = self.config.options.len();
        if self.config.allow_custom {
            num_options += 1;
        }
        let mut help_parts = vec![format!(
            "{} {}",
            key_style.render("Esc"),
            help_style.render("cancel")
        )];
        if num_options > 0 {
            help_parts.push(format!(
                "{} {}",
                key_style.render(&format!("↑/↓ {}", format_key_range(num_options))),
                help_style.render("select")
            ));
        } else {
            help_parts.push(format!(
                "{} {}",
                key_style.render("↑/↓"),
                help_style.render("navigate")
            ));
        }
        let help_text = help_parts.join("  ");

        let default_btn_style = lipgloss::new_style()
            .foreground(st.background)
            .background(st.accent)
            .padding(&[0, 2])
            .bold(true);
        let normal_btn_style = lipgloss::new_style()
            .foreground(st.text_muted)
            .padding(&[0, 2]);

        let (secondary_btn, primary_btn) = if secondary_is_default {
            (
                default_btn_style.render(&format!("{} ↵", self.config.secondary_label)),
                normal_btn_style.render(&self.config.primary_label),
            )
        } else {
            (
                normal_btn_style.render(&self.config.secondary_label),
                default_btn_style.render(&format!("{} ↵", self.config.primary_label)),
            )
        };

        let help_width = lipgloss::width(&help_text) as i32;
        let secondary_width = lipgloss::width(&secondary_btn) as i32;
        let primary_width = lipgloss::width(&primary_btn) as i32;
        let total_btn_width = secondary_width + MULTI_CHOICE_BUTTON_SPACING + primary_width;
        let spacing =
            (content_width - help_width - total_btn_width).max(MULTI_CHOICE_MIN_HELP_SPACING);

        self.secondary_btn_col = help_width + spacing;
        self.secondary_btn_width = secondary_width;
        self.primary_btn_col =
            self.secondary_btn_col + secondary_width + MULTI_CHOICE_BUTTON_SPACING;
        self.primary_btn_width = primary_width;

        format!(
            "{help_text}{}{secondary_btn}{}{primary_btn}",
            " ".repeat(spacing as usize),
            " ".repeat(MULTI_CHOICE_BUTTON_SPACING as usize)
        )
    }

    fn position_dialog(&mut self) -> (i32, i32) {
        let dialog_width = self.compute_dialog_width();
        let content_width = self.base.content_width(dialog_width, 2);
        let rendered_dialog = self.view_dialog();
        let dialog_height = lipgloss::height(&rendered_dialog) as i32;
        let (row, col) = center_position(
            self.base.width,
            self.base.height,
            dialog_width,
            dialog_height,
        );

        let st = styles::current();
        let border_top = st.dialog_style.get_border_top_size() as i32;
        let border_left = st.dialog_style.get_border_left_size() as i32;
        let padding_top = st.dialog_style.get_padding()[0] as i32;
        let padding_left = st.dialog_style.get_padding()[3] as i32;

        let mut content_row = row + border_top + padding_top;
        let content_col = col + border_left + padding_left;

        let title_style = style_with_width(st.dialog_title_style.clone(), content_width);
        let title = title_style.render(&self.config.title);
        content_row += lipgloss::height(&title) as i32;
        content_row += lipgloss::height(&render_separator(content_width)) as i32;

        self.content_abs_row = content_row;
        self.content_abs_col = content_col;

        (row, col)
    }
}

fn truncate_with_ellipsis_end(text: &str, max_width: i32) -> String {
    let text_width = lipgloss::width(text) as i32;
    if text_width <= max_width {
        return text.to_string();
    }
    const ELLIPSIS: &str = "...";
    let available_for_text = max_width - lipgloss::width(ELLIPSIS) as i32;
    if available_for_text < 1 {
        return ELLIPSIS.to_string();
    }
    let mut result = String::new();
    for r in text.chars() {
        let candidate = format!("{result}{r}");
        if lipgloss::width(&candidate) as i32 > available_for_text {
            break;
        }
        result = candidate;
    }
    format!("{result}{ELLIPSIS}")
}

impl Sizeable for MultiChoiceDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for MultiChoiceDialog {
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

impl Dialog for MultiChoiceDialog {
    fn position(&mut self) -> (i32, i32) {
        self.position_dialog()
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
#[path = "multi_choice_test.rs"]
mod multi_choice_test;
