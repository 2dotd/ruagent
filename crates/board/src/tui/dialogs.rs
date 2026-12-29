//! Port of `pkg/board/tui/dialogs.go`: the board's modal dialogs.

use std::any::Any;
use std::path::{Path, MAIN_SEPARATOR};

use ruagent_tui::bubbles::key;
use ruagent_tui::components::scrollbar;
use ruagent_tui::components::toolcommon::truncate_text;
use ruagent_tui::core::input::{Area, Text};
use ruagent_tui::dialog::base::{
    default_confirm_key_map, render_help_keys, ConfirmKeyMap, Content,
};
use ruagent_tui::lipgloss::{self, Position};
use ruagent_tui::styles;
use ruagent_tui::tea::{Cmd, KeyPressMsg, MouseButton, MouseClickMsg, Msg};

use super::viewport::Viewport;
use super::{
    colorize_diff, column_header_color, project_color_at, sanitize, CloseDialogMsg,
    ConfirmDeleteMsg, DeleteColumnMsg, DeleteProjectMsg, Dialog, EditColumnPromptMsg,
    MoveColumnMsg, MoveProjectMsg, ReloadDiffMsg, SubmitColumnMsg, SubmitNewCardMsg,
    SubmitProjectMsg, SubmitPromptMsg, KEYS,
};
use super::{picker_start_dir, DirPicker};
use crate::app::{Project, DEFAULT_AGENT};
use crate::model::{Card, Column};

fn w(s: &str) -> i32 {
    lipgloss::width(s) as i32
}

fn trunc(s: &str, width: i32) -> String {
    truncate_text(s, width as isize)
}

/// Collapses whitespace runs to single spaces (Go
/// `strings.Join(strings.Fields(s), " ")`).
fn fields(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The command every dialog uses to dismiss itself.
fn close_dialog() -> Cmd {
    Cmd::msg(CloseDialogMsg)
}

fn press_of(msg: &Msg) -> Option<&KeyPressMsg> {
    msg.downcast_ref::<KeyPressMsg>()
}

/// Where the board's configuration lives, with the home directory
/// abbreviated to `~`.
fn config_path_hint() -> String {
    let path = ruagent_platform::userconfig::path()
        .to_string_lossy()
        .into_owned();
    let home = ruagent_support::paths::get_home_dir();
    let home = home.to_string_lossy();
    if !home.is_empty() {
        if let Some(rest) = path.strip_prefix(&format!("{home}{MAIN_SEPARATOR}")) {
            return format!("~{MAIN_SEPARATOR}{rest}");
        }
    }
    path
}

/// Clamps a preferred dialog width to the terminal.
pub(crate) fn dialog_width(preferred: i32, term_width: i32) -> i32 {
    preferred.min(term_width - 4).max(24)
}

/// A titled dialog box with the main TUI's dialog chrome.
fn render_dialog(title: &str, width: i32, sections: &[String]) -> String {
    let mut content = Content::new(width);
    content.add_title(title).add_space();
    for s in sections {
        content.add_content(s);
    }
    styles::current().dialog_style.render(&content.build())
}

/// Key-binding help in the main TUI's dialog style; `bindings` are
/// (key, description) pairs.
fn help_line(width: i32, bindings: &[&str]) -> String {
    let b: Vec<String> = bindings.iter().map(|s| (*s).to_string()).collect();
    render_help_keys(width, &b)
}

fn join_vertical(rows: &[String]) -> String {
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    lipgloss::join_vertical(Position::Left, &refs)
}

fn new_prompt_area(placeholder: String, height: usize) -> Area {
    let mut ta = Area::new_area();
    ta.styles = styles::current().input_style.clone();
    ta.placeholder = placeholder;
    ta.show_line_numbers = false;
    ta.set_height(height);
    let _ = ta.focus();
    ta
}

/// Feeds a key to a prompt area: shift+enter inserts a newline through the
/// area itself; ctrl+j is the fallback for terminals that cannot tell
/// shift+enter from enter (Go remaps `InsertNewline`).
fn update_prompt_area(area: &mut Area, msg: &Msg) -> Cmd {
    if press_of(msg).is_some_and(|p| p.to_string() == "ctrl+j") {
        area.insert_string("\n");
        return Cmd::none();
    }
    area.update(msg)
}

fn new_form_input(placeholder: &str) -> Text {
    let mut ti = Text::new_text();
    ti.set_styles(styles::current().dialog_input_style.clone());
    ti.placeholder = placeholder.to_string();
    ti.set_width(56);
    ti
}

// --- new card dialog ---

/// Collects the project and the first prompt of a new card.
pub(crate) struct CardDialog {
    pub projects: Vec<Project>,
    pub proj_idx: usize,
    pub prompt: Area,
    /// The absolute screen row of the project selector and each project
    /// name's clickable x-range, recorded by `view`.
    chip_row_y: i32,
    chip_spans: Vec<(i32, i32)>,
}

impl CardDialog {
    /// The selector starts on `last_project` (by name) when it is still
    /// configured.
    pub(crate) fn new(projects: Vec<Project>, last_project: &str) -> Self {
        let proj_idx = projects
            .iter()
            .position(|p| p.name == last_project)
            .unwrap_or(0);
        CardDialog {
            projects,
            proj_idx,
            prompt: new_prompt_area("Describe the task for the agent…".into(), 6),
            chip_row_y: -1,
            chip_spans: Vec::new(),
        }
    }
}

impl Dialog for CardDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: &Msg) -> Cmd {
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            if click.0.button == MouseButton::Left && click.0.y == self.chip_row_y {
                if let Some(i) = self
                    .chip_spans
                    .iter()
                    .position(|&(a, b)| click.0.x >= a && click.0.x < b)
                {
                    self.proj_idx = i;
                    return Cmd::none();
                }
            }
        }
        if let Some(press) = press_of(msg) {
            let n = self.projects.len();
            match press.to_string().as_str() {
                "esc" => return close_dialog(),
                "tab" if n > 1 => {
                    self.proj_idx = (self.proj_idx + 1) % n;
                    return Cmd::none();
                }
                "shift+tab" if n > 1 => {
                    self.proj_idx = (self.proj_idx + n - 1) % n;
                    return Cmd::none();
                }
                "enter" => {
                    let prompt = self.prompt.value().trim().to_string();
                    if prompt.is_empty() {
                        return Cmd::none();
                    }
                    let Some(project) = self.projects.get(self.proj_idx).cloned() else {
                        return Cmd::none();
                    };
                    return Cmd::msg(SubmitNewCardMsg { project, prompt });
                }
                _ => {}
            }
        }
        update_prompt_area(&mut self.prompt, msg)
    }

    fn view(&mut self, width: i32, height: i32) -> String {
        let st = styles::current();
        let dw = dialog_width(100, width);
        self.prompt.set_width(dw.max(1) as usize);
        // Give the prompt most of the screen: long task descriptions are
        // the norm, not the exception.
        self.prompt.set_height((height - 12).clamp(6, 24) as usize);

        let mut sections = vec![self.prompt.view(), String::new()];
        let mut hints = vec!["enter", "start", "shift+enter", "newline", "esc", "cancel"];

        // With a single project there is nothing to choose: skip the selector.
        self.chip_row_y = -1;
        if self.projects.len() > 1 {
            const LABEL: &str = "Project  ";
            let sep = "  ·  ";
            let mut chips = Vec::with_capacity(self.projects.len());
            let mut spans = Vec::with_capacity(self.projects.len());
            let mut x = w(LABEL);
            for (i, p) in self.projects.iter().enumerate() {
                let style = if i == self.proj_idx {
                    st.base_style
                        .clone()
                        .foreground(project_color_at(i as i32))
                        .bold(true)
                        .underline(true)
                } else {
                    st.muted_style.clone()
                };
                let name = sanitize(&p.name);
                spans.push((x, x + w(&name)));
                x += w(&name) + w(sep);
                chips.push(style.render(&name));
            }
            self.chip_spans = spans;
            let project_line =
                st.secondary_style.render(LABEL) + &chips.join(&st.muted_style.render(sep));
            sections.insert(0, String::new());
            sections.insert(0, trunc(&project_line, dw));
            hints = vec![
                "enter",
                "start",
                "shift+enter",
                "newline",
                "tab",
                "project",
                "esc",
                "cancel",
            ];
        }

        sections.push(help_line(dw, &hints));
        let out = render_dialog("Start an agent", dw, &sections);

        // Translate the chip spans to absolute screen coordinates,
        // mirroring place_overlay's centering. Inside the dialog: border (1)
        // + padding (2) on the left; border + padding + title + spacer rows
        // above.
        if self.projects.len() > 1 {
            let dx = ((width - w(&out)) / 2).max(0);
            self.chip_row_y = ((height - lipgloss::height(&out) as i32) / 2).max(0) + 4;
            for span in &mut self.chip_spans {
                span.0 += dx + 3;
                span.1 += dx + 3;
            }
        }
        out
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// --- column prompt editor ---

/// Edits the prompt a column sends to incoming cards; the result is
/// persisted to the user's global config file.
pub(crate) struct PromptDialog {
    pub column: Column,
    pub prompt: Area,
}

impl PromptDialog {
    pub(crate) fn new(mut column: Column) -> Self {
        // The column's name and emoji come from the hand-editable config
        // file: strip terminal controls (and collapse whitespace) before
        // rendering, like every other column render site.
        column.name = fields(&sanitize(&column.name));
        column.emoji = fields(&sanitize(&column.emoji));
        let mut prompt = new_prompt_area(
            format!(
                "Prompt sent to a card's agent when it enters {}…",
                column.name
            ),
            10,
        );
        prompt.set_value(&column.prompt);
        PromptDialog { column, prompt }
    }
}

impl Dialog for PromptDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: &Msg) -> Cmd {
        if let Some(press) = press_of(msg) {
            match press.to_string().as_str() {
                "esc" => return close_dialog(),
                "enter" => {
                    return Cmd::msg(SubmitPromptMsg {
                        col_id: self.column.id.clone(),
                        prompt: self.prompt.value().trim().to_string(),
                    })
                }
                _ => {}
            }
        }
        update_prompt_area(&mut self.prompt, msg)
    }

    fn view(&mut self, width: i32, height: i32) -> String {
        let dw = dialog_width(90, width);
        self.prompt.set_width(dw.max(1) as usize);
        self.prompt.set_height((height - 10).clamp(4, 16) as usize);
        let title = format!("{} {}", self.column.emoji, self.column.name)
            .trim()
            .to_string()
            + " · column prompt";
        render_dialog(
            &title,
            dw,
            &[
                self.prompt.view(),
                String::new(),
                help_line(
                    dw,
                    &["enter", "save", "shift+enter", "newline", "esc", "cancel"],
                ),
            ],
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// --- columns manager ---

/// The columns dialog's active view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ColumnsMode {
    #[default]
    List,
    Editing,
    Confirming,
}

/// Lists and edits the pipeline's columns. Editing keeps the column's id
/// (and prompt), so existing cards stay attached across a rename. Removal
/// asks for confirmation first.
pub(crate) struct ColumnsDialog {
    pub columns: Vec<Column>,
    pub idx: usize,
    pub mode: ColumnsMode,
    /// name, emoji
    pub inputs: Vec<Text>,
    pub focus: usize,
    /// The column being edited; the default value means the form adds a
    /// new column.
    pub editing: Column,
    /// The column awaiting delete confirmation.
    pub deleting: Column,
    confirm_keys: ConfirmKeyMap,
}

const COLUMN_FIELDS: [(&str, &str); 2] = [("Name", "Review"), ("Emoji", "\u{1f50d} (optional)")];

impl ColumnsDialog {
    pub(crate) fn new(columns: Vec<Column>) -> Self {
        ColumnsDialog {
            columns,
            idx: 0,
            mode: ColumnsMode::List,
            inputs: Vec::new(),
            focus: 0,
            editing: Column::default(),
            deleting: Column::default(),
            confirm_keys: default_confirm_key_map(),
        }
    }

    /// Refreshes the list after an add, edit or delete and returns to the
    /// list view, keeping the cursor position (clamped).
    pub(crate) fn set_columns(&mut self, columns: Vec<Column>) {
        self.refresh_columns(columns);
        self.mode = ColumnsMode::List;
        self.editing = Column::default();
        self.deleting = Column::default();
        self.inputs.clear();
    }

    /// Updates the list data without leaving the current view.
    pub(crate) fn refresh_columns(&mut self, columns: Vec<Column>) {
        self.columns = columns;
        self.idx = self.idx.min(self.columns.len().saturating_sub(1));
    }

    /// Moves the cursor to the column with the given id, if present.
    pub(crate) fn select_column(&mut self, id: &str) {
        if let Some(i) = self.columns.iter().position(|c| c.id == id) {
            self.idx = i;
        }
    }

    /// Opens the add/edit form; `editing` pre-fills the fields.
    fn start_form(&mut self, editing: Column) -> Cmd {
        self.mode = ColumnsMode::Editing;
        self.focus = 0;
        self.inputs = COLUMN_FIELDS
            .iter()
            .map(|(_, ph)| new_form_input(ph))
            .collect();
        self.inputs[0].set_value(editing.name.clone());
        self.inputs[1].set_value(editing.emoji.clone());
        self.editing = editing;
        self.inputs[0].focus()
    }

    fn update_confirming(&mut self, press: &KeyPressMsg) -> Cmd {
        let s = press.to_string();
        if key::matches(press, &[&self.confirm_keys.yes]) || s == "enter" {
            let id = std::mem::take(&mut self.deleting).id;
            self.mode = ColumnsMode::List;
            return Cmd::msg(DeleteColumnMsg { id });
        }
        if key::matches(press, &[&self.confirm_keys.no]) || s == "esc" || s == "q" {
            self.mode = ColumnsMode::List;
            self.deleting = Column::default();
        }
        Cmd::none()
    }

    /// Asks the model to reorder the selected column by `delta` positions.
    fn move_column(&self, delta: i32) -> Cmd {
        match self.columns.get(self.idx) {
            Some(c) => Cmd::msg(MoveColumnMsg {
                id: c.id.clone(),
                delta,
            }),
            None => Cmd::none(),
        }
    }

    fn update_editing(&mut self, msg: &Msg, press: &KeyPressMsg) -> Cmd {
        let n = self.inputs.len();
        match press.to_string().as_str() {
            "esc" => {
                self.mode = ColumnsMode::List;
                self.editing = Column::default();
                self.inputs.clear();
                Cmd::none()
            }
            "tab" | "down" => self.set_focus((self.focus + 1) % n),
            "shift+tab" | "up" => self.set_focus((self.focus + n - 1) % n),
            "enter" => {
                // The id and prompt ride along untouched: the form only
                // edits the display fields.
                let mut column = self.editing.clone();
                column.name = self.inputs[0].value().trim().to_string();
                column.emoji = self.inputs[1].value().trim().to_string();
                Cmd::msg(SubmitColumnMsg {
                    column,
                    old_id: self.editing.id.clone(),
                })
            }
            _ => self.inputs[self.focus].update(msg),
        }
    }

    fn set_focus(&mut self, focus: usize) -> Cmd {
        self.inputs[self.focus].blur();
        self.focus = focus;
        self.inputs[self.focus].focus()
    }

    fn view_form(&self, dw: i32) -> String {
        let st = styles::current();
        let mut rows = Vec::with_capacity(COLUMN_FIELDS.len() * 2);
        for (i, (label, _)) in COLUMN_FIELDS.iter().enumerate() {
            let label = if i == self.focus {
                st.highlight_white_style.render(label)
            } else {
                st.secondary_style.render(label)
            };
            rows.push(label);
            rows.push(self.inputs[i].view());
        }
        let title = if self.editing.id.is_empty() {
            "Add column"
        } else {
            "Edit column"
        };
        render_dialog(
            title,
            dw,
            &[
                join_vertical(&rows),
                String::new(),
                help_line(dw, &["enter", "save", "tab", "next field", "esc", "back"]),
            ],
        )
    }
}

impl Dialog for ColumnsDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: &Msg) -> Cmd {
        let Some(press) = press_of(msg) else {
            return Cmd::none();
        };
        match self.mode {
            ColumnsMode::Editing => return self.update_editing(msg, press),
            ColumnsMode::Confirming => return self.update_confirming(press),
            ColumnsMode::List => {}
        }
        match press.to_string().as_str() {
            "esc" | "q" => return close_dialog(),
            "up" | "k" => self.idx = self.idx.saturating_sub(1),
            "down" | "j" => self.idx = (self.idx + 1).min(self.columns.len().saturating_sub(1)),
            "a" | "n" => return self.start_form(Column::default()),
            "e" | "enter" => {
                if let Some(c) = self.columns.get(self.idx).cloned() {
                    return self.start_form(c);
                }
            }
            "p" => {
                // The prompt is long-form: hand it to the dedicated editor.
                if let Some(column) = self.columns.get(self.idx).cloned() {
                    return Cmd::msg(EditColumnPromptMsg { column });
                }
            }
            "shift+up" | "K" => return self.move_column(-1),
            "shift+down" | "J" => return self.move_column(1),
            "x" | "d" | "backspace" | "delete" => {
                if let Some(c) = self.columns.get(self.idx).cloned() {
                    self.mode = ColumnsMode::Confirming;
                    self.deleting = c;
                }
            }
            _ => {}
        }
        Cmd::none()
    }

    fn view(&mut self, width: i32, _height: i32) -> String {
        let st = styles::current();
        let dw = dialog_width(70, width);
        match self.mode {
            ColumnsMode::Editing => return self.view_form(dw),
            ColumnsMode::Confirming => {
                let name = format!("{} {}", self.deleting.emoji, self.deleting.name);
                return render_dialog(
                    "Remove column?",
                    dw,
                    &[
                        st.base_style.render(&trunc(&sanitize(name.trim()), dw)),
                        st.muted_style
                            .render("A column that still has cards cannot be removed."),
                        String::new(),
                        help_line(
                            dw,
                            &[
                                &self.confirm_keys.yes.help().key,
                                "remove",
                                &format!("{}/esc", self.confirm_keys.no.help().key),
                                "cancel",
                            ],
                        ),
                    ],
                );
            }
            ColumnsMode::List => {}
        }

        let total = self.columns.len() as i32;
        let rows: Vec<String> = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut name_style = st
                    .base_style
                    .clone()
                    .foreground(column_header_color(i as i32, total));
                let mut marker = "  ".to_string();
                if i == self.idx {
                    marker = st.success_style.render("\u{276f} ");
                    name_style = name_style.bold(true);
                }
                let label = format!("{} {}", c.emoji, c.name);
                let mut line = marker + &name_style.render(&sanitize(label.trim()));
                let prompt = fields(&sanitize(&c.prompt));
                if !prompt.is_empty() {
                    line += &st.muted_style.render(&format!("  {prompt}"));
                }
                trunc(&line, dw)
            })
            .collect();

        render_dialog(
            "Columns",
            dw,
            &[
                join_vertical(&rows),
                String::new(),
                help_line(
                    dw,
                    &[
                        "a",
                        "add",
                        "e",
                        "edit",
                        "p",
                        "prompt",
                        "x",
                        "remove",
                        "shift+\u{2191}\u{2193}",
                        "reorder",
                        "\u{2191}\u{2193}",
                        "select",
                        "esc",
                        "close",
                    ],
                ),
            ],
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// --- projects manager ---

/// The projects dialog's active view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ProjectsMode {
    #[default]
    List,
    Picking,
    Editing,
    Confirming,
}

/// Lists and edits the projects stored in the user's global config file.
/// Adding a project starts with a directory picker, then a pre-filled form;
/// editing opens the same form pre-filled from the selected project.
pub(crate) struct ProjectsDialog {
    pub projects: Vec<Project>,
    pub idx: usize,
    pub mode: ProjectsMode,
    pub picker: Option<DirPicker>,
    /// name, path, agent
    pub inputs: Vec<Text>,
    pub focus: usize,
    /// The original name of the project being edited; empty when adding.
    pub editing: String,
    /// The name of the project awaiting delete confirmation.
    pub deleting: String,
    confirm_keys: ConfirmKeyMap,
}

const PROJECT_FIELDS: [(&str, &str); 3] = [
    ("Name", "my-project"),
    ("Path", "/path/to/git/repository"),
    ("Agent", "default (or any agent ref)"),
];

impl ProjectsDialog {
    pub(crate) fn new(projects: Vec<Project>) -> Self {
        ProjectsDialog {
            projects,
            idx: 0,
            mode: ProjectsMode::List,
            picker: None,
            inputs: Vec::new(),
            focus: 0,
            editing: String::new(),
            deleting: String::new(),
            confirm_keys: default_confirm_key_map(),
        }
    }

    /// Refreshes the list after an add, edit or delete and returns to the
    /// list view, keeping the cursor position (clamped).
    pub(crate) fn set_projects(&mut self, projects: Vec<Project>) {
        self.refresh_projects(projects);
        self.mode = ProjectsMode::List;
        self.editing.clear();
        self.deleting.clear();
        self.inputs.clear();
    }

    /// Updates the list data without leaving the current view.
    pub(crate) fn refresh_projects(&mut self, projects: Vec<Project>) {
        self.projects = projects;
        self.idx = self.idx.min(self.projects.len().saturating_sub(1));
    }

    /// Moves the cursor to the named project, if present.
    pub(crate) fn select_project(&mut self, name: &str) {
        if let Some(i) = self.projects.iter().position(|p| p.name == name) {
            self.idx = i;
        }
    }

    /// Opens the add/edit form. `editing` is the original name of the
    /// project being edited, or empty when adding.
    pub(crate) fn start_form(&mut self, editing: &str, name: &str, path: &str, agent: &str) -> Cmd {
        self.mode = ProjectsMode::Editing;
        self.editing = editing.to_string();
        self.focus = 0;
        self.inputs = PROJECT_FIELDS
            .iter()
            .map(|(_, ph)| new_form_input(ph))
            .collect();
        self.inputs[0].set_value(name);
        self.inputs[1].set_value(path);
        self.inputs[2].set_value(agent);
        self.inputs[0].focus()
    }

    fn update_confirming(&mut self, press: &KeyPressMsg) -> Cmd {
        let s = press.to_string();
        if key::matches(press, &[&self.confirm_keys.yes]) || s == "enter" {
            let name = std::mem::take(&mut self.deleting);
            self.mode = ProjectsMode::List;
            return Cmd::msg(DeleteProjectMsg { name });
        }
        if key::matches(press, &[&self.confirm_keys.no]) || s == "esc" || s == "q" {
            self.mode = ProjectsMode::List;
            self.deleting.clear();
        }
        Cmd::none()
    }

    /// Asks the model to reorder the selected project by `delta` positions.
    fn move_project(&self, delta: i32) -> Cmd {
        match self.projects.get(self.idx) {
            Some(p) => Cmd::msg(MoveProjectMsg {
                name: p.name.clone(),
                delta,
            }),
            None => Cmd::none(),
        }
    }

    /// Drives the directory picker; a picked directory pre-fills the add
    /// form. When the picker was opened from a form in progress (ctrl+o),
    /// only the path field is replaced and esc returns to the form.
    fn update_picking(&mut self, msg: &Msg) -> Cmd {
        let Some(picker) = self.picker.as_mut() else {
            self.mode = ProjectsMode::List;
            return Cmd::none();
        };
        let (chosen, done, cmd) = picker.update(msg);
        if !chosen.is_empty() {
            if !self.inputs.is_empty() {
                self.mode = ProjectsMode::Editing;
                self.inputs[1].set_value(chosen);
                return Cmd::none();
            }
            let base = Path::new(&chosen)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| chosen.clone());
            return self.start_form("", &base, &chosen, "");
        }
        if done {
            self.mode = if self.inputs.is_empty() {
                ProjectsMode::List
            } else {
                ProjectsMode::Editing
            };
        }
        cmd
    }

    fn update_editing(&mut self, msg: &Msg, press: &KeyPressMsg) -> Cmd {
        let n = self.inputs.len();
        match press.to_string().as_str() {
            "esc" => {
                self.mode = ProjectsMode::List;
                self.editing.clear();
                self.inputs.clear();
                Cmd::none()
            }
            "ctrl+o" => {
                // Re-open the browser, starting from the path typed so far.
                self.mode = ProjectsMode::Picking;
                self.picker = Some(DirPicker::new(&picker_start_dir(
                    self.inputs[1].value().trim(),
                )));
                Cmd::none()
            }
            "tab" | "down" => self.set_focus((self.focus + 1) % n),
            "shift+tab" | "up" => self.set_focus((self.focus + n - 1) % n),
            "enter" => Cmd::msg(SubmitProjectMsg {
                project: Project {
                    name: self.inputs[0].value().trim().to_string(),
                    path: self.inputs[1].value().trim().to_string(),
                    agent: self.inputs[2].value().trim().to_string(),
                },
                old_name: self.editing.clone(),
            }),
            _ => self.inputs[self.focus].update(msg),
        }
    }

    fn set_focus(&mut self, focus: usize) -> Cmd {
        self.inputs[self.focus].blur();
        self.focus = focus;
        self.inputs[self.focus].focus()
    }

    fn view_form(&self, dw: i32) -> String {
        let st = styles::current();
        let mut rows = Vec::with_capacity(PROJECT_FIELDS.len() * 2);
        for (i, (label, _)) in PROJECT_FIELDS.iter().enumerate() {
            let label = if i == self.focus {
                st.highlight_white_style.render(label)
            } else {
                st.secondary_style.render(label)
            };
            rows.push(label);
            rows.push(self.inputs[i].view());
        }
        let title = if self.editing.is_empty() {
            "Add project"
        } else {
            "Edit project"
        };
        render_dialog(
            title,
            dw,
            &[
                join_vertical(&rows),
                String::new(),
                help_line(
                    dw,
                    &[
                        "enter",
                        "save",
                        "tab",
                        "next field",
                        "ctrl+o",
                        "browse",
                        "esc",
                        "back",
                    ],
                ),
            ],
        )
    }
}

impl Dialog for ProjectsDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: &Msg) -> Cmd {
        let Some(press) = press_of(msg) else {
            return Cmd::none();
        };
        match self.mode {
            ProjectsMode::Picking => return self.update_picking(msg),
            ProjectsMode::Editing => return self.update_editing(msg, press),
            ProjectsMode::Confirming => return self.update_confirming(press),
            ProjectsMode::List => {}
        }
        match press.to_string().as_str() {
            "esc" | "q" => return close_dialog(),
            "up" | "k" => self.idx = self.idx.saturating_sub(1),
            "down" | "j" => self.idx = (self.idx + 1).min(self.projects.len().saturating_sub(1)),
            "a" | "n" => {
                self.mode = ProjectsMode::Picking;
                self.picker = Some(DirPicker::new(&picker_start_dir("")));
            }
            "e" | "enter" => {
                if let Some(p) = self.projects.get(self.idx).cloned() {
                    return self.start_form(&p.name, &p.name, &p.path, &p.agent);
                }
            }
            "shift+up" | "K" => return self.move_project(-1),
            "shift+down" | "J" => return self.move_project(1),
            "x" | "d" | "backspace" | "delete" => {
                if let Some(p) = self.projects.get(self.idx) {
                    self.mode = ProjectsMode::Confirming;
                    self.deleting = p.name.clone();
                }
            }
            _ => {}
        }
        Cmd::none()
    }

    fn view(&mut self, width: i32, _height: i32) -> String {
        let st = styles::current();
        let dw = dialog_width(70, width);
        match self.mode {
            ProjectsMode::Picking => {
                let body = self.picker.as_mut().map(|p| p.view(dw)).unwrap_or_default();
                return render_dialog(
                    "Add project · select repository",
                    dw,
                    &[
                        body,
                        String::new(),
                        help_line(
                            dw,
                            &[
                                "↑↓",
                                "select",
                                "enter",
                                "open/pick",
                                "backspace",
                                "up",
                                "esc",
                                "back",
                            ],
                        ),
                    ],
                );
            }
            ProjectsMode::Editing => return self.view_form(dw),
            ProjectsMode::Confirming => {
                return render_dialog(
                    "Remove project?",
                    dw,
                    &[
                        st.base_style.render(&trunc(&sanitize(&self.deleting), dw)),
                        st.muted_style
                            .render("Removes it from the config; existing cards are unaffected."),
                        String::new(),
                        help_line(
                            dw,
                            &[
                                &self.confirm_keys.yes.help().key,
                                "remove",
                                &format!("{}/esc", self.confirm_keys.no.help().key),
                                "cancel",
                            ],
                        ),
                    ],
                );
            }
            ProjectsMode::List => {}
        }

        let mut rows = Vec::new();
        if self.projects.is_empty() {
            rows.push(
                st.muted_style
                    .clone()
                    .italic(true)
                    .render("No projects yet — press a to add one."),
            );
        }
        for (i, p) in self.projects.iter().enumerate() {
            let mut name_style = st.base_style.clone().foreground(project_color_at(i as i32));
            let mut marker = "  ".to_string();
            if i == self.idx {
                marker = st.success_style.render("❯ ");
                name_style = name_style.bold(true);
            }
            let agent = if p.agent.is_empty() {
                DEFAULT_AGENT
            } else {
                &p.agent
            };
            let line = marker
                + &name_style.render(&sanitize(&p.name))
                + &st
                    .muted_style
                    .render(&format!("  {}  ·  ", sanitize(&p.path)))
                + &st.secondary_style.render(&sanitize(agent));
            rows.push(trunc(&line, dw));
        }

        render_dialog(
            "Projects",
            dw,
            &[
                join_vertical(&rows),
                String::new(),
                help_line(
                    dw,
                    &[
                        "a",
                        "add",
                        "e",
                        "edit",
                        "x",
                        "remove",
                        "shift+↑↓",
                        "reorder",
                        "↑↓",
                        "select",
                        "esc",
                        "close",
                    ],
                ),
            ],
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// --- diff viewer ---

/// Shows a card's worktree diff in a scrollable viewport. The agent may
/// still be working, so r reloads the diff in place.
pub(crate) struct DiffDialog {
    pub card_id: String,
    pub title: String,
    pub view: Viewport,
    bar: scrollbar::Model,
    pub empty: bool,
}

/// Caps how much diff the viewer renders: colorizing and holding hundreds
/// of thousands of styled lines would freeze the UI.
const MAX_DIFF_BYTES: usize = 1 << 20;

impl DiffDialog {
    pub(crate) fn new(card_id: &str, title: &str, diff: &str, offset: i32) -> Self {
        // Both the title (agent-controlled) and the diff (repository
        // content) are untrusted; strip terminal controls before rendering.
        let title = fields(&sanitize(title));
        let mut diff = sanitize(diff);
        if diff.len() > MAX_DIFF_BYTES {
            let mut limit = MAX_DIFF_BYTES;
            while !diff.is_char_boundary(limit) {
                limit -= 1;
            }
            let cut = diff[..limit].rfind('\n').unwrap_or(limit);
            diff.truncate(cut);
            diff.push_str("\n\n… diff truncated — open the worktree to see the rest");
        }
        let empty = diff.trim().is_empty();
        let mut view = Viewport::new();
        if !empty {
            view.set_content(&colorize_diff(&diff));
            view.set_y_offset(offset);
        }
        DiffDialog {
            card_id: card_id.to_string(),
            title,
            view,
            bar: scrollbar::Model::new(),
            empty,
        }
    }
}

/// A scroll fraction (0..1) as a percentage string.
fn percent_label(frac: f64) -> String {
    format!("{}%", ((frac * 100.0) as i32).clamp(0, 100))
}

impl Dialog for DiffDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: &Msg) -> Cmd {
        if let Some(press) = press_of(msg) {
            match press.to_string().as_str() {
                "esc" | "q" | "d" => return close_dialog(),
                "r" => {
                    return Cmd::msg(ReloadDiffMsg {
                        card_id: self.card_id.clone(),
                        title: self.title.clone(),
                        offset: self.view.y_offset(),
                    })
                }
                _ => {}
            }
        }
        self.view.update(msg);
        Cmd::none()
    }

    fn view(&mut self, width: i32, height: i32) -> String {
        let st = styles::current();
        let dw = dialog_width(110, width);
        let h = (height - 6).clamp(5, 40);
        let title = format!("Diff · {}", self.title);
        if self.empty {
            return render_dialog(
                &title,
                dw,
                &[
                    st.muted_style
                        .clone()
                        .italic(true)
                        .render("No changes yet."),
                    String::new(),
                    help_line(dw, &["r", "refresh", "esc", "close"]),
                ],
            );
        }
        self.view.set_width(dw - scrollbar::WIDTH as i32);
        self.view.set_height(h);
        // Re-clamp the offset now that the real dimensions are known: it
        // may have been restored (refresh) or invalidated (resize, shrunken
        // diff) while the viewport height was still zero.
        self.view.set_y_offset(self.view.y_offset());

        // Scrollbar column, kept even when the content fits so the layout
        // is stable across refreshes.
        self.bar
            .set_dimensions(h as usize, self.view.total_line_count() as usize);
        self.bar.set_scroll_offset(self.view.y_offset() as usize);
        let mut bar = self.bar.view();
        if bar.is_empty() {
            bar = " \n".repeat(h as usize).trim_end_matches('\n').to_string();
        }
        let body = lipgloss::join_horizontal(Position::Left, &[&self.view.view(), &bar]);
        let scroll = format!("scroll {}", percent_label(self.view.scroll_percent()));
        render_dialog(
            &title,
            dw,
            &[
                body,
                String::new(),
                help_line(dw, &["↑↓", &scroll, "r", "refresh", "esc", "close"]),
            ],
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// --- delete confirmation ---

pub(crate) struct ConfirmDialog {
    card: Card,
    keys: ConfirmKeyMap,
}

impl ConfirmDialog {
    pub(crate) fn new(card: Card) -> Self {
        ConfirmDialog {
            card,
            keys: default_confirm_key_map(),
        }
    }
}

impl Dialog for ConfirmDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: &Msg) -> Cmd {
        let Some(press) = press_of(msg) else {
            return Cmd::none();
        };
        let s = press.to_string();
        if key::matches(press, &[&self.keys.yes]) || s == "enter" {
            return Cmd::msg(ConfirmDeleteMsg {
                card_id: self.card.id.clone(),
            });
        }
        if key::matches(press, &[&self.keys.no]) || s == "esc" || s == "q" {
            return close_dialog();
        }
        Cmd::none()
    }

    fn view(&mut self, width: i32, _height: i32) -> String {
        let st = styles::current();
        let dw = dialog_width(60, width);
        render_dialog(
            "Delete card?",
            dw,
            &[
                st.base_style
                    .render(&trunc(&sanitize(&self.card.title), dw)),
                st.muted_style
                    .render("Kills the agent session and deletes its worktree and branch."),
                String::new(),
                help_line(
                    dw,
                    &[
                        &self.keys.yes.help().key,
                        "delete",
                        &format!("{}/esc", self.keys.no.help().key),
                        "cancel",
                    ],
                ),
            ],
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// --- help ---

pub(crate) struct HelpDialog;

impl Dialog for HelpDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: &Msg) -> Cmd {
        if press_of(msg).is_some() {
            return close_dialog();
        }
        Cmd::none()
    }

    fn view(&mut self, width: i32, _height: i32) -> String {
        let st = styles::current();
        let k = &*KEYS;
        let dw = dialog_width(64, width);
        let editor_desc = format!(
            "{} ($DOCKER_AGENT_BOARD_EDITOR, default code)",
            k.editor.help().desc
        );
        let bindings: Vec<(String, String)> = [
            (&k.new, "create a card (launches an agent in a worktree)"),
            (&k.attach, k.attach.help().desc.as_str()),
            (&k.diff, "view the card's worktree diff"),
            (&k.editor, editor_desc.as_str()),
            (&k.shell, k.shell.help().desc.as_str()),
        ]
        .iter()
        .map(|(b, d)| (b.help().key.clone(), (*d).to_string()))
        .chain([
            (
                "[ / ]".to_string(),
                "move card (forward sends the column's prompt)".to_string(),
            ),
            (k.move_to.help().key.clone(), k.move_to.help().desc.clone()),
            (
                k.delete.help().key.clone(),
                "delete card, its session and worktree".to_string(),
            ),
            (
                k.projects.help().key.clone(),
                k.projects.help().desc.clone(),
            ),
            (
                k.columns.help().key.clone(),
                "manage columns (add, edit, reorder, remove)".to_string(),
            ),
            (
                k.prompt.help().key.clone(),
                "edit the selected column's prompt".to_string(),
            ),
            (
                "←↓↑→ hjkl".to_string(),
                "navigate (g/G first/last card)".to_string(),
            ),
            (
                "mouse".to_string(),
                "click selects · double-click attaches · drag moves · wheel scrolls".to_string(),
            ),
            (
                k.quit.help().key.clone(),
                "quit (agents keep running in tmux)".to_string(),
            ),
        ])
        .collect();
        // Same row styling as the main TUI's help dialog.
        let key_style = st
            .dialog_help_style
            .clone()
            .foreground(st.text_secondary)
            .bold(true)
            .width(12);
        let mut rows: Vec<String> = bindings
            .iter()
            .map(|(key, desc)| key_style.render(key) + &st.dialog_help_style.render(desc))
            .collect();
        rows.push(String::new());
        rows.push(
            st.muted_style
                .render("Projects, columns, and their prompts are stored in the global"),
        );
        rows.push(st.muted_style.render(&format!(
            "config file ({}).",
            trunc(&config_path_hint(), dw - 8)
        )));
        render_dialog("Help", dw, &[join_vertical(&rows)])
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
