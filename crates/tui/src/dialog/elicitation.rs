//! Port of `docker-agent/pkg/tui/dialog/elicitation.go`.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};

use ruagent_runtime::runtime::resume::ElicitationAction;
use serde_json::{Map, Value};

use crate::ansi;
use crate::bubbles::key::{self, Binding};
use crate::clipboard;
use crate::components::markdown::{self, CodeBlock, FastRenderer, CODE_BLOCK_COPY_ICON};
use crate::components::scrollview;
use crate::core::input::{EchoMode, Text};
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, close_with_elicitation_response, help_keys_width, new_content,
    render_help_keys, render_separator, render_title, BaseDialog, Content,
};
use crate::dialog::common::dialog::Dialog;
use crate::elicitform::{
    collect as collect_form, default_answer, free_form, parse_schema, Answer, Field, FieldType,
};
use crate::lipgloss::{self, Position};
use crate::messages::ThemeChangedMsg;
use crate::styles;
use crate::tea::{Cmd, KeyPressMsg, MouseButton, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg};

const DEFAULT_CHAR_LIMIT: usize = 500;
const NUMBER_CHAR_LIMIT: usize = 50;
const DEFAULT_WIDTH: usize = 50;

/// Describes the wrapped row layout of a single rendered field relative to its
/// first line.
#[derive(Debug, Clone, Default)]
pub(crate) struct FieldGeometry {
    pub(crate) label_height: usize,
    pub(crate) option_starts: Vec<usize>,
    pub(crate) option_heights: Vec<usize>,
}

impl FieldGeometry {
    /// Maps a row offset (relative to the field's first line) to the index of
    /// the enum/boolean/multiselect option rendered on that row, or `None`.
    pub(crate) fn option_at(&self, offset: usize) -> Option<usize> {
        for (j, &start) in self.option_starts.iter().enumerate() {
            if offset >= start && offset < start + self.option_heights[j] {
                return Some(j);
            }
        }
        None
    }
}

#[derive(Debug, Clone)]
struct ElicitationKeyMap {
    up: Binding,
    down: Binding,
    tab: Binding,
    shift_tab: Binding,
    enter: Binding,
    escape: Binding,
    space: Binding,
    copy: Binding,
}

impl Default for ElicitationKeyMap {
    fn default() -> Self {
        Self {
            up: Binding::new().with_keys(&["up"]),
            down: Binding::new().with_keys(&["down"]),
            tab: Binding::new().with_keys(&["tab"]),
            shift_tab: Binding::new().with_keys(&["shift+tab"]),
            enter: Binding::new().with_keys(&["enter"]),
            escape: Binding::new().with_keys(&["esc"]),
            space: Binding::new().with_keys(&["space"]),
            copy: Binding::new().with_keys(&["ctrl+o"]),
        }
    }
}

/// Dialog for MCP elicitation requests.
pub struct ElicitationDialog {
    base: BaseDialog,
    pub(crate) title: String,
    pub(crate) message: String,
    elicitation_id: String,
    pub(crate) fields: Vec<Field>,
    pub(crate) inputs: Vec<Text>,
    pub(crate) bool_values: HashMap<usize, bool>,
    pub(crate) enum_indexes: HashMap<usize, usize>,
    pub(crate) multi_checked: HashMap<usize, Vec<bool>>,
    pub(crate) multi_cursor: HashMap<usize, usize>,
    pub(crate) current_field: usize,
    key_map: ElicitationKeyMap,
    pub(crate) field_errors: HashMap<usize, String>,
    pub(crate) response_input: Text,

    pub(crate) scrollview: scrollview::Model,
    pub(crate) field_starts: Vec<usize>,
    pub(crate) field_geoms: Vec<FieldGeometry>,
    pub(crate) code_blocks: Vec<CodeBlock>,
    pub(crate) body_lines: Vec<String>,
    pub(crate) scrollable_col: i32,
    pub(crate) scrollable_row: i32,
    reanchor_focus: bool,
}

/// Creates a new elicitation dialog.
pub fn new_elicitation_dialog(
    message: &str,
    schema: Option<&Value>,
    meta: Option<&BTreeMap<String, Value>>,
    elicitation_id: &str,
) -> Box<dyn Dialog> {
    Box::new(ElicitationDialog::new_inner(
        message,
        schema,
        meta,
        elicitation_id,
    ))
}

impl ElicitationDialog {
    pub(crate) fn new_inner(
        message: &str,
        schema: Option<&Value>,
        meta: Option<&BTreeMap<String, Value>>,
        elicitation_id: &str,
    ) -> Self {
        let fields = parse_schema(schema);

        let title = meta
            .and_then(|m| m.get("cagent/title"))
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .unwrap_or("Question")
            .to_string();

        let num_fields = fields.len();
        let mut d = Self {
            base: BaseDialog::new(),
            title,
            message: message.to_string(),
            elicitation_id: elicitation_id.to_string(),
            fields,
            inputs: vec![Text::new_text(); num_fields],
            bool_values: HashMap::new(),
            enum_indexes: HashMap::new(),
            multi_checked: HashMap::new(),
            multi_cursor: HashMap::new(),
            current_field: 0,
            key_map: ElicitationKeyMap::default(),
            field_errors: HashMap::new(),
            response_input: Text::new_text(),
            scrollview: scrollview::Model::new().with_reserve_scrollbar_space(true),
            field_starts: Vec::new(),
            field_geoms: Vec::new(),
            code_blocks: Vec::new(),
            body_lines: Vec::new(),
            scrollable_col: 0,
            scrollable_row: 0,
            reanchor_focus: false,
        };

        if d.fields.is_empty() {
            let st = styles::current();
            let mut ti = Text::new_text();
            ti.set_styles(st.dialog_input_style.clone());
            ti.set_width(DEFAULT_WIDTH);
            ti.prompt.clear();
            ti.placeholder = "Type your response".to_string();
            ti.char_limit = DEFAULT_CHAR_LIMIT;
            ti.focus();
            d.response_input = ti;
        }

        d.init_inputs();
        d
    }

    pub(crate) fn has_free_form_input(&self) -> bool {
        self.fields.is_empty()
    }

    pub fn cursor_input(&mut self) -> Option<&mut Text> {
        if self.has_free_form_input() {
            Some(&mut self.response_input)
        } else if self.is_text_input_field() {
            Some(&mut self.inputs[self.current_field])
        } else {
            None
        }
    }

    fn handle_key_press(&mut self, msg: &KeyPressMsg) -> Cmd {
        if key::matches(msg, &[&self.key_map.copy]) && !self.message.is_empty() {
            return clipboard::copy_text_to_clipboard(&markdown::strip_terminal_controls(
                &self.message,
            ));
        }
        if key::matches(msg, &[&self.key_map.space])
            && !self.is_text_input_field()
            && !self.has_free_form_input()
        {
            if self.fields[self.current_field].field_type == FieldType::MultiSelect {
                let cursor = self
                    .multi_cursor
                    .get(&self.current_field)
                    .copied()
                    .unwrap_or(0);
                self.toggle_option(self.current_field, cursor);
                return Cmd::none();
            }
            self.move_selection(1);
            return Cmd::none();
        }
        if key::matches(msg, &[&self.key_map.escape]) {
            return self.close_with_action(ElicitationAction::Cancel, Map::new());
        }
        if key::matches(msg, &[&self.key_map.up]) {
            self.move_selection(-1);
            return Cmd::none();
        }
        if key::matches(msg, &[&self.key_map.down]) {
            self.move_selection(1);
            return Cmd::none();
        }
        if key::matches(msg, &[&self.key_map.shift_tab]) {
            self.move_focus(-1);
            return Cmd::none();
        }
        if key::matches(msg, &[&self.key_map.tab]) {
            self.move_focus(1);
            return Cmd::none();
        }
        if key::matches(msg, &[&self.key_map.enter]) {
            return self.submit();
        }
        self.update_current_input(msg)
    }

    pub(crate) fn move_selection(&mut self, delta: isize) {
        if self.current_field >= self.fields.len() {
            return;
        }
        self.field_errors.remove(&self.current_field);

        let field = &self.fields[self.current_field];
        match field.field_type {
            FieldType::Boolean => {
                let cur = self
                    .bool_values
                    .get(&self.current_field)
                    .copied()
                    .unwrap_or(false);
                self.bool_values.insert(self.current_field, !cur);
            }
            FieldType::Enum => {
                let n = field.enum_values.len() as isize;
                if n == 0 {
                    return;
                }
                let cur = self
                    .enum_indexes
                    .get(&self.current_field)
                    .copied()
                    .unwrap_or(0) as isize;
                let next = ((cur + delta).rem_euclid(n)) as usize;
                self.enum_indexes.insert(self.current_field, next);
            }
            FieldType::MultiSelect => {
                let n = field.enum_values.len() as isize;
                if n == 0 {
                    return;
                }
                let cur = self
                    .multi_cursor
                    .get(&self.current_field)
                    .copied()
                    .unwrap_or(0) as isize;
                let next = ((cur + delta).rem_euclid(n)) as usize;
                self.multi_cursor.insert(self.current_field, next);
            }
            _ => {}
        }
        self.ensure_focus_visible();
    }

    pub(crate) fn toggle_option(&mut self, i: usize, j: usize) {
        let Some(checked) = self.multi_checked.get_mut(&i) else {
            return;
        };
        if j >= checked.len() {
            return;
        }
        self.field_errors.remove(&i);
        checked[j] = !checked[j];
        self.multi_cursor.insert(i, j);
        self.ensure_focus_visible();
    }

    fn submit(&mut self) -> Cmd {
        if self.has_free_form_input() {
            let content = free_form(self.response_input.value())
                .map(|m| m.into_iter().collect())
                .unwrap_or_default();
            return self.close_with_action(ElicitationAction::Accept, content);
        }

        let (content, first_error_idx) = self.collect_and_validate();
        if let Some(idx) = first_error_idx {
            self.focus_field(idx);
            return Cmd::none();
        }

        self.close_with_action(ElicitationAction::Accept, content.into_iter().collect())
    }

    fn update_current_input(&mut self, msg: &KeyPressMsg) -> Cmd {
        let key_msg: Msg = Box::new(msg.clone());
        if self.has_free_form_input() {
            return self.response_input.update(&key_msg);
        }
        if self.is_text_input_field() {
            self.field_errors.remove(&self.current_field);
            let cmd = self.inputs[self.current_field].update(&key_msg);
            self.ensure_focus_visible();
            return cmd;
        }
        Cmd::none()
    }

    pub(crate) fn move_focus(&mut self, delta: isize) {
        if self.fields.is_empty() {
            return;
        }
        let n = self.fields.len() as isize;
        let new_field = ((self.current_field as isize + delta).rem_euclid(n)) as usize;
        self.focus_field(new_field);
    }

    pub(crate) fn focus_field(&mut self, idx: usize) {
        if idx >= self.fields.len() {
            return;
        }
        if self.current_field < self.inputs.len() {
            self.inputs[self.current_field].blur();
        }
        self.current_field = idx;
        if self.is_text_input_field() {
            self.inputs[self.current_field].focus();
        }
        self.ensure_focus_visible();
    }

    pub(crate) fn ensure_focus_visible(&mut self) {
        if let Some((start, end)) = self.focus_range() {
            self.scrollview.ensure_range_visible(start, end);
        }
    }

    pub(crate) fn focus_range(&self) -> Option<(usize, usize)> {
        if self.current_field >= self.field_starts.len()
            || self.field_geoms.len() != self.field_starts.len()
        {
            return None;
        }
        let field_start = self.field_starts[self.current_field];
        let geom = &self.field_geoms[self.current_field];

        let idx = match self.fields[self.current_field].field_type {
            FieldType::Boolean => {
                if self
                    .bool_values
                    .get(&self.current_field)
                    .copied()
                    .unwrap_or(false)
                {
                    Some(0)
                } else {
                    Some(1)
                }
            }
            FieldType::Enum => {
                let len = self.fields[self.current_field].enum_values.len();
                if len == 0 {
                    None
                } else {
                    let cur = self
                        .enum_indexes
                        .get(&self.current_field)
                        .copied()
                        .unwrap_or(0);
                    Some(cur.min(len - 1))
                }
            }
            FieldType::MultiSelect => Some(
                self.multi_cursor
                    .get(&self.current_field)
                    .copied()
                    .unwrap_or(0),
            ),
            _ => None,
        };

        match idx {
            Some(j) if j < geom.option_starts.len() => {
                let start = field_start + geom.option_starts[j];
                Some((start, start + geom.option_heights[j] - 1))
            }
            _ => {
                let line = field_start + geom.label_height;
                Some((line, line))
            }
        }
    }

    fn is_text_input_field(&self) -> bool {
        if self.current_field >= self.fields.len() || self.inputs.is_empty() {
            return false;
        }
        self.fields[self.current_field].is_text()
    }

    fn close_with_action(&self, action: ElicitationAction, content: Map<String, Value>) -> Cmd {
        close_with_elicitation_response(action, content, &self.elicitation_id)
    }

    pub(crate) fn collect_and_validate(&mut self) -> (BTreeMap<String, Value>, Option<usize>) {
        let (content, errs, first) = collect_form(&self.fields, |i| Answer {
            text: self.inputs[i].value().to_string(),
            bool_val: self.bool_values.get(&i).copied().unwrap_or(false),
            choice: self.enum_indexes.get(&i).copied().unwrap_or(0),
            checked: self.multi_checked.get(&i).cloned().unwrap_or_default(),
        });
        self.field_errors = errs;
        (content, first)
    }

    pub(crate) fn layout(&mut self) -> ElicitationLayout {
        let dialog_width = self.base.compute_dialog_width(70, 60, 90);
        let content_width = self.base.content_width(dialog_width, 2);
        let inner_width = (content_width - self.scrollview.reserved_cols() as i32).max(1);

        let (body_lines, code_blocks, field_starts, field_geoms) = self.build_body(inner_width);
        let max_height = self
            .base
            .height()
            .min((self.base.height() * 80 / 100).clamp(8, 40));
        let st = styles::current();
        let rendered_title =
            render_title(&self.title, content_width, st.dialog_title_style.clone());
        let mut title_lines: Vec<String> = rendered_title.split('\n').map(String::from).collect();
        let max_title_lines = (max_height - 6).max(1) as usize;
        title_lines.truncate(max_title_lines);
        let title = title_lines.join("\n");
        let fixed_height = 4 + title_lines.len() as i32 + 1;
        let mut help_lines = self.render_help_lines(content_width, false);
        let viewport = (body_lines.len() as i32)
            .min(max_height - fixed_height - 1 - help_lines.len() as i32)
            .max(1);
        if body_lines.len() as i32 > viewport {
            help_lines = self.render_help_lines(content_width, true);
        }
        let max_help = (max_height - fixed_height - 2).max(0) as usize;
        help_lines.truncate(max_help);
        let footer = if help_lines.is_empty() {
            0
        } else {
            1 + help_lines.len() as i32
        };
        let viewport = (body_lines.len() as i32)
            .min(max_height - fixed_height - footer)
            .max(1);

        ElicitationLayout {
            dialog_width,
            content_width,
            viewport,
            body_lines,
            code_blocks,
            help_lines,
            title,
            field_starts,
            field_geoms,
        }
    }

    fn build_body(
        &mut self,
        width: i32,
    ) -> (Vec<String>, Vec<CodeBlock>, Vec<usize>, Vec<FieldGeometry>) {
        let mut body = new_content(width);
        let mut line_count = 0usize;
        let mut code_blocks = Vec::new();
        let mut field_starts = Vec::new();
        let mut field_geoms = Vec::new();

        if !self.message.is_empty() {
            let (msg_rendered, blocks) = render_markdown_message(&self.message, width);
            code_blocks = blocks;
            line_count += lipgloss::height(&msg_rendered);
            body.add_content(&msg_rendered);
        }

        if !self.fields.is_empty() {
            body.add_separator();
            line_count += 1;

            let num_fields = self.fields.len();
            field_starts = Vec::with_capacity(num_fields);
            field_geoms = Vec::with_capacity(num_fields);
            for i in 0..num_fields {
                field_starts.push(line_count);
                let mut temp_content = new_content(width);
                let geom = self.render_field(&mut temp_content, i, width);
                field_geoms.push(geom);
                let field_rendered = temp_content.build();
                line_count += lipgloss::height(&field_rendered);
                body.add_content(&field_rendered);

                if i + 1 < num_fields {
                    body.add_space();
                    line_count += 1;
                }
            }
        } else if self.has_free_form_input() {
            body.add_separator();
            self.response_input.set_width(width.max(0) as usize);
            body.add_content(&self.response_input.view());
        }

        let lines = body.build().split('\n').map(String::from).collect();
        (lines, code_blocks, field_starts, field_geoms)
    }

    pub(crate) fn help_pairs(&self, scrollable: bool) -> Vec<String> {
        let mut pairs = Vec::new();
        if self.has_selection_fields() {
            pairs.push("↑/↓".to_string());
            pairs.push("select".to_string());
        }
        if self
            .fields
            .iter()
            .any(|f| f.field_type == FieldType::MultiSelect)
        {
            pairs.push("space".to_string());
            pairs.push("toggle".to_string());
        }
        if !self.fields.is_empty() {
            pairs.push("tab".to_string());
            pairs.push("next field".to_string());
        }
        if !self.message.is_empty() {
            pairs.push("ctrl+o".to_string());
            pairs.push("copy message".to_string());
        }
        pairs.push("enter".to_string());
        pairs.push("submit".to_string());
        pairs.push("esc".to_string());
        pairs.push("cancel".to_string());
        if scrollable {
            pairs.push("pgup/pgdn".to_string());
            pairs.push("scroll".to_string());
        }
        pairs
    }

    fn render_help_lines(&self, width: i32, scrollable: bool) -> Vec<String> {
        let pairs = self.help_pairs(scrollable);
        let mut lines = Vec::new();
        let mut start = 0;
        let mut i = 2;
        while i <= pairs.len() {
            if i > start + 2 && help_keys_width(&pairs[start..i]) > width {
                for line in render_help_keys(width, &pairs[start..i - 2]).split('\n') {
                    lines.push(line.to_string());
                }
                start = i - 2;
            }
            i += 2;
        }
        for line in render_help_keys(width, &pairs[start..]).split('\n') {
            lines.push(line.to_string());
        }
        lines
    }

    fn has_selection_fields(&self) -> bool {
        self.fields.iter().any(|f| {
            matches!(
                f.field_type,
                FieldType::Boolean | FieldType::Enum | FieldType::MultiSelect
            )
        })
    }

    fn render_field(
        &mut self,
        content: &mut Content,
        i: usize,
        content_width: i32,
    ) -> FieldGeometry {
        let field = self.fields[i].clone();
        let mut label = if field.title.is_empty() {
            capitalize_first(&field.name)
        } else {
            field.title.clone()
        };
        if field.required {
            label.push('*');
        }

        let err_msg = self.field_errors.get(&i).cloned().unwrap_or_default();
        let has_error = !err_msg.is_empty();
        let st = styles::current();
        let mut label_style = st.dialog_content_style.clone().bold(true);
        if has_error {
            label_style = label_style.foreground(st.error);
        }
        let rendered_label = label_style
            .width(content_width.max(0) as usize)
            .render(&label);
        let label_height = lipgloss::height(&rendered_label);
        content.add_content(&rendered_label);

        let mut geom = FieldGeometry {
            label_height,
            option_starts: Vec::new(),
            option_heights: Vec::new(),
        };

        let is_focused = i == self.current_field;
        match field.field_type {
            FieldType::Boolean => {
                self.render_boolean_field(content, &mut geom, i, is_focused, content_width);
            }
            FieldType::Enum => {
                self.render_enum_field(content, &mut geom, i, &field, is_focused, content_width);
            }
            FieldType::MultiSelect => {
                self.render_multi_select_field(
                    content,
                    &mut geom,
                    i,
                    &field,
                    is_focused,
                    content_width,
                );
            }
            _ => {
                self.inputs[i].set_width(content_width.max(0) as usize);
                content.add_content(&self.inputs[i].view());
            }
        }

        if has_error {
            let error_style = st
                .dialog_content_style
                .clone()
                .foreground(st.error)
                .italic(true);
            content.add_content(&error_style.render(&format!("  ⚠ {err_msg}")));
        }
        geom
    }

    fn render_boolean_field(
        &self,
        content: &mut Content,
        geom: &mut FieldGeometry,
        i: usize,
        is_focused: bool,
        content_width: i32,
    ) {
        let selected_idx = if self.bool_values.get(&i).copied().unwrap_or(false) {
            0
        } else {
            1
        };
        let options = ["Yes".to_string(), "No".to_string()];
        self.render_selection_field(
            content,
            geom,
            &options,
            &[],
            selected_idx,
            is_focused,
            content_width,
        );
    }

    fn render_enum_field(
        &self,
        content: &mut Content,
        geom: &mut FieldGeometry,
        i: usize,
        field: &Field,
        is_focused: bool,
        content_width: i32,
    ) {
        let selected_idx = self.enum_indexes.get(&i).copied().unwrap_or(0);
        self.render_selection_field(
            content,
            geom,
            field.option_labels(),
            &field.enum_descriptions,
            selected_idx,
            is_focused,
            content_width,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn render_selection_field(
        &self,
        content: &mut Content,
        geom: &mut FieldGeometry,
        options: &[String],
        descriptions: &[String],
        selected_idx: usize,
        is_focused: bool,
        content_width: i32,
    ) {
        self.render_options(content, geom, options, descriptions, content_width, |j| {
            if j != selected_idx {
                ("  ○ ".to_string(), false)
            } else if is_focused {
                ("› ● ".to_string(), true)
            } else {
                ("  ● ".to_string(), true)
            }
        });
    }

    fn render_multi_select_field(
        &self,
        content: &mut Content,
        geom: &mut FieldGeometry,
        i: usize,
        field: &Field,
        is_focused: bool,
        content_width: i32,
    ) {
        let checked = self.multi_checked.get(&i).map(Vec::as_slice).unwrap_or(&[]);
        let cursor = self.multi_cursor.get(&i).copied().unwrap_or(0);
        self.render_options(
            content,
            geom,
            field.option_labels(),
            &field.enum_descriptions,
            content_width,
            |j| {
                let lead = if is_focused && j == cursor {
                    "› "
                } else {
                    "  "
                };
                let is_checked = checked.get(j).copied().unwrap_or(false);
                let box_str = if is_checked { "[x] " } else { "[ ] " };
                (format!("{lead}{box_str}"), is_checked)
            },
        );
    }

    fn render_options<F>(
        &self,
        content: &mut Content,
        geom: &mut FieldGeometry,
        options: &[String],
        descriptions: &[String],
        content_width: i32,
        marker: F,
    ) where
        F: Fn(usize) -> (String, bool),
    {
        let st = styles::current();
        let selected_style = st
            .dialog_content_style
            .clone()
            .foreground(st.text_bright)
            .bold(true);
        let unselected_style = st.dialog_content_style.clone().foreground(st.text_muted);
        let description_style = st
            .dialog_content_style
            .clone()
            .foreground(st.text_muted)
            .italic(true);

        let mut row = geom.label_height;
        for (j, option) in options.iter().enumerate() {
            let (prefix, highlighted) = marker(j);
            let style = if highlighted {
                &selected_style
            } else {
                &unselected_style
            };
            let text_width = (content_width - lipgloss::width(&prefix) as i32).max(1) as usize;
            let mut text = style.clone().width(text_width).render(option);
            if let Some(desc) = descriptions.get(j) {
                if !desc.is_empty() {
                    text = lipgloss::join_vertical(
                        Position::Left,
                        &[
                            &text,
                            &description_style.clone().width(text_width).render(desc),
                        ],
                    );
                }
            }
            let rendered =
                lipgloss::join_horizontal(Position::TOP, &[&style.render(&prefix), &text]);
            let height = lipgloss::height(&rendered);
            content.add_content(&rendered);
            geom.option_starts.push(row);
            geom.option_heights.push(height);
            row += height;
        }
    }

    fn handle_mouse_click(&mut self, msg: &MouseClickMsg) -> Cmd {
        if let Some(text) = self.code_block_at(msg.0.x, msg.0.y) {
            return clipboard::copy_text_to_clipboard(&text);
        }
        if self.field_starts.is_empty()
            || self.field_geoms.len() != self.field_starts.len()
            || self.scrollable_row == 0
        {
            return Cmd::none();
        }
        let rel_y = msg.0.y - self.scrollable_row;
        if rel_y < 0 || rel_y >= self.scrollview.visible_height() as i32 {
            return Cmd::none();
        }
        let line = self.scrollview.scroll_offset() + rel_y as usize;

        for i in (0..self.field_starts.len()).rev() {
            let start = self.field_starts[i];
            if line < start {
                continue;
            }
            self.focus_field(i);
            self.field_errors.remove(&i);
            let Some(opt) = self.field_geoms[i].option_at(line - start) else {
                return Cmd::none();
            };
            match self.fields[i].field_type {
                FieldType::Boolean => {
                    self.bool_values.insert(i, opt == 0);
                }
                FieldType::Enum if opt < self.fields[i].enum_values.len() => {
                    self.enum_indexes.insert(i, opt);
                }
                FieldType::MultiSelect => {
                    self.toggle_option(i, opt);
                }
                _ => {}
            }
            return Cmd::none();
        }
        Cmd::none()
    }

    fn init_inputs(&mut self) {
        for i in 0..self.fields.len() {
            let field = self.fields[i].clone();
            self.inputs[i] = self.create_input(&field, i);
        }
        if self.is_text_input_field() {
            self.inputs[0].focus();
        }
    }

    fn create_input(&mut self, field: &Field, idx: usize) -> Text {
        let st = styles::current();
        let mut ti = Text::new_text();
        ti.set_styles(st.dialog_input_style.clone());
        ti.set_width(DEFAULT_WIDTH);
        ti.prompt.clear();

        let answer = default_answer(field);
        match field.field_type {
            FieldType::Boolean => {
                self.bool_values.insert(idx, answer.bool_val);
                return ti;
            }
            FieldType::Enum => {
                self.enum_indexes.insert(idx, answer.choice);
                return ti;
            }
            FieldType::MultiSelect => {
                self.multi_checked.insert(idx, answer.checked);
                return ti;
            }
            FieldType::Number | FieldType::Integer => {
                ti.placeholder = if field.description.is_empty() {
                    "Enter a number".to_string()
                } else {
                    field.description.clone()
                };
                ti.char_limit = NUMBER_CHAR_LIMIT;
            }
            _ => {
                ti.placeholder = if field.description.is_empty() {
                    "Enter value".to_string()
                } else {
                    field.description.clone()
                };
                ti.char_limit = if field.max_length > 0 {
                    field.max_length
                } else {
                    DEFAULT_CHAR_LIMIT
                };
                if field.is_secret() {
                    ti.echo_mode = EchoMode::Password;
                }
            }
        }
        ti.set_value(answer.text);
        ti
    }

    pub(crate) fn code_block_at(&self, x: i32, y: i32) -> Option<String> {
        let rel_y = y - self.scrollable_row;
        let col = x - self.scrollable_col;
        if rel_y < 0
            || rel_y >= self.scrollview.visible_height() as i32
            || col < 0
            || col >= self.scrollview.content_width() as i32
        {
            return None;
        }
        let line = self.scrollview.scroll_offset() + rel_y as usize;
        let body_line = self.body_lines.get(line)?;
        for block in &self.code_blocks {
            if block.line != line {
                continue;
            }
            let stripped = ansi::strip(body_line);
            if let Some((before, _)) = stripped.split_once(CODE_BLOCK_COPY_ICON) {
                let start = ansi::string_width(before) as i32;
                let icon_w = ansi::string_width(CODE_BLOCK_COPY_ICON) as i32;
                if col >= start && col < start + icon_w {
                    return Some(block.content.clone());
                }
            }
        }
        None
    }
}

pub(crate) struct ElicitationLayout {
    pub(crate) dialog_width: i32,
    pub(crate) content_width: i32,
    pub(crate) viewport: i32,
    pub(crate) body_lines: Vec<String>,
    pub(crate) code_blocks: Vec<CodeBlock>,
    pub(crate) help_lines: Vec<String>,
    pub(crate) title: String,
    pub(crate) field_starts: Vec<usize>,
    pub(crate) field_geoms: Vec<FieldGeometry>,
}

impl ElicitationLayout {
    pub(crate) fn dialog_height(&self) -> i32 {
        let footer = if self.help_lines.is_empty() {
            0
        } else {
            1 + self.help_lines.len() as i32
        };
        self.viewport + 4 + lipgloss::height(&self.title) as i32 + 1 + footer
    }
}

impl Sizeable for ElicitationDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for ElicitationDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.scrollview.update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            if self.base.width() > 0
                && (ws.width as i32 != self.base.width() || ws.height as i32 != self.base.height())
            {
                self.reanchor_focus = true;
            }
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<ThemeChangedMsg>() {
            let st = styles::current();
            self.response_input
                .set_styles(st.dialog_input_style.clone());
            for input in &mut self.inputs {
                input.set_styles(st.dialog_input_style.clone());
            }
            return Cmd::none();
        }
        if msg.is::<PasteMsg>() {
            if self.has_free_form_input() {
                return self.response_input.update(&msg);
            }
            if self.is_text_input_field() {
                let cmd = self.inputs[self.current_field].update(&msg);
                self.ensure_focus_visible();
                return cmd;
            }
            return Cmd::none();
        }
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            if click.0.button == MouseButton::Left {
                return self.handle_mouse_click(click);
            }
            return Cmd::none();
        }
        if let Some(key) = msg.downcast_ref::<KeyPressMsg>() {
            return self.handle_key_press(key);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let l = self.layout();
        self.field_starts = l.field_starts.clone();
        self.field_geoms = l.field_geoms.clone();
        self.code_blocks = l.code_blocks.clone();
        self.body_lines = l.body_lines.clone();

        self.scrollview
            .set_size(l.content_width.max(0) as usize, l.viewport.max(0) as usize);
        let body_len = l.body_lines.len();
        self.scrollview.set_content(l.body_lines.clone(), body_len);

        if self.reanchor_focus {
            self.reanchor_focus = false;
            self.ensure_focus_visible();
        }

        let (row, col) = center_position(
            self.base.width(),
            self.base.height(),
            l.dialog_width,
            l.dialog_height(),
        );
        let st = styles::current();
        let frame_top =
            st.dialog_style.get_border_top_size() as i32 + st.dialog_style.get_padding()[0] as i32;
        let frame_left =
            st.dialog_style.get_border_left_size() as i32 + st.dialog_style.get_padding()[3] as i32;
        self.scrollable_row = row + frame_top + lipgloss::height(&l.title) as i32 + 1;
        self.scrollable_col = col + frame_left;
        self.scrollview
            .set_position(self.scrollable_col, self.scrollable_row);

        let mut parts = vec![l.title.clone(), render_separator(l.content_width)];
        let sv_view = self.scrollview.view();
        for line in sv_view.split('\n') {
            parts.push(line.to_string());
        }
        if !l.help_lines.is_empty() {
            parts.push(String::new());
            parts.extend(l.help_lines);
        }

        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        let inner = lipgloss::join_vertical(Position::Left, &refs);
        st.dialog_style
            .clone()
            .width(l.dialog_width.max(0) as usize)
            .render(&inner)
    }
}

impl Dialog for ElicitationDialog {
    fn position(&mut self) -> (i32, i32) {
        let l = self.layout();
        center_position(
            self.base.width(),
            self.base.height(),
            l.dialog_width,
            l.dialog_height(),
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }

    fn title_zone_height(&mut self) -> Option<i32> {
        let st = styles::current();
        let frame_top =
            st.dialog_style.get_border_top_size() as i32 + st.dialog_style.get_padding()[0] as i32;
        let title_h = lipgloss::height(&self.layout().title) as i32;
        Some(frame_top + title_h + 1)
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn render_markdown_message(message: &str, content_width: i32) -> (String, Vec<CodeBlock>) {
    let (rendered, blocks) =
        FastRenderer::new(content_width.max(1) as usize).render_with_source_code_blocks(message);
    (rendered.trim_end_matches('\n').to_string(), blocks)
}

#[cfg(test)]
#[path = "elicitation_copy_test.rs"]
mod elicitation_copy_test;
#[cfg(test)]
#[path = "elicitation_feedback_test.rs"]
mod elicitation_feedback_test;
#[cfg(test)]
#[path = "elicitation_test.rs"]
mod elicitation_test;
