//! Port of `docker-agent/pkg/tui/dialog/working_dir_picker.go`.

use std::any::Any;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use ruagent_support::fsx::VcsMatcher;

use crate::bubbles::key::{self, Binding};
use crate::components::scrollview;
use crate::components::toolcommon::truncate_text_left;
use crate::core::cmd_handler;
use crate::core::input::Text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{center_position, handle_quit, new_content, BaseDialog};
use crate::dialog::common::dialog::{CloseDialogMsg, Dialog};
use crate::dialog::picker::{default_picker_key_map, PickerKeyMap};
use crate::lipgloss::{self, Position};
use crate::messages::SpawnSessionMsg;
use crate::service::tuistate;
use crate::styles;
use crate::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirSection {
    Browse,
    Recent,
    Pinned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirEntryKind {
    PinnedDir,
    RecentDir,
    UseThisDir,
    ParentDir,
    Dir,
}

#[derive(Debug, Clone)]
pub(crate) struct DirEntry {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) kind: DirEntryKind,
}

/// Shortens a path to fit within `max_width` display columns, prefixing with `…` when truncated.
pub(crate) fn truncate_path(path: &str, max_width: i32) -> String {
    let escaped = path
        .replace('\n', r"\n")
        .replace('\r', r"\r")
        .replace('\t', r"\t");
    truncate_text_left(&escaped, max_width as isize)
}

const DIR_PICKER_WIDTH_PERCENT: i32 = 80;
const DIR_PICKER_MIN_WIDTH: i32 = 50;
const DIR_PICKER_MAX_WIDTH: i32 = 120;
const DIR_PICKER_HEIGHT_PERCENT: i32 = 70;
const DIR_PICKER_MAX_HEIGHT: i32 = 150;

const DIR_PICKER_BORDER_WIDTH: i32 = 1;
const DIR_PICKER_HORIZ_PADDING: i32 = 2;
const DIR_PICKER_VERT_PADDING: i32 = 1;
const DIR_PICKER_HORIZ_CHROME: i32 = (DIR_PICKER_BORDER_WIDTH + DIR_PICKER_HORIZ_PADDING) * 2;
const DIR_PICKER_CONTENT_OFFSET_X: i32 = DIR_PICKER_BORDER_WIDTH + DIR_PICKER_HORIZ_PADDING;
const DIR_PICKER_CONTENT_OFFSET_Y: i32 = DIR_PICKER_BORDER_WIDTH + DIR_PICKER_VERT_PADDING;

const DIR_PICKER_HEADER_ROWS: i32 = 4;
const DIR_PICKER_BROWSE_FILTER_ROWS: i32 = 2;
const DIR_PICKER_FOOTER_ROWS: i32 = 2;

const DIR_PICKER_OVERHEAD_SIMPLE: i32 =
    DIR_PICKER_CONTENT_OFFSET_Y * 2 + DIR_PICKER_HEADER_ROWS + DIR_PICKER_FOOTER_ROWS;
const DIR_PICKER_OVERHEAD_BROWSE: i32 = DIR_PICKER_OVERHEAD_SIMPLE + DIR_PICKER_BROWSE_FILTER_ROWS;

const DIR_PICKER_LIST_START_SIMPLE: i32 = DIR_PICKER_CONTENT_OFFSET_Y + DIR_PICKER_HEADER_ROWS;
const DIR_PICKER_LIST_START_BROWSE: i32 =
    DIR_PICKER_LIST_START_SIMPLE + DIR_PICKER_BROWSE_FILTER_ROWS;

const DIR_PICKER_MAX_RECENT_DIRS: usize = 5;

const DIR_PICKER_STAR_PREFIX_WIDTH: i32 = 2;
const DIR_PICKER_INDENT_PREFIX_WIDTH: usize = 2;
const DIR_PICKER_FOLDER_ICON_WIDTH: i32 = 3;
const DIR_PICKER_TAB_GAP: usize = 4;
const DIR_PICKER_FILTER_CHAR_LIMIT: usize = 256;

const DIR_PICKER_SECTION_ORDER: [DirSection; 3] =
    [DirSection::Browse, DirSection::Recent, DirSection::Pinned];

#[derive(Debug, Clone, Copy)]
struct TabRegion {
    x_start: i32,
    x_end: i32,
    section: DirSection,
}

/// Working directory picker dialog (`workingDirPickerDialog`).
pub(crate) struct WorkingDirPickerDialog {
    base: BaseDialog,
    text_input: Text,
    pub(crate) section: DirSection,

    pinned_entries: Vec<DirEntry>,
    pinned_selected: usize,
    pub(crate) pinned_scroll: scrollview::Model,

    recent_entries: Vec<DirEntry>,
    recent_selected: usize,
    pub(crate) recent_scroll: scrollview::Model,

    pub(crate) current_dir: String,
    pub(crate) browse_entries: Vec<DirEntry>,
    browse_filtered: Vec<DirEntry>,
    browse_selected: usize,
    pub(crate) browse_scroll: scrollview::Model,
    browse_err: Option<String>,

    recent_dirs: Vec<String>,
    favorite_dirs: Vec<String>,
    favorite_set: HashSet<String>,
    tui_store: Option<Arc<tuistate::Store>>,
    key_map: PickerKeyMap,

    tab_regions: Vec<TabRegion>,

    last_click_time: Option<Instant>,
    last_click_index: Option<usize>,
}

/// Creates a new working directory picker dialog (`NewWorkingDirPickerDialog`).
pub fn new_working_dir_picker_dialog(
    recent_dirs: Vec<String>,
    favorite_dirs: Vec<String>,
    store: Option<Arc<tuistate::Store>>,
    session_working_dir: &str,
) -> Box<dyn Dialog> {
    let mut ti = Text::new_text();
    ti.set_styles(styles::current().dialog_input_style.clone());
    ti.placeholder = "Type to filter directories…".to_string();
    ti.focus();
    ti.char_limit = DIR_PICKER_FILTER_CHAR_LIMIT;
    ti.set_width(DIR_PICKER_MIN_WIDTH as usize);

    let cwd = if session_working_dir.is_empty() {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .to_string_lossy()
            .into_owned()
    } else {
        session_working_dir.to_string()
    };

    let fav_set: HashSet<String> = favorite_dirs.iter().cloned().collect();
    let filtered_recent: Vec<String> = recent_dirs
        .into_iter()
        .filter(|d| !d.is_empty() && !fav_set.contains(d) && d != &cwd)
        .collect();

    let mut d = WorkingDirPickerDialog {
        base: BaseDialog::new(),
        text_input: ti,
        section: DirSection::Browse,
        pinned_entries: Vec::new(),
        pinned_selected: 0,
        pinned_scroll: scrollview::Model::new().with_reserve_scrollbar_space(true),
        recent_entries: Vec::new(),
        recent_selected: 0,
        recent_scroll: scrollview::Model::new().with_reserve_scrollbar_space(true),
        current_dir: cwd,
        browse_entries: Vec::new(),
        browse_filtered: Vec::new(),
        browse_selected: 0,
        browse_scroll: scrollview::Model::new().with_reserve_scrollbar_space(true),
        browse_err: None,
        recent_dirs: filtered_recent,
        favorite_dirs,
        favorite_set: fav_set,
        tui_store: store,
        key_map: default_picker_key_map(),
        tab_regions: Vec::new(),
        last_click_time: None,
        last_click_index: None,
    };

    d.rebuild_pinned_entries();
    d.rebuild_recent_entries();
    d.load_browse_directory();

    Box::new(d)
}

impl WorkingDirPickerDialog {
    fn rebuild_pinned_entries(&mut self) {
        self.pinned_entries.clear();
        for dir in &self.favorite_dirs {
            if dir.is_empty() {
                continue;
            }
            self.pinned_entries.push(DirEntry {
                name: dir.clone(),
                path: dir.clone(),
                kind: DirEntryKind::PinnedDir,
            });
        }
        if self.pinned_selected >= self.pinned_entries.len() {
            self.pinned_selected = self.pinned_entries.len().saturating_sub(1);
        }
    }

    fn rebuild_recent_entries(&mut self) {
        self.recent_entries.clear();
        for dir in self.recent_dirs.iter().take(DIR_PICKER_MAX_RECENT_DIRS) {
            if dir.is_empty() || dir == &self.current_dir {
                continue;
            }
            self.recent_entries.push(DirEntry {
                name: dir.clone(),
                path: dir.clone(),
                kind: DirEntryKind::RecentDir,
            });
        }
        self.recent_entries.sort_by(|a, b| a.path.cmp(&b.path));
        if self.recent_selected >= self.recent_entries.len() {
            self.recent_selected = self.recent_entries.len().saturating_sub(1);
        }
    }

    fn load_browse_directory(&mut self) {
        self.browse_entries.clear();
        self.browse_filtered.clear();
        self.browse_selected = 0;
        self.browse_err = None;
        self.browse_scroll.set_scroll_offset(0);

        self.browse_entries.push(DirEntry {
            name: self.current_dir.clone(),
            path: self.current_dir.clone(),
            kind: DirEntryKind::UseThisDir,
        });

        if let Some(parent) = Path::new(&self.current_dir)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            self.browse_entries.push(DirEntry {
                name: "..".to_string(),
                path: parent.to_string_lossy().into_owned(),
                kind: DirEntryKind::ParentDir,
            });
        }

        let vcs_matcher = VcsMatcher::new(&self.current_dir).ok().flatten();

        let read_dir = match std::fs::read_dir(&self.current_dir) {
            Ok(rd) => rd,
            Err(e) => {
                self.browse_err = Some(e.to_string());
                self.browse_filtered = self.browse_entries.clone();
                return;
            }
        };

        let mut dir_entries: Vec<(String, PathBuf, bool)> = Vec::new();
        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let path = item.path();
            let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
            dir_entries.push((name, path, is_dir));
        }
        dir_entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, path, is_dir) in dir_entries {
            if name.starts_with('.') || !is_dir {
                continue;
            }
            let full_path = path.to_string_lossy().into_owned();
            if vcs_matcher
                .as_ref()
                .is_some_and(|m| m.should_ignore(&full_path))
            {
                continue;
            }
            self.browse_entries.push(DirEntry {
                name: format!("{name}/"),
                path: full_path,
                kind: DirEntryKind::Dir,
            });
        }

        self.browse_filtered = self.browse_entries.clone();
    }

    fn active_entries(&self) -> &[DirEntry] {
        match self.section {
            DirSection::Pinned => &self.pinned_entries,
            DirSection::Recent => &self.recent_entries,
            DirSection::Browse => &self.browse_filtered,
        }
    }

    fn active_selected(&self) -> usize {
        match self.section {
            DirSection::Pinned => self.pinned_selected,
            DirSection::Recent => self.recent_selected,
            DirSection::Browse => self.browse_selected,
        }
    }

    fn set_selected(&mut self, idx: usize) {
        match self.section {
            DirSection::Pinned => self.pinned_selected = idx,
            DirSection::Recent => self.recent_selected = idx,
            DirSection::Browse => self.browse_selected = idx,
        }
    }

    fn active_scroll_mut(&mut self) -> &mut scrollview::Model {
        match self.section {
            DirSection::Pinned => &mut self.pinned_scroll,
            DirSection::Recent => &mut self.recent_scroll,
            DirSection::Browse => &mut self.browse_scroll,
        }
    }

    fn cycle_section_forward(&mut self) {
        self.cycle_section(1);
    }

    fn cycle_section_backward(&mut self) {
        self.cycle_section(-1);
    }

    fn cycle_section(&mut self, delta: isize) {
        let n = DIR_PICKER_SECTION_ORDER.len() as isize;
        if let Some(i) = DIR_PICKER_SECTION_ORDER
            .iter()
            .position(|&s| s == self.section)
        {
            let next = ((i as isize + delta + n) % n) as usize;
            self.set_section(DIR_PICKER_SECTION_ORDER[next]);
        }
    }

    fn update_section_focus(&mut self) {
        if self.section == DirSection::Browse {
            self.text_input.focus();
        } else {
            self.text_input.blur();
        }
    }

    fn move_up(&mut self) {
        let sel = self.active_selected();
        if sel > 0 {
            self.set_selected(sel - 1);
            self.active_scroll_mut().ensure_line_visible(sel - 1);
        }
    }

    fn move_down(&mut self) {
        let sel = self.active_selected();
        let len = self.active_entries().len();
        if sel + 1 < len {
            self.set_selected(sel + 1);
            self.active_scroll_mut().ensure_line_visible(sel + 1);
        }
    }

    fn handle_selection(&mut self) -> Cmd {
        let sel = self.active_selected();
        let Some(entry) = self.active_entries().get(sel).cloned() else {
            return Cmd::none();
        };

        if self.section == DirSection::Browse
            && matches!(entry.kind, DirEntryKind::ParentDir | DirEntryKind::Dir)
        {
            self.current_dir = entry.path;
            self.text_input.set_value("");
            self.load_browse_directory();
            return Cmd::none();
        }

        tea::sequence(vec![
            cmd_handler(CloseDialogMsg::default()),
            cmd_handler(SpawnSessionMsg {
                working_dir: entry.path,
            }),
        ])
    }

    fn toggle_favorite(&mut self) {
        let Some(store) = self.tui_store.clone() else {
            return;
        };
        let Some(toggle_path) = self.selected_toggle_path() else {
            return;
        };
        let Ok(is_fav) = store.toggle_favorite_dir(&toggle_path) else {
            return;
        };

        if is_fav {
            self.favorite_set.insert(toggle_path.clone());
            self.favorite_dirs.push(toggle_path.clone());
            self.recent_dirs.retain(|d| d != &toggle_path);
        } else {
            self.favorite_set.remove(&toggle_path);
            self.favorite_dirs.retain(|d| d != &toggle_path);
        }

        let saved_pinned_path = self
            .pinned_entries
            .get(self.pinned_selected)
            .map(|e| e.path.clone())
            .unwrap_or_default();

        self.rebuild_pinned_entries();
        self.rebuild_recent_entries();

        if !saved_pinned_path.is_empty() {
            if let Some(idx) = self
                .pinned_entries
                .iter()
                .position(|e| e.path == saved_pinned_path)
            {
                self.pinned_selected = idx;
            }
        }
    }

    fn selected_toggle_path(&self) -> Option<String> {
        let sel = self.active_selected();
        let entry = self.active_entries().get(sel)?;
        if self.section == DirSection::Browse && entry.kind == DirEntryKind::ParentDir {
            return None;
        }
        Some(entry.path.clone())
    }

    fn handle_mouse_click(&mut self, msg: &MouseClickMsg) -> Cmd {
        if msg.0.button != MouseButton::Left {
            return Cmd::none();
        }

        if let Some(clicked) = self.tab_click_target(msg.0.x, msg.0.y) {
            self.set_section(clicked);
            return Cmd::none();
        }

        let Some(entry_idx) = self.mouse_y_to_entry_index(msg.0.y) else {
            return Cmd::none();
        };

        if self.is_star_click(msg.0.x, entry_idx) {
            self.set_selected(entry_idx);
            if !self.pin_help_label().is_empty() {
                self.toggle_favorite();
            }
            return Cmd::none();
        }

        let now = Instant::now();
        if self.last_click_index == Some(entry_idx) {
            if let Some(last) = self.last_click_time {
                if now.duration_since(last) < styles::DOUBLE_CLICK_THRESHOLD {
                    self.set_selected(entry_idx);
                    self.last_click_time = None;
                    return self.handle_selection();
                }
            }
        }

        self.set_selected(entry_idx);
        self.last_click_time = Some(now);
        self.last_click_index = Some(entry_idx);

        Cmd::none()
    }

    fn is_star_click(&mut self, x: i32, entry_idx: usize) -> bool {
        let (_, dialog_col) = self.position();
        let star_start_x = dialog_col + DIR_PICKER_CONTENT_OFFSET_X;
        let star_end_x = star_start_x + DIR_PICKER_STAR_PREFIX_WIDTH;

        if x < star_start_x || x >= star_end_x {
            return false;
        }

        match self.section {
            DirSection::Pinned => true,
            DirSection::Browse => self
                .browse_filtered
                .get(entry_idx)
                .is_some_and(|e| matches!(e.kind, DirEntryKind::UseThisDir | DirEntryKind::Dir)),
            DirSection::Recent => false,
        }
    }

    fn set_section(&mut self, s: DirSection) {
        if self.section != s {
            self.active_scroll_mut().clear_scrollbar_pointer();
            self.section = s;
            self.update_section_focus();
        }
    }

    fn tab_click_target(&mut self, x: i32, y: i32) -> Option<DirSection> {
        let (dialog_row, dialog_col) = self.position();
        const ROWS_BEFORE_TABS: i32 = 2;
        let tab_y = dialog_row + DIR_PICKER_CONTENT_OFFSET_Y + ROWS_BEFORE_TABS;
        if y != tab_y {
            return None;
        }

        let content_x = x - (dialog_col + DIR_PICKER_CONTENT_OFFSET_X);
        self.tab_regions
            .iter()
            .find(|r| content_x >= r.x_start && content_x < r.x_end)
            .map(|r| r.section)
    }

    fn mouse_y_to_entry_index(&mut self, y: i32) -> Option<usize> {
        let (dialog_row, _) = self.position();
        let (_, max_height, _) = self.dialog_size();

        let list_start_y = dialog_row + self.list_start_offset();
        let list_end_y = list_start_y + max_height - self.section_overhead();

        if y < list_start_y || y >= list_end_y {
            return None;
        }

        let offset = match self.section {
            DirSection::Pinned => self.pinned_scroll.scroll_offset(),
            DirSection::Recent => self.recent_scroll.scroll_offset(),
            DirSection::Browse => self.browse_scroll.scroll_offset(),
        };
        let entry_idx = offset + (y - list_start_y) as usize;
        if entry_idx >= self.active_entries().len() {
            return None;
        }
        Some(entry_idx)
    }

    fn list_start_offset(&self) -> i32 {
        if self.section == DirSection::Browse {
            DIR_PICKER_LIST_START_BROWSE
        } else {
            DIR_PICKER_LIST_START_SIMPLE
        }
    }

    fn section_overhead(&self) -> i32 {
        if self.section == DirSection::Browse {
            DIR_PICKER_OVERHEAD_BROWSE
        } else {
            DIR_PICKER_OVERHEAD_SIMPLE
        }
    }

    fn filter_browse_entries(&mut self) {
        let query = self.text_input.value().trim().to_lowercase();
        if query.is_empty() {
            self.browse_filtered = self.browse_entries.clone();
            self.browse_selected = 0;
            self.browse_scroll.set_scroll_offset(0);
            return;
        }

        self.browse_filtered.clear();
        for entry in &self.browse_entries {
            if matches!(
                entry.kind,
                DirEntryKind::UseThisDir | DirEntryKind::ParentDir
            ) || entry.name.to_lowercase().contains(&query)
                || entry.path.to_lowercase().contains(&query)
            {
                self.browse_filtered.push(entry.clone());
            }
        }

        if self.browse_selected >= self.browse_filtered.len() {
            self.browse_selected = 0;
        }
        self.browse_scroll.set_scroll_offset(0);
    }

    fn dialog_size(&self) -> (i32, i32, i32) {
        let dialog_width = (self.base.width() * DIR_PICKER_WIDTH_PERCENT / 100)
            .clamp(DIR_PICKER_MIN_WIDTH, DIR_PICKER_MAX_WIDTH);
        let max_height =
            (self.base.height() * DIR_PICKER_HEIGHT_PERCENT / 100).min(DIR_PICKER_MAX_HEIGHT);
        let content_width =
            dialog_width - DIR_PICKER_HORIZ_CHROME - self.pinned_scroll.reserved_cols() as i32;
        (dialog_width, max_height, content_width)
    }

    fn render_active_list(&mut self, content_width: i32) -> String {
        match self.section {
            DirSection::Pinned => self.render_pinned_list(content_width),
            DirSection::Recent => self.render_recent_list(content_width),
            DirSection::Browse => self.render_browse_list(content_width),
        }
    }

    fn help_keys(&self) -> Vec<String> {
        let mut keys = vec![
            "↑/↓",
            "navigate",
            "tab/shift+tab",
            "section",
            "enter",
            "select",
        ];
        let label = self.pin_help_label();
        if !label.is_empty() {
            keys.push("ctrl+p");
            keys.push(label);
        }
        keys.push("esc");
        keys.push("cancel");
        keys.into_iter().map(String::from).collect()
    }

    fn render_tabs(&mut self, width: i32) -> String {
        let st = styles::current();
        let active_style = st.highlight_white_style.clone().underline(true);
        let inactive_style = st.muted_style.clone();
        let count_style = st.muted_style.clone();
        let active_count_style = st.secondary_style.clone();

        struct TabInfo {
            visual_width: i32,
            rendered: String,
            section: DirSection,
        }

        let render_tab =
            |label: &str, count: usize, active: bool, section: DirSection| -> TabInfo {
                let (style, c_style) = if active {
                    (&active_style, &active_count_style)
                } else {
                    (&inactive_style, &count_style)
                };
                let mut s = style.render(label);
                let mut vw = lipgloss::width(&s) as i32;
                if count > 0 {
                    let count_str = format!(" {}", c_style.render(&format!("({count})")));
                    vw += lipgloss::width(&count_str) as i32;
                    s.push_str(&count_str);
                }
                TabInfo {
                    visual_width: vw,
                    rendered: s,
                    section,
                }
            };

        let tabs = [
            render_tab(
                "Browse",
                0,
                self.section == DirSection::Browse,
                DirSection::Browse,
            ),
            render_tab(
                "Recent",
                self.recent_entries.len(),
                self.section == DirSection::Recent,
                DirSection::Recent,
            ),
            render_tab(
                "Pinned",
                self.pinned_entries.len(),
                self.section == DirSection::Pinned,
                DirSection::Pinned,
            ),
        ];

        let mut total_width = 0i32;
        for (i, t) in tabs.iter().enumerate() {
            total_width += t.visual_width;
            if i + 1 < tabs.len() {
                total_width += DIR_PICKER_TAB_GAP as i32;
            }
        }

        let pad_left = ((width - total_width) / 2).max(0);
        self.tab_regions.clear();
        let mut x_pos = pad_left;
        for (i, t) in tabs.iter().enumerate() {
            self.tab_regions.push(TabRegion {
                x_start: x_pos,
                x_end: x_pos + t.visual_width,
                section: t.section,
            });
            x_pos += t.visual_width;
            if i + 1 < tabs.len() {
                x_pos += DIR_PICKER_TAB_GAP as i32;
            }
        }

        let gap = " ".repeat(DIR_PICKER_TAB_GAP);
        let line: String = tabs
            .iter()
            .map(|t| t.rendered.as_str())
            .collect::<Vec<_>>()
            .join(&gap);

        st.base_style
            .clone()
            .width(width.max(0) as usize)
            .align(&[Position::Center])
            .render(&line)
    }

    fn render_pinned_list(&mut self, content_width: i32) -> String {
        let lines: Vec<String> = self
            .pinned_entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                self.render_pinned_entry(entry, i == self.pinned_selected, content_width)
            })
            .collect();
        let len = lines.len();
        let (dialog_row, dialog_col) = self.position();
        self.pinned_scroll.set_position(
            dialog_col + DIR_PICKER_CONTENT_OFFSET_X,
            dialog_row + DIR_PICKER_LIST_START_SIMPLE,
        );
        self.pinned_scroll.set_content(lines, len);

        if self.pinned_entries.is_empty() {
            let placeholder = vec![
                String::new(),
                centered_italic("No pinned directories", content_width),
                String::new(),
                centered_muted("Use ctrl+p in Browse to pin directories", content_width),
            ];
            return render_list_placeholder(&mut self.pinned_scroll, placeholder);
        }
        self.pinned_scroll.view()
    }

    fn render_browse_list(&mut self, content_width: i32) -> String {
        let lines: Vec<String> = self
            .browse_filtered
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                self.render_browse_entry(entry, i == self.browse_selected, content_width)
            })
            .collect();
        let len = lines.len();
        let (dialog_row, dialog_col) = self.position();
        self.browse_scroll.set_position(
            dialog_col + DIR_PICKER_CONTENT_OFFSET_X,
            dialog_row + DIR_PICKER_LIST_START_BROWSE,
        );
        self.browse_scroll.set_content(lines, len);

        if let Some(err) = &self.browse_err {
            return render_list_placeholder(
                &mut self.browse_scroll,
                vec![String::new(), centered_error(err, content_width)],
            );
        }
        if self.browse_filtered.is_empty() {
            return render_list_placeholder(
                &mut self.browse_scroll,
                vec![
                    String::new(),
                    centered_italic("No directories found", content_width),
                ],
            );
        }
        self.browse_scroll.view()
    }

    fn render_pinned_entry(&self, entry: &DirEntry, selected: bool, max_width: i32) -> String {
        let st = styles::current();
        let name_style = if selected {
            &st.palette_selected_action_style
        } else {
            &st.palette_unselected_action_style
        };
        let prefix = format!("{} ", st.starred_style.render("★"));
        let available_width = max_width - DIR_PICKER_STAR_PREFIX_WIDTH;
        let display_path = truncate_path(&entry.path, available_width);
        format!("{prefix}{}", name_style.render(&display_path))
    }

    fn render_browse_entry(&self, entry: &DirEntry, selected: bool, max_width: i32) -> String {
        let st = styles::current();
        let name_style = if selected {
            &st.palette_selected_action_style
        } else {
            &st.palette_unselected_action_style
        };
        let available_width = max_width - DIR_PICKER_STAR_PREFIX_WIDTH;

        match entry.kind {
            DirEntryKind::UseThisDir => {
                let prefix = st.star_indicator(self.favorite_set.contains(&entry.path));
                let suffix_text = "  (use this dir)";
                let suffix = st.muted_style.render(suffix_text);
                let name = truncate_path(&entry.path, available_width - suffix_text.len() as i32);
                format!("{prefix}{}{suffix}", name_style.render(&name))
            }
            DirEntryKind::ParentDir => {
                let indent = " ".repeat(DIR_PICKER_INDENT_PREFIX_WIDTH);
                format!("{indent}{}", name_style.render(".."))
            }
            DirEntryKind::Dir => {
                let prefix = st.star_indicator(self.favorite_set.contains(&entry.path));
                let icon = "📁 ";
                let name_limit = (available_width - DIR_PICKER_FOLDER_ICON_WIDTH).max(1) as usize;
                let name = if entry.name.chars().count() > name_limit {
                    let head: String = entry.name.chars().take(name_limit - 1).collect();
                    format!("{head}…")
                } else {
                    entry.name.clone()
                };
                format!("{prefix}{}", name_style.render(&format!("{icon}{name}")))
            }
            DirEntryKind::PinnedDir | DirEntryKind::RecentDir => String::new(),
        }
    }

    fn render_recent_list(&mut self, content_width: i32) -> String {
        let lines: Vec<String> = self
            .recent_entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                self.render_recent_entry(entry, i == self.recent_selected, content_width)
            })
            .collect();
        let len = lines.len();
        let (dialog_row, dialog_col) = self.position();
        self.recent_scroll.set_position(
            dialog_col + DIR_PICKER_CONTENT_OFFSET_X,
            dialog_row + DIR_PICKER_LIST_START_SIMPLE,
        );
        self.recent_scroll.set_content(lines, len);

        if self.recent_entries.is_empty() {
            return render_list_placeholder(
                &mut self.recent_scroll,
                vec![
                    String::new(),
                    centered_italic("No recent directories", content_width),
                ],
            );
        }
        self.recent_scroll.view()
    }

    fn render_recent_entry(&self, entry: &DirEntry, selected: bool, max_width: i32) -> String {
        let st = styles::current();
        let name_style = if selected {
            &st.palette_selected_action_style
        } else {
            &st.palette_unselected_action_style
        };
        let available_width = max_width - DIR_PICKER_INDENT_PREFIX_WIDTH as i32;
        let display_path = truncate_path(&entry.path, available_width);
        let indent = " ".repeat(DIR_PICKER_INDENT_PREFIX_WIDTH);
        format!("{indent}{}", name_style.render(&display_path))
    }

    fn pin_help_label(&self) -> &'static str {
        match self.section {
            DirSection::Pinned => "unpin",
            DirSection::Browse => {
                if let Some(entry) = self.browse_filtered.get(self.browse_selected) {
                    if entry.kind == DirEntryKind::ParentDir {
                        return "";
                    }
                    if self.favorite_set.contains(&entry.path) {
                        return "unpin";
                    }
                }
                "pin"
            }
            DirSection::Recent => "pin",
        }
    }

    fn page_size(&self) -> usize {
        let (_, max_height, _) = self.dialog_size();
        (max_height - self.section_overhead()).max(1) as usize
    }
}

fn render_list_placeholder(sv: &mut scrollview::Model, lines: Vec<String>) -> String {
    let vis_lines = sv.visible_height();
    let mut out = lines;
    while out.len() < vis_lines {
        out.push(String::new());
    }
    sv.view_with_lines(&out)
}

fn centered_italic(msg: &str, width: i32) -> String {
    styles::current()
        .dialog_content_style
        .clone()
        .italic(true)
        .align(&[Position::Center])
        .width(width.max(0) as usize)
        .render(msg)
}

fn centered_muted(msg: &str, width: i32) -> String {
    styles::current()
        .muted_style
        .clone()
        .align(&[Position::Center])
        .width(width.max(0) as usize)
        .render(msg)
}

fn centered_error(msg: &str, width: i32) -> String {
    styles::current()
        .error_style
        .clone()
        .align(&[Position::Center])
        .width(width.max(0) as usize)
        .render(msg)
}

impl Sizeable for WorkingDirPickerDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        let cmd = self.base.set_size(width as i32, height as i32);
        let (_, max_height, content_width) = self.dialog_size();
        let region_width =
            (content_width + self.pinned_scroll.reserved_cols() as i32).max(0) as usize;

        let pinned_vis = (max_height - DIR_PICKER_OVERHEAD_SIMPLE).max(1) as usize;
        self.pinned_scroll.set_size(region_width, pinned_vis);
        self.recent_scroll.set_size(region_width, pinned_vis);

        let browse_vis = (max_height - DIR_PICKER_OVERHEAD_BROWSE).max(1) as usize;
        self.browse_scroll.set_size(region_width, browse_vis);

        cmd
    }
}

impl Model for WorkingDirPickerDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.active_scroll_mut().update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<PasteMsg>() {
            if self.section == DirSection::Browse {
                let cmd = self.text_input.update(&msg);
                self.filter_browse_entries();
                return cmd;
            }
            return Cmd::none();
        }
        if let Some(mc) = msg.downcast_ref::<MouseClickMsg>() {
            return self.handle_mouse_click(mc);
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(k, &[&self.key_map.escape]) {
                return cmd_handler(CloseDialogMsg::default());
            }
            if key::matches(k, &[&Binding::new().with_keys(&["tab"])]) {
                self.cycle_section_forward();
                return Cmd::none();
            }
            if key::matches(k, &[&Binding::new().with_keys(&["shift+tab"])]) {
                self.cycle_section_backward();
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.up]) {
                self.move_up();
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.down]) {
                self.move_down();
                return Cmd::none();
            }
            if key::matches(k, &[&Binding::new().with_keys(&["pgup"])]) {
                for _ in 0..self.page_size() {
                    self.move_up();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&Binding::new().with_keys(&["pgdown"])]) {
                for _ in 0..self.page_size() {
                    self.move_down();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.enter]) {
                return self.handle_selection();
            }
            if key::matches(k, &[&Binding::new().with_keys(&["ctrl+p"])]) {
                if !self.pin_help_label().is_empty() {
                    self.toggle_favorite();
                }
                return Cmd::none();
            }
            if self.section == DirSection::Browse {
                let cmd = self.text_input.update(&msg);
                self.filter_browse_entries();
                return cmd;
            }
        }

        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, _, content_width) = self.dialog_size();
        self.text_input.set_width(content_width.max(0) as usize);
        let region_width = content_width + self.pinned_scroll.reserved_cols() as i32;

        let tabs = self.render_tabs(region_width);
        let active_list = self.render_active_list(content_width);
        let help = self.help_keys();

        let mut builder = new_content(region_width);
        builder
            .add_title("New Session: Select Working Directory")
            .add_space()
            .add_content(&tabs)
            .add_space();

        if self.section == DirSection::Browse {
            builder.add_content(&self.text_input.view()).add_space();
        }

        builder
            .add_content(&active_list)
            .add_space()
            .add_help_keys(&help);

        styles::current()
            .dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&builder.build())
    }
}

impl Dialog for WorkingDirPickerDialog {
    fn position(&mut self) -> (i32, i32) {
        let (dialog_width, max_height, _) = self.dialog_size();
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            max_height,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(self.active_scroll_mut())
    }
}

#[cfg(test)]
#[path = "working_dir_picker_test.rs"]
mod working_dir_picker_test;

#[cfg(test)]
#[path = "working_dir_picker_truncate_test.rs"]
mod working_dir_picker_truncate_test;
