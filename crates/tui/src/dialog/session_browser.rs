//! Port of `docker-agent/pkg/tui/dialog/session_browser.go`.

use std::any::Any;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ruagent_runtime::session::store::Summary;
use ruagent_support::gitroot;
use ruagent_support::path::shorten_home;
use ruagent_support::paths;

use crate::bubbles::key::{self, Binding};
use crate::clipboard;
use crate::components::notification;
use crate::components::scrollview;
use crate::core::cmd_handler;
use crate::core::input::Text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, close_dialog_cmd, handle_quit, new_content, BaseDialog,
};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::working_dir_picker::truncate_path;
use crate::lipgloss;
use crate::messages::{DeleteSessionMsg, LoadSessionMsg, ToggleSessionStarMsg};
use crate::styles;
use crate::tea::{
    self, Cmd, KeyPressMsg, MouseButton, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg,
};

#[derive(Debug, Clone)]
pub(crate) struct SessionBrowserKeyMap {
    pub(crate) up: Binding,
    pub(crate) down: Binding,
    pub(crate) enter: Binding,
    pub(crate) escape: Binding,
    pub(crate) star: Binding,
    pub(crate) filter_star: Binding,
    pub(crate) filter_workspace: Binding,
    pub(crate) copy_id: Binding,
    pub(crate) delete: Binding,
}

const SESSION_BROWSER_LIST_OVERHEAD: i32 = 12;
pub(crate) const SESSION_BROWSER_LIST_START_Y: i32 = 6;
const SESSION_BROWSER_DIR_MAX_LEN: i32 = 28;

pub(crate) const SESSION_BROWSER_HEADER_WORKSPACE: &str = "This workspace";
pub(crate) const SESSION_BROWSER_HEADER_ELSEWHERE: &str = "Other locations";

#[derive(Debug, Clone)]
pub(crate) struct BrowserRow {
    pub(crate) header: String,
    pub(crate) session_idx: isize,
}

pub(crate) struct WorkspaceMatcher {
    current: String,
    cache: HashMap<String, String>,
}

impl WorkspaceMatcher {
    pub(crate) fn new(workspace_dir: &str) -> Self {
        let mut m = Self {
            current: String::new(),
            cache: HashMap::new(),
        };
        m.current = m.normalize(workspace_dir);
        m
    }

    pub(crate) fn enabled(&self) -> bool {
        !self.current.is_empty()
    }

    pub(crate) fn matches(&mut self, dir: &str) -> bool {
        if !self.enabled() {
            return false;
        }
        let normalized = self.normalize(dir);
        if normalized.is_empty() {
            return false;
        }
        workspace_paths_equal(&normalized, &self.current)
    }

    fn normalize(&mut self, dir: &str) -> String {
        let dir = dir.trim();
        if dir.is_empty() {
            return String::new();
        }
        if let Some(cached) = self.cache.get(dir) {
            return cached.clone();
        }
        let mut normalized = paths::clean(dir).to_string_lossy().into_owned();
        if let Ok(resolved) = std::fs::canonicalize(Path::new(&normalized)) {
            normalized = resolved.to_string_lossy().into_owned();
        }
        let root = gitroot::root(&normalized);
        if !root.is_empty() {
            let root = std::fs::canonicalize(Path::new(&root))
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(root);
            normalized = root;
        }
        self.cache.insert(dir.to_string(), normalized.clone());
        normalized
    }
}

fn workspace_paths_equal(a: &str, b: &str) -> bool {
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

pub(crate) fn workspace_display_dir(dir: &str) -> String {
    let dir = dir.trim();
    if dir.is_empty() {
        return String::new();
    }
    let clean = paths::clean(dir).to_string_lossy().into_owned();
    let root = gitroot::root(&clean);
    if !root.is_empty() {
        return root;
    }
    if let Ok(resolved) = std::fs::canonicalize(Path::new(&clean)) {
        let resolved_str = resolved.to_string_lossy().into_owned();
        let root = gitroot::root(&resolved_str);
        if !root.is_empty() {
            return root;
        }
    }
    clean
}

/// Session browser dialog (`sessionBrowserDialog`).
pub(crate) struct SessionBrowserDialog {
    base: BaseDialog,
    pub(crate) text_input: Text,
    pub(crate) sessions: Vec<Summary>,
    pub(crate) filtered: Vec<Summary>,
    pub(crate) selected: usize,
    pub(crate) scrollview: scrollview::Model,
    pub(crate) key_map: SessionBrowserKeyMap,
    opened_at_secs: i64,
    star_filter: usize,

    workspace: WorkspaceMatcher,
    workspace_dir: String,
    pub(crate) workspace_filter: usize,
    pub(crate) rows: Vec<BrowserRow>,
    pub(crate) row_for_session: Vec<usize>,
    pub(crate) workspace_count: usize,
    pub(crate) elsewhere_count: usize,

    last_click_time: Option<Instant>,
    last_click_index: Option<usize>,
}

/// Creates a new session browser dialog (`NewSessionBrowserDialog`).
pub fn new_session_browser_dialog(sessions: Vec<Summary>, workspace_dir: &str) -> Box<dyn Dialog> {
    let mut ti = Text::new_text();
    ti.set_styles(styles::current().dialog_input_style.clone());
    ti.placeholder = "Type to search sessions…".to_string();
    ti.focus();
    ti.char_limit = 100;
    ti.set_width(50);

    let non_empty: Vec<Summary> = sessions
        .into_iter()
        .filter(|s| !s.title.is_empty())
        .collect();

    let mut d = SessionBrowserDialog {
        base: BaseDialog::new(),
        text_input: ti,
        sessions: non_empty,
        filtered: Vec::new(),
        selected: 0,
        scrollview: scrollview::Model::new().with_reserve_scrollbar_space(true),
        key_map: SessionBrowserKeyMap {
            up: Binding::new()
                .with_keys(&["up", "ctrl+k"])
                .with_help("↑/ctrl+k", "up"),
            down: Binding::new()
                .with_keys(&["down", "ctrl+j"])
                .with_help("↓/ctrl+j", "down"),
            enter: Binding::new()
                .with_keys(&["enter"])
                .with_help("enter", "load"),
            escape: Binding::new().with_keys(&["esc"]).with_help("esc", "close"),
            star: Binding::new()
                .with_keys(&["ctrl+s"])
                .with_help("ctrl+s", "star"),
            filter_star: Binding::new()
                .with_keys(&["ctrl+f"])
                .with_help("ctrl+f", "filter"),
            filter_workspace: Binding::new()
                .with_keys(&["ctrl+g"])
                .with_help("ctrl+g", "dir"),
            copy_id: Binding::new()
                .with_keys(&["ctrl+y"])
                .with_help("ctrl+y", "copy id"),
            delete: Binding::new()
                .with_keys(&["ctrl+d"])
                .with_help("ctrl+d", "delete"),
        },
        opened_at_secs: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64,
        star_filter: 0,
        workspace: WorkspaceMatcher::new(workspace_dir),
        workspace_dir: workspace_display_dir(workspace_dir),
        workspace_filter: 0,
        rows: Vec::new(),
        row_for_session: Vec::new(),
        workspace_count: 0,
        elsewhere_count: 0,
        last_click_time: None,
        last_click_index: None,
    };
    d.filter_sessions();
    Box::new(d)
}

impl SessionBrowserDialog {
    pub(crate) fn filter_sessions(&mut self) {
        let query = self.text_input.value().trim().to_lowercase();
        let id_query = query.replace('-', "");

        let mut workspace = Vec::new();
        let mut elsewhere = Vec::new();

        for sess in &self.sessions {
            match self.star_filter {
                1 if !sess.starred => continue,
                2 if sess.starred => continue,
                _ => {}
            }

            let in_workspace = self.workspace.matches(&sess.working_dir);
            match self.workspace_filter {
                1 if !in_workspace => continue,
                2 if in_workspace => continue,
                _ => {}
            }

            if !query.is_empty() {
                let title = if sess.title.is_empty() {
                    "Untitled"
                } else {
                    &sess.title
                };
                if !title.to_lowercase().contains(&query)
                    && !matches_session_id(&sess.id, &id_query)
                {
                    continue;
                }
            }

            if in_workspace {
                workspace.push(sess.clone());
            } else {
                elsewhere.push(sess.clone());
            }
        }

        self.workspace_count = workspace.len();
        self.elsewhere_count = elsewhere.len();
        workspace.extend(elsewhere);
        self.filtered = workspace;
        self.rebuild_rows();

        if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len().saturating_sub(1);
        }
        self.scrollview.set_content(Vec::new(), self.rows.len());
        self.scrollview.set_scroll_offset(0);
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        self.row_for_session.clear();

        let show_headers = self.workspace_filter == 0
            && self.workspace.enabled()
            && self.workspace_count > 0
            && self.elsewhere_count > 0;

        if !show_headers {
            for i in 0..self.filtered.len() {
                self.row_for_session.push(self.rows.len());
                self.rows.push(BrowserRow {
                    header: String::new(),
                    session_idx: i as isize,
                });
            }
            return;
        }

        self.rows.push(BrowserRow {
            header: SESSION_BROWSER_HEADER_WORKSPACE.to_string(),
            session_idx: -1,
        });
        for i in 0..self.workspace_count {
            self.row_for_session.push(self.rows.len());
            self.rows.push(BrowserRow {
                header: String::new(),
                session_idx: i as isize,
            });
        }
        self.rows.push(BrowserRow {
            header: SESSION_BROWSER_HEADER_ELSEWHERE.to_string(),
            session_idx: -1,
        });
        for i in self.workspace_count..self.filtered.len() {
            self.row_for_session.push(self.rows.len());
            self.rows.push(BrowserRow {
                header: String::new(),
                session_idx: i as isize,
            });
        }
    }

    fn ensure_selected_visible(&mut self) {
        if self.selected >= self.row_for_session.len() {
            return;
        }
        let row = self.row_for_session[self.selected];
        let start = if row > 0 && !self.rows[row - 1].header.is_empty() {
            row - 1
        } else {
            row
        };
        self.scrollview.ensure_range_visible(start, row);
    }

    fn mouse_y_to_session_index(&mut self, y: i32) -> Option<usize> {
        let (dialog_row, _) = self.position();
        let vis_lines = self.scrollview.visible_height() as i32;
        let list_start_y = dialog_row + SESSION_BROWSER_LIST_START_Y;
        if y < list_start_y || y >= list_start_y + vis_lines {
            return None;
        }
        let line_in_view = (y - list_start_y) as usize;
        let row_idx = self.scrollview.scroll_offset() + line_in_view;
        let row = self.rows.get(row_idx)?;
        if row.session_idx < 0 {
            None
        } else {
            Some(row.session_idx as usize)
        }
    }

    fn dialog_size(&self) -> (i32, i32, i32) {
        let dialog_width = self.base.compute_dialog_width(85, 60, 120);
        let max_height = (self.base.height() * 70 / 100).min(30);
        let content_width = dialog_width - 6 - self.scrollview.reserved_cols() as i32;
        (dialog_width, max_height, content_width)
    }

    fn render_session(&mut self, sess: &Summary, selected: bool, max_width: i32) -> String {
        let st = styles::current();
        let (title_style, time_style) = if selected {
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

        let mut title = if sess.title.is_empty() {
            "Untitled".to_string()
        } else {
            sess.title.clone()
        };

        let mut suffix = format!(
            " • ({} msg) • {}",
            sess.num_messages,
            self.time_ago(
                sess.created_at.timestamp(),
                &sess.created_at.format("%b %-d").to_string(),
            )
        );
        let dir = self.session_dir_label(sess);
        if !dir.is_empty() {
            suffix.push_str(" • ");
            suffix.push_str(&dir);
        }

        let star_width = 3i32;
        let max_title_len =
            (max_width - lipgloss::width(&suffix) as i32 - star_width).max(1) as usize;
        if title.chars().count() > max_title_len {
            let head: String = title.chars().take(max_title_len - 1).collect();
            title = format!("{head}…");
        }

        format!(
            "{}{}{}",
            st.star_indicator(sess.starred),
            title_style.render(&title),
            time_style.render(&suffix)
        )
    }

    fn session_dir_label(&mut self, sess: &Summary) -> String {
        let dir = sess.working_dir.trim();
        if dir.is_empty() || self.workspace.matches(dir) {
            return String::new();
        }
        truncate_path(&shorten_home(dir), SESSION_BROWSER_DIR_MAX_LEN)
    }

    fn render_section_header(&self, header: &str, max_width: i32) -> String {
        let count = if header == SESSION_BROWSER_HEADER_WORKSPACE {
            self.workspace_count
        } else {
            self.elsewhere_count
        };
        let label = format!("{header} ({count})");

        let mut dir = String::new();
        if header == SESSION_BROWSER_HEADER_WORKSPACE && !self.workspace_dir.is_empty() {
            let available = max_width - lipgloss::width(&label) as i32 - 3;
            if available >= 8 {
                dir = format!(
                    " · {}",
                    truncate_path(&shorten_home(&self.workspace_dir), available)
                );
            }
        }

        let st = styles::current();
        format!(
            "{}{}",
            st.muted_style.clone().bold(true).render(&label),
            st.muted_style.render(&dir)
        )
    }

    fn time_ago(&self, ts_secs: i64, fallback_date: &str) -> String {
        let elapsed = (self.opened_at_secs - ts_secs).max(0);
        if elapsed < 60 {
            format!("{elapsed}s ago")
        } else if elapsed < 3600 {
            format!("{}m ago", elapsed / 60)
        } else if elapsed < 24 * 3600 {
            format!("{}h ago", elapsed / 3600)
        } else if elapsed < 7 * 24 * 3600 {
            format!("{}d ago", elapsed / (24 * 3600))
        } else {
            fallback_date.to_string()
        }
    }
}

fn matches_session_id(id: &str, id_query: &str) -> bool {
    if id_query.is_empty() {
        return false;
    }
    id.to_lowercase().replace('-', "").contains(id_query)
}

pub(crate) fn browser_empty_lines(message: &str, width: i32, height: usize) -> Vec<String> {
    let mut lines = vec![String::new(); height.max(2)];
    lines[1] = styles::current()
        .dialog_content_style
        .clone()
        .italic(true)
        .align(&[crate::lipgloss::Position::Center])
        .width(width.max(0) as usize)
        .render(message);
    lines
}

impl Sizeable for SessionBrowserDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        let cmd = self.base.set_size(width as i32, height as i32);
        let (_, max_height, content_width) = self.dialog_size();
        let region_width = (content_width + self.scrollview.reserved_cols() as i32).max(0) as usize;
        let visible_lines = (max_height - SESSION_BROWSER_LIST_OVERHEAD).max(1) as usize;
        self.scrollview.set_size(region_width, visible_lines);
        cmd
    }
}

impl Model for SessionBrowserDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.scrollview.update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<PasteMsg>() {
            let cmd = self.text_input.update(&msg);
            self.filter_sessions();
            return cmd;
        }
        if let Some(mc) = msg.downcast_ref::<MouseClickMsg>() {
            if mc.0.button == MouseButton::Left {
                if let Some(idx) = self.mouse_y_to_session_index(mc.0.y) {
                    let now = Instant::now();
                    if self.last_click_index == Some(idx) {
                        if let Some(last) = self.last_click_time {
                            if now.duration_since(last) < styles::DOUBLE_CLICK_THRESHOLD {
                                self.selected = idx;
                                self.last_click_time = None;
                                return tea::sequence(vec![
                                    close_dialog_cmd(),
                                    cmd_handler(LoadSessionMsg {
                                        session_id: self.filtered[self.selected].id.clone(),
                                    }),
                                ]);
                            }
                        }
                    }
                    self.selected = idx;
                    self.last_click_time = Some(now);
                    self.last_click_index = Some(idx);
                }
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
                if self.selected > 0 {
                    self.selected -= 1;
                    self.ensure_selected_visible();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.down]) {
                if self.selected + 1 < self.filtered.len() {
                    self.selected += 1;
                    self.ensure_selected_visible();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.enter]) {
                if let Some(sess) = self.filtered.get(self.selected) {
                    return tea::sequence(vec![
                        close_dialog_cmd(),
                        cmd_handler(LoadSessionMsg {
                            session_id: sess.id.clone(),
                        }),
                    ]);
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.star]) {
                if let Some(sess) = self.filtered.get_mut(self.selected) {
                    let session_id = sess.id.clone();
                    sess.starred = !sess.starred;
                    for s in &mut self.sessions {
                        if s.id == session_id {
                            s.starred = !s.starred;
                            break;
                        }
                    }
                    return cmd_handler(ToggleSessionStarMsg { session_id });
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.filter_star]) {
                self.star_filter = (self.star_filter + 1) % 3;
                self.filter_sessions();
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.filter_workspace]) {
                if self.workspace.enabled() {
                    self.workspace_filter = (self.workspace_filter + 1) % 3;
                    self.filter_sessions();
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.copy_id]) {
                if let Some(sess) = self.filtered.get(self.selected) {
                    let _ = clipboard::write(&sess.id);
                    return notification::success_cmd("Session ID copied to clipboard.");
                }
                return Cmd::none();
            }
            if key::matches(k, &[&self.key_map.delete]) {
                if let Some(sess) = self.filtered.get(self.selected) {
                    let session_id = sess.id.clone();
                    self.sessions.retain(|s| s.id != session_id);
                    self.filter_sessions();
                    return cmd_handler(DeleteSessionMsg { session_id });
                }
                return Cmd::none();
            }

            let cmd = self.text_input.update(&msg);
            self.filter_sessions();
            return cmd;
        }

        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, _, content_width) = self.dialog_size();
        self.text_input.set_width(content_width.max(0) as usize);

        let region_width = content_width + self.scrollview.reserved_cols() as i32;
        let visible_lines = self.scrollview.visible_height();

        let (dialog_row, dialog_col) = self.position();
        self.scrollview
            .set_position(dialog_col + 3, dialog_row + SESSION_BROWSER_LIST_START_Y);

        let total = self.rows.len();
        self.scrollview.set_content(Vec::new(), total);
        self.scrollview
            .set_scroll_offset(self.scrollview.scroll_offset());

        let scrollable_content = if total == 0 {
            let empty = browser_empty_lines("No sessions found", content_width, visible_lines);
            self.scrollview.view_with_lines(&empty)
        } else {
            let offset = self.scrollview.scroll_offset();
            let end = (offset + visible_lines).min(total);
            let mut window_lines = Vec::with_capacity(end - offset);
            for i in offset..end {
                let row = self.rows[i].clone();
                if !row.header.is_empty() {
                    window_lines.push(self.render_section_header(&row.header, content_width));
                } else {
                    let sess = self.filtered[row.session_idx as usize].clone();
                    let sel = row.session_idx as usize == self.selected;
                    window_lines.push(self.render_session(&sess, sel, content_width));
                }
            }
            self.scrollview.view_with_lines(&window_lines)
        };

        let count_label = if self.filtered.len() == self.sessions.len() {
            self.sessions.len().to_string()
        } else {
            format!("{}/{}", self.filtered.len(), self.sessions.len())
        };
        let st = styles::current();
        let mut title = format!("Sessions ({count_label})");
        match self.star_filter {
            1 => {
                title.push(' ');
                title.push_str(&st.starred_style.render("★"));
            }
            2 => {
                title.push(' ');
                title.push_str(&st.unstarred_style.render("☆"));
            }
            _ => {}
        }
        match self.workspace_filter {
            1 => {
                title.push(' ');
                title.push_str(&st.starred_style.render("⌂"));
            }
            2 => {
                title.push(' ');
                title.push_str(&st.unstarred_style.render("⌂"));
            }
            _ => {}
        }

        let filter_desc = match self.star_filter {
            1 => "★ only",
            2 => "☆ only",
            _ => "all",
        };

        let id_footer = if let Some(sess) = self.filtered.get(self.selected) {
            format!(
                "{}{}",
                st.muted_style.render("ID: "),
                st.secondary_style.render(&sess.id)
            )
        } else {
            String::new()
        };

        let mut second_help = vec!["enter", "load"];
        if self.workspace.enabled() {
            let workspace_desc = match self.workspace_filter {
                1 => "this dir",
                2 => "other dirs",
                _ => "all dirs",
            };
            second_help.extend_from_slice(&["ctrl+g", workspace_desc]);
        }
        second_help.extend_from_slice(&["esc", "close"]);
        let second_help_owned: Vec<String> = second_help.into_iter().map(String::from).collect();
        let first_help: Vec<String> = [
            "↑/↓",
            "navigate",
            "ctrl+s",
            "star",
            "ctrl+f",
            filter_desc,
            "ctrl+y",
            "copy id",
            "ctrl+d",
            "delete",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let mut content = new_content(region_width);
        content
            .add_title(&title)
            .add_space()
            .add_content(&self.text_input.view())
            .add_separator()
            .add_content(&scrollable_content)
            .add_separator()
            .add_content(&id_footer)
            .add_space()
            .add_help_keys(&first_help)
            .add_help_keys(&second_help_owned);

        st.dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&content.build())
    }
}

impl Dialog for SessionBrowserDialog {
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
        Some(&mut self.scrollview)
    }
}

#[cfg(test)]
#[path = "session_browser_test.rs"]
mod session_browser_test;
