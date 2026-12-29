//! Port of `docker-agent/pkg/tui/dialog/file_picker.go`.

use std::any::Any;
use std::path::{Path, PathBuf};

use ruagent_support::fsx::VcsMatcher;

use crate::bubbles::key::{self, Binding};
use crate::components::scrollview;
use crate::components::toolcommon::truncate_text_left;
use crate::core::cmd_handler;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{close_dialog_cmd, handle_quit, help_keys_width, new_content};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::picker::{PickerCore, PickerLayout};
use crate::human_size::human_size;
use crate::messages::{InsertFileRefMsg, ThemeChangedMsg};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, Msg, PasteMsg, WindowSizeMsg};

#[derive(Debug, Clone)]
pub(crate) struct FileEntry {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) is_dir: bool,
    pub(crate) size: i64,
}

// FILE_PICKER_LIST_OVERHEAD = title(1) + space(1) + dir(1) + input(1) +
// separator(1) + space(1) + help row(2) + borders/padding(3)
const FILE_PICKER_LIST_OVERHEAD: i32 = 11;
// FILE_PICKER_LIST_START_Y = border(1) + padding(1) + title(1) + space(1) +
// dir(1) + input(1) + separator(1)
const FILE_PICKER_LIST_START_Y: i32 = 7;

const FILE_PICKER_LAYOUT: PickerLayout = PickerLayout {
    width_percent: 80,
    min_width: 60,
    max_width: 120,
    height_percent: 70,
    max_height: 30,
    list_overhead: FILE_PICKER_LIST_OVERHEAD,
    list_start_offset: FILE_PICKER_LIST_START_Y,
};

/// File-picker-specific visibility toggles on top of `PickerKeyMap`
/// (`filePickerKeyMap`).
#[derive(Debug, Clone)]
pub(crate) struct FilePickerKeyMap {
    pub(crate) toggle_hidden: Binding,
    pub(crate) toggle_ignored: Binding,
}

pub(crate) fn default_file_picker_key_map() -> FilePickerKeyMap {
    FilePickerKeyMap {
        toggle_hidden: Binding::new()
            .with_keys(&["alt+h", "˙", "alt+˙"])
            .with_help("alt+h", "toggle hidden"),
        toggle_ignored: Binding::new()
            .with_keys(&["alt+i", "ˆ", "alt+ˆ", "\u{0302}", "alt+\u{0302}"])
            .with_help("alt+i", "toggle ignored"),
    }
}

/// File picker dialog for attaching files (`filePickerDialog`).
pub(crate) struct FilePickerDialog {
    pub(crate) core: PickerCore,
    pub(crate) fp_key_map: FilePickerKeyMap,
    pub(crate) current_dir: PathBuf,
    pub(crate) entries: Vec<FileEntry>,
    pub(crate) filtered: Vec<FileEntry>,
    pub(crate) err: Option<String>,
    pub(crate) show_hidden: bool,
    pub(crate) show_ignored: bool,
}

/// Creates a new file picker dialog for attaching files (`NewFilePickerDialog`).
pub fn new_file_picker_dialog(initial_path: &str) -> Box<dyn Dialog> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut start_dir = cwd.clone();
    let mut select_file: Option<String> = None;

    if !initial_path.is_empty() {
        let mut p = PathBuf::from(initial_path);
        if !p.is_absolute() {
            p = cwd.join(p);
        }
        if let Ok(info) = std::fs::metadata(&p) {
            if info.is_dir() {
                start_dir = p;
            } else {
                if let Some(parent) = p.parent() {
                    start_dir = parent.to_path_buf();
                }
                select_file = p.file_name().map(|n| n.to_string_lossy().into_owned());
            }
        } else if let Some(parent) = p.parent() {
            if std::fs::metadata(parent)
                .map(|m| m.is_dir())
                .unwrap_or(false)
            {
                start_dir = parent.to_path_buf();
            }
        }
    }

    let mut d = FilePickerDialog {
        core: PickerCore::new(FILE_PICKER_LAYOUT, "Type to filter files…"),
        fp_key_map: default_file_picker_key_map(),
        current_dir: start_dir,
        entries: Vec::new(),
        filtered: Vec::new(),
        err: None,
        show_hidden: false,
        show_ignored: false,
    };
    d.load_directory();

    if let Some(name) = select_file {
        if let Some(idx) = d.filtered.iter().position(|e| e.name == name) {
            d.core.selected = idx;
        }
    }

    Box::new(d)
}

impl FilePickerDialog {
    pub(crate) fn load_directory(&mut self) {
        self.entries.clear();
        self.filtered.clear();
        self.core.selected = 0;
        self.core.scrollview.set_scroll_offset(0);
        self.err = None;

        if let Some(parent) = self
            .current_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            self.entries.push(FileEntry {
                name: "..".to_string(),
                path: parent.to_path_buf(),
                is_dir: true,
                size: 0,
            });
        }

        let dir_str = self.current_dir.to_string_lossy();
        let vcs_matcher = VcsMatcher::new(&dir_str).ok().flatten();

        let read_dir = match std::fs::read_dir(&self.current_dir) {
            Ok(rd) => rd,
            Err(e) => {
                self.err = Some(e.to_string());
                return;
            }
        };

        let mut dir_entries: Vec<(String, PathBuf, bool, i64)> = Vec::new();
        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let path = item.path();
            let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let size = if is_dir {
                0
            } else {
                item.metadata().map(|m| m.len() as i64).unwrap_or(0)
            };
            dir_entries.push((name, path, is_dir, size));
        }
        dir_entries.sort_by(|a, b| a.0.cmp(&b.0));

        let should_ignore = |path: &Path| -> bool {
            vcs_matcher
                .as_ref()
                .is_some_and(|m| m.should_ignore(&path.to_string_lossy()))
        };

        for (name, path, is_dir, _) in &dir_entries {
            if !*is_dir {
                continue;
            }
            if !self.show_hidden && name.starts_with('.') {
                continue;
            }
            if !self.show_ignored && should_ignore(path) {
                continue;
            }
            self.entries.push(FileEntry {
                name: format!("{name}/"),
                path: path.clone(),
                is_dir: true,
                size: 0,
            });
        }

        for (name, path, is_dir, size) in &dir_entries {
            if *is_dir {
                continue;
            }
            if !self.show_hidden && name.starts_with('.') {
                continue;
            }
            if !self.show_ignored && should_ignore(path) {
                continue;
            }
            self.entries.push(FileEntry {
                name: name.clone(),
                path: path.clone(),
                is_dir: false,
                size: *size,
            });
        }

        self.filtered = self.entries.clone();
    }

    fn activate_selected(&mut self) -> Cmd {
        let Some(entry) = self.filtered.get(self.core.selected).cloned() else {
            return Cmd::none();
        };
        if entry.is_dir {
            self.current_dir = entry.path;
            self.core.text_input.set_value("");
            self.load_directory();
            return Cmd::none();
        }
        tea::sequence(vec![
            close_dialog_cmd(),
            cmd_handler(InsertFileRefMsg {
                file_path: entry.path.to_string_lossy().into_owned(),
            }),
        ])
    }

    fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.load_directory();
        self.filter_entries();
    }

    fn toggle_ignored(&mut self) {
        self.show_ignored = !self.show_ignored;
        self.load_directory();
        self.filter_entries();
    }

    pub(crate) fn filter_entries(&mut self) {
        let query = self.core.text_input.value().trim().to_lowercase();
        if query.is_empty() {
            self.filtered = self.entries.clone();
            self.core.selected = 0;
            self.core.scrollview.set_scroll_offset(0);
            return;
        }

        self.filtered.clear();
        for entry in &self.entries {
            if entry.name == ".." || entry.name.to_lowercase().contains(&query) {
                self.filtered.push(entry.clone());
            }
        }

        if self.core.selected >= self.filtered.len() {
            self.core.selected = 0;
        }
        self.core.scrollview.set_scroll_offset(0);
    }

    fn render_entry(&self, entry: &FileEntry, selected: bool, max_width: i32) -> String {
        let st = styles::current();
        let (name_style, desc_style) = if selected {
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

        let icon = if entry.is_dir { "📁 " } else { "📄 " };

        let max_name_len = (max_width - 20).max(1) as usize;
        let name = if entry.name.chars().count() > max_name_len {
            let prefix: String = entry.name.chars().take(max_name_len - 1).collect();
            format!("{prefix}…")
        } else {
            entry.name.clone()
        };

        let mut line = name_style.render(&format!("{icon}{name}"));
        if !entry.is_dir && entry.size > 0 {
            line.push_str(&desc_style.render(&format!(" {}", human_size(entry.size as f64))));
        }

        line
    }

    pub(crate) fn file_picker_help_keys_rows(
        &self,
        content_width: i32,
    ) -> (Vec<String>, Vec<String>) {
        let hidden_label = if self.show_hidden {
            "hide hidden"
        } else {
            "show hidden"
        };
        let ignored_label = if self.show_ignored {
            "hide ignored"
        } else {
            "show ignored"
        };
        let all: Vec<String> = [
            "↑/↓",
            "navigate",
            "enter",
            "select",
            "esc",
            "close",
            "alt+h",
            hidden_label,
            "alt+i",
            ignored_label,
        ]
        .into_iter()
        .map(String::from)
        .collect();
        if help_keys_width(&all) <= content_width {
            return (all, Vec::new());
        }
        (all[..8].to_vec(), all[8..].to_vec())
    }
}

pub(crate) fn truncate_dir(dir: &str, content_width: i32) -> String {
    let escaped = dir
        .replace('\n', r"\n")
        .replace('\r', r"\r")
        .replace('\t', r"\t");
    truncate_text_left(&escaped, (content_width - 4) as isize)
}

impl Sizeable for FilePickerDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.core.set_size(width, height)
    }
}

impl Model for FilePickerDialog {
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
            self.filter_entries();
            return cmd;
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(k, &[&self.core.key_map.escape]) {
                return close_dialog_cmd();
            }
            if key::matches(k, &[&self.core.key_map.up]) {
                let len = self.filtered.len();
                self.core.navigate(-1, len, None);
                return Cmd::none();
            }
            if key::matches(k, &[&self.core.key_map.down]) {
                let len = self.filtered.len();
                self.core.navigate(1, len, None);
                return Cmd::none();
            }
            if key::matches(k, &[&self.core.key_map.enter]) {
                return self.activate_selected();
            }
            if key::matches(k, &[&self.fp_key_map.toggle_hidden]) {
                self.toggle_hidden();
                return Cmd::none();
            }
            if key::matches(k, &[&self.fp_key_map.toggle_ignored]) {
                self.toggle_ignored();
                return Cmd::none();
            }
            let cmd = self.core.update_input(&msg);
            self.filter_entries();
            return cmd;
        }

        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, _, content_width) = self.core.dialog_size();
        self.core
            .text_input
            .set_width(content_width.max(0) as usize);

        let display_dir = truncate_dir(&self.current_dir.to_string_lossy(), content_width);
        let dir_line = styles::current()
            .muted_style
            .render(&format!("📁 {display_dir}"));

        let all_lines: Vec<String> = self
            .filtered
            .iter()
            .enumerate()
            .map(|(i, entry)| self.render_entry(entry, i == self.core.selected, content_width))
            .collect();

        self.core.update_scrollview_position();
        let len = all_lines.len();
        self.core.scrollview.set_content(all_lines, len);

        let scrollable_content = if let Some(err) = self.err.clone() {
            self.core.render_error_state(&err, content_width)
        } else if self.filtered.is_empty() {
            self.core
                .render_empty_state("No files found", content_width)
        } else {
            self.core.scrollview.view()
        };

        let region_width = self.core.region_width(content_width);
        let (help_row1, help_row2) = self.file_picker_help_keys_rows(region_width);
        let mut content = new_content(region_width);
        content
            .add_title("Attach File")
            .add_space()
            .add_content(&dir_line)
            .add_content(&self.core.text_input.view())
            .add_separator()
            .add_content(&scrollable_content)
            .add_space()
            .add_help_keys(&help_row1)
            .add_help_keys(&help_row2);

        styles::current()
            .dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for FilePickerDialog {
    fn position(&mut self) -> (i32, i32) {
        self.core.position()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.core.scrollview)
    }
}

#[cfg(test)]
#[path = "file_picker_test.rs"]
mod file_picker_test;

#[cfg(test)]
#[path = "file_picker_truncate_test.rs"]
mod file_picker_truncate_test;
