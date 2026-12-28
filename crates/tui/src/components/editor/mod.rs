//! Port of `docker-agent/pkg/tui/components/editor/editor.go`.

pub mod attachment_preview;
pub mod banner;
pub mod clipboard_image;
pub mod completions;
pub mod content_height;
pub mod occupancy;
pub mod paste;
pub mod pending_paste;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::animation::TickMsg;
use crate::components::completion::{
    self, CloseMsg, ClosedMsg, Item, MatchMode, OpenMsg, SelectedMsg, SelectionChangedMsg, Session,
};
use crate::components::notification;
use crate::core::input::{Area, Text};
use crate::history::History;
use crate::lipgloss::Style;
use crate::messages::{
    Attachment, InsertFileRefMsg, RestorePendingMessagesMsg, SendMsg, StartShellMsg,
    ThemeChangedMsg, ToggleHideToolResultsMsg,
};
use crate::styles;
use crate::tea::{
    self, batch, Cmd, KeyMod, KeyPressMsg, MouseButton, MouseClickMsg, MouseMotionMsg, Msg,
    KEY_BACKSPACE, KEY_DOWN, KEY_ENTER, KEY_ESC, KEY_TAB, KEY_UP,
};

use self::attachment_preview::AttachmentPreview;
use self::banner::{AttachmentBanner, BannerItem};
use self::clipboard_image::{
    read_system_clipboard_text, ClipboardFilesReader, ClipboardImageReader, ClipboardMsg,
    ClipboardTextReader,
};
use self::completions::Completion;
use self::content_height::{ContentHeight, ContentLineCounter};
use self::occupancy::{TextOccupancy, TextOccupancyCache};
use self::paste::{is_supported_file_type, parse_pasted_files};
use self::pending_paste::PendingPaste;

pub const COMPACT_THRESHOLD: usize = 70;
pub const COMPACT_PROMPT: &str = "> ";
pub const DEFAULT_PROMPT: &str = "❯ ";

pub fn compact_input(width: usize) -> bool {
    width > 0 && width < COMPACT_THRESHOLD
}

pub fn normalize_paste_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn clean_file_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(p) = clipboard_image::parse_file_uri(trimmed) {
        return p;
    }
    trimmed
        .trim_matches(|c| c == '"' || c == '\'')
        .to_string()
}

pub fn validate_file_path(path: &str) -> Result<String, String> {
    let p = Path::new(path);
    if !p.exists() {
        return Err(format!("File not found: {path}"));
    }
    if p.is_dir() {
        return Err(format!("Cannot attach directory: {path}"));
    }
    Ok(p.canonicalize()
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .to_string())
}

pub type HistoryRecallFn = Arc<dyn Fn() -> Option<String> + Send + Sync>;

#[derive(Debug, Clone, Default)]
pub struct HistorySearchState {
    pub active: bool,
    pub query: String,
    pub orig_text_value: String,
    pub orig_text_placeholder_value: String,
    pub match_str: String,
    pub match_index: isize,
    pub failing: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SuggestionState {
    pub text: String,
    pub active: bool,
}

#[derive(Default)]
pub struct EditorConfig {
    pub history: Option<History>,
    pub working_dir: String,
    pub placeholder: String,
    pub prompt: String,
    pub compact_style: bool,
    pub history_search_enabled: bool,
    pub history_recall_enabled: bool,
    pub completions: Vec<Arc<dyn Completion>>,
    pub read_clipboard_text: Option<ClipboardTextReader>,
    pub read_clipboard_files: Option<ClipboardFilesReader>,
    pub read_clipboard_image: Option<ClipboardImageReader>,
}

impl EditorConfig {
    fn new_default() -> Self {
        Self {
            history: None,
            working_dir: String::new(),
            placeholder: String::new(),
            prompt: DEFAULT_PROMPT.to_string(),
            compact_style: false,
            history_search_enabled: true,
            history_recall_enabled: true,
            completions: Vec::new(),
            read_clipboard_text: None,
            read_clipboard_files: None,
            read_clipboard_image: None,
        }
    }
}

pub type EditorOption = Box<dyn FnOnce(&mut EditorConfig)>;

pub fn with_history(history: History) -> EditorOption {
    Box::new(move |c| c.history = Some(history))
}

pub fn with_working_dir(dir: impl Into<String>) -> EditorOption {
    let dir = dir.into();
    Box::new(move |c| c.working_dir = dir)
}

pub fn with_placeholder(placeholder: impl Into<String>) -> EditorOption {
    let placeholder = placeholder.into();
    Box::new(move |c| c.placeholder = placeholder)
}

pub fn with_prompt(prompt: impl Into<String>) -> EditorOption {
    let prompt = prompt.into();
    Box::new(move |c| c.prompt = prompt)
}

pub fn with_compact_style(compact: bool) -> EditorOption {
    Box::new(move |c| c.compact_style = compact)
}

pub fn with_history_search(enabled: bool) -> EditorOption {
    Box::new(move |c| c.history_search_enabled = enabled)
}

pub fn with_history_recall(enabled: bool) -> EditorOption {
    Box::new(move |c| c.history_recall_enabled = enabled)
}

pub fn with_completions(completions: Vec<Arc<dyn Completion>>) -> EditorOption {
    Box::new(move |c| c.completions = completions)
}

pub trait Editor: TextOccupancy + ContentLineCounter + Send + Sync {
    fn init(&mut self) -> Cmd;
    fn update(&mut self, msg: Msg) -> Cmd;
    fn update_with_submission(&mut self, msg: Msg, send_immediately: bool) -> Cmd;
    fn view(&self) -> String;
    fn set_size(&mut self, width: usize, height: usize);
    fn get_size(&self) -> (usize, usize);
    fn value(&self) -> String;
    fn set_value(&mut self, val: &str);
    fn focus(&mut self) -> Cmd;
    fn blur(&mut self);
    fn focused(&self) -> bool;
    fn is_empty(&self) -> bool;
    fn cleanup(&mut self);
    fn attach_file(&mut self, path: &str) -> Cmd;
    fn set_working(&mut self, working: bool);
    fn set_working_dir(&mut self, dir: &str);
    fn set_suggestion(&mut self, suggestion: &str);
    fn accept_suggestion(&mut self) -> bool;
    fn has_suggestion(&self) -> bool;
    fn enter_history_search(&mut self) -> Cmd;
    fn is_history_search_active(&self) -> bool;
    fn set_completions(&mut self, completions: Vec<Arc<dyn Completion>>);
    fn banner_height(&self) -> usize;
    fn attachment_at_position(&self, x: usize, y: usize) -> Option<AttachmentPreview>;
    fn set_history_recall(&mut self, recall: Option<HistoryRecallFn>);
}

pub struct EditorModel {
    pub textarea: Area,
    pub search_input: Text,
    pub(crate) occupancy: TextOccupancyCache,
    pub history_search: HistorySearchState,
    pub(crate) pending_pastes: Vec<PendingPaste>,
    pub next_paste_id: u64,
    pub user_typed: bool,
    pub image_counter: usize,
    pub(crate) read_clipboard_text: Option<ClipboardTextReader>,
    pub(crate) read_clipboard_files: Option<ClipboardFilesReader>,
    pub(crate) read_clipboard_image: Option<ClipboardImageReader>,

    width: usize,
    height: usize,
    working_dir: String,
    placeholder: String,
    prompt: String,
    compact_style: bool,
    compact_frame: bool,
    history_search_enabled: bool,
    #[allow(dead_code)]
    history_recall_enabled: bool,
    working: bool,

    history: Option<History>,
    history_recall: Option<HistoryRecallFn>,
    history_recall_active: bool,
    saved_draft: String,

    completions: Vec<Arc<dyn Completion>>,
    active_completion: Option<Arc<dyn Completion>>,
    completion_session: Option<Session>,
    completion_start_pos: usize,
    #[allow(dead_code)]
    completion_auto_submit: bool,

    suggestion: SuggestionState,
    banner: AttachmentBanner,
    content_height: ContentHeight,
    images: HashMap<String, Attachment>,
    files: HashMap<String, String>,
    temp_files: Vec<PathBuf>,

    last_ctrl_c: Option<Instant>,
    last_esc: Option<Instant>,
}

pub fn new(opts: Vec<EditorOption>) -> EditorModel {
    let mut cfg = EditorConfig::new_default();
    for opt in opts {
        opt(&mut cfg);
    }

    let mut textarea = Area::new_area();
    textarea.set_width(80);
    textarea.set_height(3);
    textarea.focus();

    let mut search_input = Text::new_text();
    search_input.width = 40;
    search_input.placeholder = "search history...".to_string();

    let mut model = EditorModel {
        textarea,
        search_input,
        occupancy: TextOccupancyCache::default(),
        history_search: HistorySearchState::default(),
        pending_pastes: Vec::new(),
        next_paste_id: 1,
        user_typed: false,
        image_counter: 0,
        read_clipboard_text: cfg.read_clipboard_text,
        read_clipboard_files: cfg.read_clipboard_files,
        read_clipboard_image: cfg.read_clipboard_image,

        width: 80,
        height: 3,
        working_dir: cfg.working_dir,
        placeholder: cfg.placeholder,
        prompt: cfg.prompt,
        compact_style: cfg.compact_style,
        compact_frame: false,
        history_search_enabled: cfg.history_search_enabled,
        history_recall_enabled: cfg.history_recall_enabled,
        working: false,

        history: cfg.history,
        history_recall: None,
        history_recall_active: false,
        saved_draft: String::new(),

        completions: cfg.completions,
        active_completion: None,
        completion_session: None,
        completion_start_pos: 0,
        completion_auto_submit: false,

        suggestion: SuggestionState::default(),
        banner: AttachmentBanner::new(),
        content_height: ContentHeight::default(),
        images: HashMap::new(),
        files: HashMap::new(),
        temp_files: Vec::new(),

        last_ctrl_c: None,
        last_esc: None,
    };

    model.apply_styles();
    model
}

impl ContentLineCounter for EditorModel {
    fn content_line_count(&mut self, width: usize) -> usize {
        self.content_height.measure(&self.textarea, width)
    }
}

impl EditorModel {
    pub fn frame(&self) -> Style {
        styles::current().editor_style.clone()
    }

    pub fn prompt_width(&self) -> usize {
        if compact_input(self.width) || self.compact_style {
            COMPACT_PROMPT.width()
        } else {
            self.prompt.width()
        }
    }

    pub fn apply_styles(&mut self) {
        let s = styles::current();
        self.textarea.set_styles(s.input_style.clone());
    }

    pub fn value(&self) -> String {
        self.textarea.value()
    }

    pub fn set_value(&mut self, val: &str) {
        self.textarea.set_value(val);
        self.textarea.move_to_end();
        self.occupancy = TextOccupancyCache::default();
    }

    pub fn is_empty(&self) -> bool {
        self.textarea.value().trim().is_empty() && self.images.is_empty() && self.files.is_empty()
    }

    pub fn has_attachment_placeholder(&self, placeholder: &str) -> bool {
        self.images.contains_key(placeholder) || self.files.contains_key(placeholder)
    }

    pub fn add_image(&mut self, att: Attachment) {
        self.images.insert(att.placeholder.clone(), att);
        self.sync_banner();
    }

    pub fn register_file(&mut self, placeholder: &str, file_path: &str) {
        self.files
            .insert(placeholder.to_string(), file_path.to_string());
        self.sync_banner();
    }

    pub fn sync_banner(&mut self) {
        let text = self.textarea.value();
        let mut items = Vec::new();
        for (placeholder, att) in &self.images {
            if text.contains(placeholder.as_str()) {
                items.push(BannerItem {
                    label: att.name.clone(),
                    placeholder: placeholder.clone(),
                });
            }
        }
        for (placeholder, file_path) in &self.files {
            if text.contains(placeholder.as_str()) {
                let label = Path::new(file_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(file_path)
                    .to_string();
                items.push(BannerItem {
                    label,
                    placeholder: placeholder.clone(),
                });
            }
        }
        items.sort_by(|a, b| a.placeholder.cmp(&b.placeholder));
        self.banner.set_items(items);
        self.banner.set_size(self.width);
    }

    pub fn stage_file_attachments(&mut self, paths: &[String]) -> Result<Vec<String>, String> {
        if paths.is_empty() {
            return Err("no files".to_string());
        }
        let mut resolved_paths = Vec::with_capacity(paths.len());
        for p in paths {
            let clean = clean_file_path(p);
            let resolved = validate_file_path(&clean)?;
            if !is_supported_file_type(&resolved) {
                return Err(format!("Unsupported file type: {resolved}"));
            }
            resolved_paths.push(resolved);
        }
        let mut placeholders = Vec::with_capacity(resolved_paths.len());
        for resolved in resolved_paths {
            let placeholder = if let Some(name) =
                Path::new(&resolved).file_name().and_then(|n| n.to_str())
            {
                format!("@{name}")
            } else {
                format!("@{resolved}")
            };
            self.files.insert(placeholder.clone(), resolved);
            placeholders.push(placeholder);
        }
        let joined = placeholders.join(" ");
        let cur = self.textarea.value();
        if !cur.is_empty() && !cur.ends_with(char::is_whitespace) {
            self.textarea.insert_string(" ");
        }
        self.textarea.insert_string(&joined);
        self.textarea.insert_string(" ");
        self.sync_banner();
        self.occupancy = TextOccupancyCache::default();
        Ok(placeholders)
    }

    pub fn buffer_paste(&mut self, content: &str) -> Result<String, String> {
        self.textarea.insert_string(content);
        self.user_typed = true;
        self.occupancy = TextOccupancyCache::default();
        Ok(String::new())
    }

    pub fn refresh_suggestion(&mut self) {
        if self.suggestion.text.is_empty() {
            self.suggestion.active = false;
            return;
        }
        let val = self.textarea.value();
        self.suggestion.active = val.is_empty() && !self.user_typed;
    }

    pub fn set_suggestion(&mut self, suggestion: &str) {
        self.suggestion.text = suggestion.to_string();
        self.refresh_suggestion();
    }

    pub fn accept_suggestion(&mut self) -> bool {
        if !self.has_suggestion() {
            return false;
        }
        let text = self.suggestion.text.clone();
        self.textarea.set_value(&text);
        self.textarea.move_to_end();
        self.suggestion.text.clear();
        self.suggestion.active = false;
        self.user_typed = true;
        self.occupancy = TextOccupancyCache::default();
        true
    }

    pub fn has_suggestion(&self) -> bool {
        self.suggestion.active && !self.suggestion.text.is_empty()
    }

    pub fn cleanup(&mut self) {
        for p in self.temp_files.drain(..) {
            let _ = std::fs::remove_file(p);
        }
        if let Some(sess) = self.completion_session.take() {
            sess.close();
        }
        self.active_completion = None;
    }

    pub fn set_size(&mut self, width: usize, height: usize) {
        self.compact_frame = compact_input(width);
        let adjusted_w = if self.compact_frame {
            width + styles::current().editor_style.get_horizontal_frame_size()
        } else {
            width
        };
        self.width = adjusted_w.max(1);
        self.height = height.max(1);
        self.textarea.set_width(self.width);
        self.textarea.set_height(self.height);
        self.search_input.width = self.width.max(10);
        self.banner.set_size(self.width);
        self.occupancy = TextOccupancyCache::default();
    }

    pub fn get_size(&self) -> (usize, usize) {
        if self.compact_frame {
            (self.width, self.height)
        } else {
            let fw = styles::current().editor_style.get_horizontal_frame_size();
            (self.width + fw, self.height)
        }
    }

    pub fn set_working(&mut self, working: bool) {
        self.working = working;
    }

    pub fn try_add_file_ref(&mut self, token: &str) {
        let Some(raw) = token.strip_prefix('@') else {
            return;
        };
        if !raw.contains('/') && !raw.contains('.') {
            return;
        }
        let clean = clean_file_path(raw);
        if validate_file_path(&clean).is_err() {
            return;
        }
        if self.files.contains_key(token) {
            return;
        }
        self.files.insert(token.to_string(), clean);
        self.sync_banner();
    }

    pub fn set_working_dir(&mut self, dir: &str) {
        self.working_dir = dir.to_string();
    }

    pub fn set_completions(&mut self, completions: Vec<Arc<dyn Completion>>) {
        self.completions = completions;
    }

    pub fn set_history_recall(&mut self, recall: Option<HistoryRecallFn>) {
        self.history_recall = recall;
    }

    pub fn attach_file(&mut self, path: &str) -> Cmd {
        let clean = clean_file_path(path);
        match validate_file_path(&clean) {
            Ok(resolved) => {
                if !is_supported_file_type(&resolved) {
                    return notification::warning_cmd(format!(
                        "Unsupported file type: {resolved}"
                    ));
                }
                let _ = self.stage_file_attachments(&[resolved]);
                Cmd::none()
            }
            Err(err) => notification::warning_cmd(err),
        }
    }

    pub fn collect_attachments(&self, text: &str) -> Vec<Attachment> {
        let mut out = Vec::new();
        for (placeholder, att) in &self.images {
            if text.contains(placeholder.as_str()) {
                out.push(att.clone());
            }
        }
        for (placeholder, file_path) in &self.files {
            if text.contains(placeholder.as_str()) {
                let name = Path::new(file_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(file_path)
                    .to_string();
                out.push(Attachment {
                    name,
                    placeholder: placeholder.clone(),
                    file_path: file_path.clone(),
                    content: String::new(),
                    mime_type: String::new(),
                    data: Vec::new(),
                });
            }
        }
        out
    }

    pub fn prepare_send(&mut self, bypass_queue: bool, queue: bool, follow_up: bool) -> Cmd {
        let raw = self.textarea.value();
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() && self.images.is_empty() && self.files.is_empty() {
            return Cmd::none();
        }
        let attachments = self.collect_attachments(&trimmed);
        if let Some(ref mut hist) = self.history {
            if !trimmed.is_empty() {
                let _ = hist.add(&trimmed);
            }
        }
        let recall = self.history_recall_active;
        self.textarea.reset();
        self.images.clear();
        self.files.clear();
        self.banner.set_items(Vec::new());
        self.user_typed = false;
        self.history_recall_active = false;
        self.saved_draft.clear();
        self.occupancy = TextOccupancyCache::default();
        self.refresh_suggestion();

        Cmd::msg(SendMsg {
            content: trimmed,
            attachments,
            bypass_queue,
            queue,
            follow_up,
            recall,
        })
    }

    pub fn enter_history_search(&mut self) -> Cmd {
        if !self.history_search_enabled {
            return Cmd::none();
        }
        if self.history_search.active {
            return self.step_history_search_prev();
        }
        self.history_search.active = true;
        self.history_search.orig_text_value = self.textarea.value();
        self.history_search.orig_text_placeholder_value = self.placeholder.clone();
        self.history_search.query.clear();
        self.history_search.match_str.clear();
        self.history_search.match_index = -1;
        self.history_search.failing = false;
        self.textarea.reset();
        self.search_input.set_value("");
        self.search_input.focus();
        self.occupancy = TextOccupancyCache::default();
        Cmd::none()
    }

    fn exit_history_search(&mut self, accept: bool) {
        if !self.history_search.active {
            return;
        }
        if accept && !self.history_search.failing && !self.history_search.match_str.is_empty() {
            let m = self.history_search.match_str.clone();
            let idx = self.history_search.match_index;
            self.textarea.set_value(&m);
            self.textarea.move_to_end();
            self.user_typed = true;
            if idx >= 0 {
                if let Some(ref mut hist) = self.history {
                    hist.set_current(idx as usize);
                }
            }
        } else {
            let orig = self.history_search.orig_text_value.clone();
            self.textarea.set_value(&orig);
            self.textarea.move_to_end();
        }
        self.history_search.active = false;
        self.history_search.query.clear();
        self.history_search.match_str.clear();
        self.history_search.match_index = -1;
        self.history_search.failing = false;
        self.search_input.blur();
        self.textarea.focus();
        self.occupancy = TextOccupancyCache::default();
    }

    fn update_history_search_match(&mut self) {
        let query = self.search_input.value().to_string();
        self.history_search.query = query.clone();
        let Some(ref mut hist) = self.history else {
            self.history_search.match_str.clear();
            self.history_search.match_index = -1;
            self.history_search.failing = !query.is_empty();
            return;
        };
        if query.is_empty() {
            self.history_search.match_str.clear();
            self.history_search.match_index = -1;
            self.history_search.failing = false;
            return;
        }
        let len = hist.len() as isize;
        if let Some((matched, idx)) = hist.find_prev_contains(&query, len) {
            self.history_search.match_str = matched;
            self.history_search.match_index = idx as isize;
            self.history_search.failing = false;
        } else {
            self.history_search.match_str.clear();
            self.history_search.match_index = -1;
            self.history_search.failing = true;
        }
    }

    fn step_history_search_prev(&mut self) -> Cmd {
        let query = self.history_search.query.clone();
        let Some(ref mut hist) = self.history else {
            self.history_search.failing = true;
            return Cmd::none();
        };
        let len = hist.len() as isize;
        let from = if self.history_search.match_index >= 0 {
            self.history_search.match_index
        } else {
            len
        };
        if let Some((matched, idx)) = hist.find_prev_contains(&query, from) {
            self.history_search.match_str = matched;
            self.history_search.match_index = idx as isize;
            self.history_search.failing = false;
        } else if let Some((matched, idx)) = hist.find_prev_contains(&query, len) {
            self.history_search.match_str = matched;
            self.history_search.match_index = idx as isize;
            self.history_search.failing = false;
        } else {
            self.history_search.failing = true;
        }
        Cmd::none()
    }

    fn step_history_search_next(&mut self) -> Cmd {
        let query = self.history_search.query.clone();
        let Some(ref mut hist) = self.history else {
            self.history_search.failing = true;
            return Cmd::none();
        };
        let from = if self.history_search.match_index >= 0 {
            self.history_search.match_index
        } else {
            -1
        };
        if let Some((matched, idx)) = hist.find_next_contains(&query, from) {
            self.history_search.match_str = matched;
            self.history_search.match_index = idx as isize;
            self.history_search.failing = false;
        } else if let Some((matched, idx)) = hist.find_next_contains(&query, -1) {
            self.history_search.match_str = matched;
            self.history_search.match_index = idx as isize;
            self.history_search.failing = false;
        } else {
            self.history_search.failing = true;
        }
        Cmd::none()
    }

    fn handle_history_search_key(&mut self, msg: &KeyPressMsg) -> Cmd {
        let k = &msg.0;
        if k.code == KEY_ESC {
            self.exit_history_search(false);
            return Cmd::none();
        }
        if k.code == KEY_ENTER {
            self.exit_history_search(true);
            return Cmd::none();
        }
        if k.code == KEY_UP {
            return self.step_history_search_prev();
        }
        if k.code == KEY_DOWN {
            return self.step_history_search_next();
        }
        if k.modifiers.contains(KeyMod::CTRL) {
            if k.code == 'r' as u32 {
                return self.step_history_search_prev();
            }
            if k.code == 's' as u32 {
                return self.step_history_search_next();
            }
            if k.code == 'c' as u32 || k.code == 'g' as u32 {
                self.exit_history_search(false);
                return Cmd::none();
            }
        }
        let boxed: Msg = Box::new(msg.clone());
        let cmd = self.search_input.update(&boxed);
        self.update_history_search_match();
        self.occupancy = TextOccupancyCache::default();
        cmd
    }

    fn close_completion(&mut self) -> Cmd {
        if let Some(sess) = self.completion_session.take() {
            sess.close();
            self.active_completion = None;
            self.completion_auto_submit = false;
            return Cmd::msg(CloseMsg {
                session: Some(sess),
            });
        }
        self.active_completion = None;
        self.completion_auto_submit = false;
        Cmd::none()
    }

    fn start_completion(&mut self, comp: Arc<dyn Completion>, start_pos: usize, query: &str) -> Cmd {
        if let Some(prev) = self.completion_session.take() {
            prev.close();
        }
        let load_fn: Option<completion::LoadFn> = comp.as_async_loader().map(|_| {
            let comp_clone = Arc::clone(&comp);
            Arc::new(move |cancel: CancellationToken, full: bool| -> Option<Vec<Item>> {
                let loader = comp_clone.as_async_loader()?;
                let mut rx = if full {
                    loader.load_items_async(&cancel)
                } else {
                    loader.load_initial_items_async(&cancel)
                };
                if let Ok(items) = rx.try_recv() {
                    return Some(items);
                }
                None
            }) as completion::LoadFn
        });
        let sess = Session::new(load_fn);
        let q_msg = sess.query(query);
        let items = comp.items();
        let match_mode = comp.match_mode();
        self.active_completion = Some(comp);
        self.completion_session = Some(sess.clone());
        self.completion_start_pos = start_pos;
        self.completion_auto_submit = false;

        batch(vec![
            Cmd::msg(OpenMsg {
                session: Some(sess),
                items,
                match_mode,
            }),
            Cmd::msg(q_msg),
        ])
    }

    pub fn update_completion_query(&mut self) -> Cmd {
        let val = self.textarea.value();
        let cursor_byte = self.byte_offset_at_cursor();
        let prefix = &val[..cursor_byte.min(val.len())];

        if let Some(ref _comp) = self.active_completion {
            if self.completion_start_pos <= prefix.len() {
                let query = &prefix[self.completion_start_pos..];
                if query.contains('\n') {
                    return self.close_completion();
                }
                if let Some(ref sess) = self.completion_session {
                    return Cmd::msg(sess.query(query));
                }
            } else {
                return self.close_completion();
            }
        }

        for comp in self.completions.clone() {
            let trigger = comp.trigger().to_string();
            if trigger.is_empty() {
                continue;
            }
            if comp.requires_empty_editor() {
                if prefix.starts_with(&trigger)
                    && !prefix[trigger.len()..].contains(char::is_whitespace)
                {
                    return self.start_completion(comp, trigger.len(), &prefix[trigger.len()..]);
                }
            } else if let Some(idx) = prefix.rfind(&trigger) {
                let before_ok = idx == 0
                    || prefix[..idx]
                        .chars()
                        .last()
                        .map(|c| c.is_whitespace())
                        .unwrap_or(true);
                let after = &prefix[idx + trigger.len()..];
                if before_ok && !after.contains(char::is_whitespace) {
                    return self.start_completion(comp, idx + trigger.len(), after);
                }
            }
        }
        Cmd::none()
    }

    pub fn try_start_argument_completion(&mut self, line: &str) -> Cmd {
        for comp in self.completions.clone() {
            if let Some(arg_comp) = comp.as_argument_completer() {
                if let Some(items) = arg_comp.argument_items(line) {
                    if let Some(prev) = self.completion_session.take() {
                        prev.close();
                    }
                    let sess = Session::new(None);
                    let start_pos = line.len();
                    self.active_completion = Some(comp);
                    self.completion_session = Some(sess.clone());
                    self.completion_start_pos = start_pos;
                    return Cmd::msg(OpenMsg {
                        session: Some(sess),
                        items,
                        match_mode: MatchMode::MatchPrefix,
                    });
                }
            }
        }
        Cmd::none()
    }

    fn byte_offset_at_cursor(&self) -> usize {
        let val = self.textarea.value();
        let target_line = self.textarea.line();
        let target_col = self.textarea.column();
        let mut offset = 0;
        for (i, line) in val.split('\n').enumerate() {
            if i == target_line {
                let col_bytes: usize = line
                    .graphemes(true)
                    .take(target_col)
                    .map(|g| g.len())
                    .sum();
                return offset + col_bytes;
            }
            offset += line.len() + 1;
        }
        val.len()
    }

    fn handle_grapheme_backspace(&mut self) -> bool {
        if self.textarea.has_selection() {
            self.textarea.delete_selection();
            return true;
        }
        let val = self.textarea.value();
        let offset = self.byte_offset_at_cursor();
        if offset == 0 {
            return false;
        }
        let before = &val[..offset];
        let after = &val[offset..];
        let mut graphemes: Vec<&str> = before.graphemes(true).collect();
        if let Some(last) = graphemes.pop() {
            let new_offset = offset - last.len();
            let new_val = format!("{}{}", &before[..new_offset], after);
            self.textarea.set_value(&new_val);
            pending_paste::move_to_byte_offset(&mut self.textarea, new_offset);
            self.occupancy = TextOccupancyCache::default();
            return true;
        }
        false
    }

    fn handle_history_prev(&mut self) -> bool {
        let Some(ref mut hist) = self.history else {
            return false;
        };
        if hist.is_empty() {
            return false;
        }
        if !self.history_recall_active {
            self.saved_draft = self.textarea.value();
            self.history_recall_active = true;
        }
        let entry = hist.previous();
        if !entry.is_empty() {
            self.textarea.set_value(&entry);
            self.textarea.move_to_end();
            self.occupancy = TextOccupancyCache::default();
            return true;
        }
        false
    }

    fn handle_history_next(&mut self) -> bool {
        let Some(ref mut hist) = self.history else {
            return false;
        };
        if !self.history_recall_active {
            return false;
        }
        let entry = hist.next();
        if !entry.is_empty() {
            self.textarea.set_value(&entry);
            self.textarea.move_to_end();
        } else {
            let draft = self.saved_draft.clone();
            self.history_recall_active = false;
            self.textarea.set_value(&draft);
            self.textarea.move_to_end();
        }
        self.occupancy = TextOccupancyCache::default();
        true
    }

    pub fn update_with_submission(&mut self, msg: Msg, send_immediately: bool) -> Cmd {
        if let Some(restore) = msg.downcast_ref::<RestorePendingMessagesMsg>() {
            self.restore_pending(restore.clone());
            return Cmd::none();
        }
        if msg.downcast_ref::<ThemeChangedMsg>().is_some() {
            self.apply_styles();
            self.occupancy = TextOccupancyCache::default();
            return Cmd::none();
        }
        if let Some(clip) = msg.downcast_ref::<ClipboardMsg>() {
            return self.apply_clipboard(clip.clone());
        }
        if let Some(closed) = msg.downcast_ref::<ClosedMsg>() {
            if let (Some(ref ours), Some(ref msg_sess)) =
                (&self.completion_session, &closed.session)
            {
                if format!("{ours:?}") == format!("{msg_sess:?}") {
                    self.completion_session = None;
                    self.active_completion = None;
                }
            } else {
                self.completion_session = None;
                self.active_completion = None;
            }
            return Cmd::none();
        }
        if let Some(sel_changed) = msg.downcast_ref::<SelectionChangedMsg>() {
            if sel_changed.current(self.completion_session.as_ref()) {
                self.set_suggestion(&sel_changed.value);
            }
            return Cmd::none();
        }
        if let Some(selected) = msg.downcast_ref::<SelectedMsg>() {
            let val = selected.value.clone();
            let auto_submit = selected.auto_submit;
            let exec = selected.execute.clone();
            let trigger_len = self
                .active_completion
                .as_ref()
                .map(|c| c.trigger().len())
                .unwrap_or(0);
            self.close_completion();
            let cur = self.textarea.value();
            let start = self.completion_start_pos.min(cur.len());
            let cursor = self.byte_offset_at_cursor().min(cur.len());
            let replace_from = start.saturating_sub(trigger_len);
            let new_val = format!("{}{}{}", &cur[..replace_from], val, &cur[cursor..]);
            self.textarea.set_value(&new_val);
            pending_paste::move_to_byte_offset(&mut self.textarea, replace_from + val.len());
            self.user_typed = true;
            self.occupancy = TextOccupancyCache::default();
            if let Some(exec_fn) = exec {
                return exec_fn();
            }
            if auto_submit {
                return self.prepare_send(false, false, false);
            }
            return self.try_start_argument_completion(&new_val);
        }
        if let Some(insert_ref) = msg.downcast_ref::<InsertFileRefMsg>() {
            let _ = self.stage_file_attachments(std::slice::from_ref(&insert_ref.file_path));
            return Cmd::none();
        }
        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            self.banner.tick(tick);
            return Cmd::none();
        }
        if let Some(motion) = msg.downcast_ref::<MouseMotionMsg>() {
            return self.banner.hover(motion.0.x.max(0) as usize, motion.0.y.max(0) as usize);
        }
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            if click.0.button == MouseButton::Left {
                let x = click.0.x.max(0) as usize;
                let y = click.0.y.max(0) as usize;
                if self.banner.toggle_at(x, y) {
                    self.banner.toggle();
                    return Cmd::none();
                }
                if let Some(item) = self.banner.attachment_at_position(x, y) {
                    return notification::info_cmd(format!("Attachment: {}", item.title));
                }
            }
            return Cmd::none();
        }
        if let Some(paste_msg) = msg.downcast_ref::<tea::PasteMsg>() {
            let normalized = normalize_paste_newlines(&paste_msg.content);
            if let Some(pasted_files) = parse_pasted_files(&normalized) {
                if self.stage_file_attachments(&pasted_files).is_ok() {
                    return Cmd::none();
                }
            }
            let _ = self.buffer_paste(&normalized);
            self.refresh_suggestion();
            return self.update_completion_query();
        }

        if let Some(key_msg) = msg.downcast_ref::<KeyPressMsg>() {
            if self.history_search.active {
                return self.handle_history_search_key(key_msg);
            }

            let k = &key_msg.0;
            if k.modifiers.contains(KeyMod::CTRL) && k.code == 'r' as u32 {
                return self.enter_history_search();
            }
            if k.modifiers.contains(KeyMod::CTRL) && k.code == 'v' as u32 {
                let text_reader = self
                    .read_clipboard_text
                    .clone()
                    .unwrap_or_else(|| Arc::new(read_system_clipboard_text));
                return self.start_clipboard_paste(Some(text_reader), "");
            }
            if k.code == KEY_TAB && self.has_suggestion() {
                self.accept_suggestion();
                return Cmd::none();
            }
            if k.code == KEY_ENTER && k.modifiers.contains(KeyMod::ALT) {
                return self.prepare_send(false, false, true);
            }
            if k.code == KEY_ENTER && k.modifiers.contains(KeyMod::SHIFT) {
                self.textarea.insert_string("\n");
                self.user_typed = true;
                self.occupancy = TextOccupancyCache::default();
                return Cmd::none();
            }
            if k.code == KEY_ENTER {
                if send_immediately {
                    return self.prepare_send(false, false, false);
                }
                return self.prepare_send(false, true, false);
            }
            if k.modifiers.contains(KeyMod::CTRL) && k.code == 'c' as u32 {
                if !self.textarea.value().is_empty() {
                    self.textarea.reset();
                    self.user_typed = false;
                    self.occupancy = TextOccupancyCache::default();
                    return Cmd::none();
                }
                let now = Instant::now();
                if let Some(prev) = self.last_ctrl_c {
                    if now.duration_since(prev) < Duration::from_secs(2) {
                        return Cmd::msg(tea::QuitMsg);
                    }
                }
                self.last_ctrl_c = Some(now);
                return notification::info_cmd("Press Ctrl+C again to quit");
            }
            if k.code == KEY_ESC {
                if self.completion_session.is_some() {
                    return self.close_completion();
                }
                let now = Instant::now();
                if let Some(prev) = self.last_esc {
                    if now.duration_since(prev) < Duration::from_millis(500) {
                        self.textarea.reset();
                        self.occupancy = TextOccupancyCache::default();
                        return Cmd::none();
                    }
                }
                self.last_esc = Some(now);
                return Cmd::none();
            }
            if k.code == KEY_UP && self.textarea.line() == 0 && self.handle_history_prev() {
                return Cmd::none();
            }
            if k.code == KEY_DOWN
                && self.textarea.line() + 1 >= self.textarea.line_count()
                && self.handle_history_next()
            {
                return Cmd::none();
            }
            if k.code == KEY_BACKSPACE {
                self.handle_grapheme_backspace();
                self.user_typed = !self.textarea.value().is_empty();
                self.refresh_suggestion();
                self.sync_banner();
                return self.update_completion_query();
            }
            if k.code == '!' as u32 && k.modifiers == KeyMod::NONE && self.textarea.value().is_empty() {
                return Cmd::msg(StartShellMsg);
            }
            if k.modifiers.contains(KeyMod::CTRL) && k.code == 'o' as u32 {
                return Cmd::msg(ToggleHideToolResultsMsg);
            }

            let cmd = self.textarea.update(&msg);
            self.user_typed = !self.textarea.value().is_empty();
            self.refresh_suggestion();
            self.sync_banner();
            self.occupancy = TextOccupancyCache::default();
            let comp_cmd = self.update_completion_query();
            return batch(vec![cmd, comp_cmd]);
        }

        self.textarea.update(&msg)
    }
}

impl Editor for EditorModel {
    fn init(&mut self) -> Cmd {
        self.textarea.focus()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.update_with_submission(msg, true)
    }

    fn update_with_submission(&mut self, msg: Msg, send_immediately: bool) -> Cmd {
        EditorModel::update_with_submission(self, msg, send_immediately)
    }

    fn view(&self) -> String {
        let s = styles::current();
        if self.history_search.active {
            let status = if self.history_search.failing {
                "failing reverse-i-search"
            } else {
                "reverse-i-search"
            };
            let prompt_line = s
                .muted_style
                .render(&format!("({status}) `{}`: ", self.search_input.value()));
            let matched = &self.history_search.match_str;
            return s.editor_style.render(&format!("{prompt_line}{matched}"));
        }

        let prompt = if compact_input(self.width) || self.compact_style {
            COMPACT_PROMPT
        } else {
            &self.prompt
        };

        let mut parts: Vec<String> = Vec::new();
        let banner_view = self.banner.view();
        if !banner_view.is_empty() {
            parts.push(banner_view.to_string());
        }

        let body = if self.has_suggestion() {
            let ghost = s.suggestion_ghost_style.render(&self.suggestion.text);
            format!("{prompt}{ghost}")
        } else {
            format!("{prompt}{}", self.textarea.view())
        };
        parts.push(body);
        s.editor_style.render(&parts.join("\n"))
    }

    fn set_size(&mut self, width: usize, height: usize) {
        EditorModel::set_size(self, width, height);
    }

    fn get_size(&self) -> (usize, usize) {
        EditorModel::get_size(self)
    }

    fn value(&self) -> String {
        EditorModel::value(self)
    }

    fn set_value(&mut self, val: &str) {
        EditorModel::set_value(self, val);
    }

    fn focus(&mut self) -> Cmd {
        self.textarea.focus()
    }

    fn blur(&mut self) {
        self.textarea.blur();
    }

    fn focused(&self) -> bool {
        self.textarea.focused()
    }

    fn is_empty(&self) -> bool {
        EditorModel::is_empty(self)
    }

    fn cleanup(&mut self) {
        EditorModel::cleanup(self);
    }

    fn attach_file(&mut self, path: &str) -> Cmd {
        EditorModel::attach_file(self, path)
    }

    fn set_working(&mut self, working: bool) {
        EditorModel::set_working(self, working);
    }

    fn set_working_dir(&mut self, dir: &str) {
        EditorModel::set_working_dir(self, dir);
    }

    fn set_suggestion(&mut self, suggestion: &str) {
        EditorModel::set_suggestion(self, suggestion);
    }

    fn accept_suggestion(&mut self) -> bool {
        EditorModel::accept_suggestion(self)
    }

    fn has_suggestion(&self) -> bool {
        EditorModel::has_suggestion(self)
    }

    fn enter_history_search(&mut self) -> Cmd {
        EditorModel::enter_history_search(self)
    }

    fn is_history_search_active(&self) -> bool {
        self.history_search.active
    }

    fn set_completions(&mut self, completions: Vec<Arc<dyn Completion>>) {
        EditorModel::set_completions(self, completions);
    }

    fn banner_height(&self) -> usize {
        self.banner.height()
    }

    fn attachment_at_position(&self, x: usize, y: usize) -> Option<AttachmentPreview> {
        self.banner.attachment_at_position(x, y)
    }

    fn set_history_recall(&mut self, recall: Option<HistoryRecallFn>) {
        EditorModel::set_history_recall(self, recall);
    }
}
