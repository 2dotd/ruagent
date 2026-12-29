//! Port of `pkg/board/tui/dirpicker.go`: a minimal directory browser used
//! to pick a project's repository.

use std::path::Path;

use ruagent_tui::components::toolcommon::truncate_text;
use ruagent_tui::core::input::Text;
use ruagent_tui::styles;
use ruagent_tui::tea::{Cmd, KeyPressMsg, Msg};

use super::{clamp, sanitize};

/// Distinguishes the rows of the directory picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerEntryKind {
    /// Selects the directory currently being browsed.
    UseDir,
    /// Navigates to the parent directory.
    Parent,
    /// Navigates into a subdirectory.
    Dir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PickerEntry {
    pub label: String,
    pub path: String,
    pub kind: PickerEntryKind,
    pub git: bool,
}

/// Caps the directory list height.
const PICKER_VISIBLE_ROWS: i32 = 12;

/// Type to filter, enter descends, picking the current directory confirms.
/// Embedded in the projects dialog rather than being a dialog itself.
pub(crate) struct DirPicker {
    pub dir: String,
    entries: Vec<PickerEntry>,
    pub filtered: Vec<PickerEntry>,
    pub selected: usize,
    filter: Text,
    load_err: Option<String>,
}

/// Where browsing starts: the given hint when it is an existing directory,
/// otherwise the home directory.
pub(crate) fn picker_start_dir(hint: &str) -> String {
    if !hint.is_empty() && Path::new(hint).is_dir() {
        return hint.to_string();
    }
    let home = ruagent_support::paths::get_home_dir();
    if !home.as_os_str().is_empty() {
        return home.to_string_lossy().into_owned();
    }
    "/".into()
}

/// Go `filepath.Dir` for the absolute paths the picker browses.
fn parent_of(dir: &str) -> String {
    match Path::new(dir).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
        _ => dir.to_string(),
    }
}

/// Cheaply reports whether `dir` looks like a git repository root.
fn is_git_dir(dir: &str) -> bool {
    Path::new(dir).join(".git").exists()
}

impl DirPicker {
    pub(crate) fn new(start: &str) -> Self {
        let mut filter = Text::new_text();
        filter.set_styles(styles::current().dialog_input_style.clone());
        filter.placeholder = "Type to filter directories…".into();
        let _ = filter.focus();
        let mut p = DirPicker {
            dir: String::new(),
            entries: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            filter,
            load_err: None,
        };
        p.load(start);
        p
    }

    /// Reads `dir`'s subdirectories (hidden ones excluded) and resets the
    /// filter.
    fn load(&mut self, dir: &str) {
        self.dir = dir.to_string();
        self.filter.set_value("");
        self.load_err = None;
        self.entries = vec![PickerEntry {
            label: "use this directory".into(),
            path: dir.to_string(),
            kind: PickerEntryKind::UseDir,
            git: is_git_dir(dir),
        }];
        let parent = parent_of(dir);
        if parent != dir {
            self.entries.push(PickerEntry {
                label: "..".into(),
                path: parent,
                kind: PickerEntryKind::Parent,
                git: false,
            });
        }

        match std::fs::read_dir(dir) {
            Ok(rd) => {
                // Go's os.ReadDir returns entries sorted by name.
                let mut names: Vec<String> = rd
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.starts_with('.'))
                    .collect();
                names.sort();
                for name in names {
                    let path = Path::new(dir).join(&name).to_string_lossy().into_owned();
                    let git = is_git_dir(&path);
                    self.entries.push(PickerEntry {
                        label: name,
                        path,
                        kind: PickerEntryKind::Dir,
                        git,
                    });
                }
            }
            Err(e) => self.load_err = Some(e.to_string()),
        }
        self.apply_filter();
    }

    /// Narrows the subdirectory rows to those matching the filter; the
    /// fixed rows always stay.
    fn apply_filter(&mut self) {
        let query = self.filter.value().trim().to_lowercase();
        self.filtered = self
            .entries
            .iter()
            .filter(|e| {
                query.is_empty()
                    || e.kind != PickerEntryKind::Dir
                    || e.label.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        self.selected = self.selected.min(self.filtered.len().saturating_sub(1));
    }

    /// Handles one key press. Returns the chosen directory (empty until
    /// one is picked) and whether the picker is done (picked or cancelled).
    pub(crate) fn update(&mut self, msg: &Msg) -> (String, bool, Cmd) {
        let Some(key) = msg.downcast_ref::<KeyPressMsg>() else {
            return (String::new(), false, Cmd::none());
        };
        match key.to_string().as_str() {
            "esc" => return (String::new(), true, Cmd::none()),
            "up" => {
                self.selected = self.selected.saturating_sub(1);
                return (String::new(), false, Cmd::none());
            }
            "down" => {
                self.selected = (self.selected + 1).min(self.filtered.len().saturating_sub(1));
                return (String::new(), false, Cmd::none());
            }
            "enter" => {
                let Some(entry) = self.filtered.get(self.selected).cloned() else {
                    return (String::new(), false, Cmd::none());
                };
                if entry.kind == PickerEntryKind::UseDir {
                    return (entry.path, true, Cmd::none());
                }
                self.load(&entry.path);
                self.selected = 0;
                return (String::new(), false, Cmd::none());
            }
            "backspace" if self.filter.value().is_empty() => {
                // With an empty filter, backspace walks up one directory.
                let parent = parent_of(&self.dir);
                if parent != self.dir {
                    self.load(&parent);
                    self.selected = 0;
                }
                return (String::new(), false, Cmd::none());
            }
            _ => {}
        }
        let cmd = self.filter.update(msg);
        self.apply_filter();
        (String::new(), false, cmd)
    }

    /// Renders the picker's content (the surrounding dialog chrome is the
    /// caller's).
    pub(crate) fn view(&mut self, width: i32) -> String {
        let st = styles::current();
        self.filter.set_width(width.max(0) as usize);
        let tw = width as isize;
        let mut lines = vec![
            st.muted_style
                .render(&truncate_text(&sanitize(&self.dir), tw)),
            self.filter.view(),
            String::new(),
        ];

        // Window the list around the selection.
        let n = self.filtered.len() as i32;
        let sel = self.selected as i32;
        let start = clamp(
            sel - PICKER_VISIBLE_ROWS + 1,
            0,
            (n - PICKER_VISIBLE_ROWS).max(0),
        );
        let end = (start + PICKER_VISIBLE_ROWS).min(n);
        for i in start..end {
            lines.push(self.render_entry(&self.filtered[i as usize], i == sel, width));
        }
        if let Some(err) = &self.load_err {
            lines.push(st.error_style.render(&truncate_text(&sanitize(err), tw)));
        } else if end < n {
            lines.push(st.muted_style.render(&truncate_text("… more", tw)));
        }
        lines.join("\n")
    }

    fn render_entry(&self, entry: &PickerEntry, selected: bool, width: i32) -> String {
        let st = styles::current();
        let (marker, style) = if selected {
            (st.success_style.render("❯ "), &st.highlight_white_style)
        } else {
            ("  ".to_string(), &st.base_style)
        };
        let (label, suffix) = match entry.kind {
            PickerEntryKind::UseDir => (
                format!("◉ {}", entry.label),
                if entry.git {
                    st.success_style.render("  git repository")
                } else {
                    st.warning_style.render("  not a git repository")
                },
            ),
            PickerEntryKind::Parent => ("📁 ..".to_string(), String::new()),
            PickerEntryKind::Dir => (
                format!("📁 {}", sanitize(&entry.label)),
                if entry.git {
                    st.success_style.render(" ●")
                } else {
                    String::new()
                },
            ),
        };
        marker + &style.render(&truncate_text(&label, (width - 4) as isize)) + &suffix
    }
}
