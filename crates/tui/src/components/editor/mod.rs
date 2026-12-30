//! Port of `docker-agent/pkg/tui/components/editor/editor.go`.

pub mod attachment_preview;
pub mod banner;
pub mod clipboard_image;
pub mod completions;
pub mod content_height;
pub mod occupancy;
pub mod paste;
#[cfg(test)]
mod paste_test;
pub mod pending_paste;
#[cfg(test)]
mod tests;

use std::path::Path;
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
    read_system_clipboard_files, read_system_clipboard_image, read_system_clipboard_text,
    ClipboardFilesReader, ClipboardImageReader, ClipboardMsg, ClipboardTextReader,
};
use self::completions::Completion;
use self::content_height::{ContentHeight, ContentLineCounter};
use self::occupancy::{TextOccupancy, TextOccupancyCache};
use self::paste::is_supported_file_type;
use self::pending_paste::create_paste_attachment;
use self::pending_paste::PendingPaste;
use crate::human_size::human_size;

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
    trimmed.trim_matches(|c| c == '"' || c == '\'').to_string()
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

/// Go `attachment`: one pending attachment of the draft.
#[derive(Debug, Clone, Default)]
pub(crate) struct AttachmentEntry {
    /// Temp file for pastes, real path for file refs.
    pub(crate) path: String,
    /// `@paste-1`, `[image-1.png]`, or `@filename`.
    pub(crate) placeholder: String,
    /// Banner label like `paste-1 (21.1 kB)`.
    pub(crate) label: String,
    pub(crate) image: Option<Attachment>,
    pub(crate) size_bytes: usize,
    /// Paste temp files that need cleanup.
    pub(crate) is_temp: bool,
}

static NEXT_EDITOR_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// File refs at or above this size are rejected (Go `maxFileSize`).
const MAX_FILE_SIZE: u64 = 5 * 1024 * 1024;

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
    /// Every pending attachment (paste buffers, file refs, images), in
    /// insertion order (Go `editor.attachments`).
    pub(crate) attachments: Vec<AttachmentEntry>,
    paste_counter: usize,
    /// Test seam: Go tests override the global data dir instead, which
    /// would race other parallel Rust tests.
    pub(crate) pastes_dir: Option<std::path::PathBuf>,
    /// Identifies this editor so clipboard results find it after a tab
    /// switch (Go compares the `Editor` pointer).
    pub instance_id: u64,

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
        // Go `New` defaults both readers to the platform clipboard.
        read_clipboard_files: cfg
            .read_clipboard_files
            .or_else(|| Some(Arc::new(read_system_clipboard_files))),
        read_clipboard_image: cfg
            .read_clipboard_image
            .or_else(|| Some(Arc::new(read_system_clipboard_image))),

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
        attachments: Vec::new(),
        paste_counter: 0,
        pastes_dir: None,
        instance_id: NEXT_EDITOR_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),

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

    /// Go `Banner()`: the attachment bar above the composer.
    pub(crate) fn banner_mut(&mut self) -> &mut AttachmentBanner {
        &mut self.banner
    }

    /// Go `ScrollByWheel`: moves the viewport by `delta` lines.
    pub fn scroll_by_wheel(&mut self, delta: i32) {
        for _ in 0..delta.unsigned_abs() {
            if delta < 0 {
                self.textarea.cursor_up();
            } else {
                self.textarea.cursor_down();
            }
        }
    }

    /// Go `SetValue`.
    pub fn set_value(&mut self, val: &str) {
        self.pending_pastes.clear();
        self.textarea.set_value(val);
        self.textarea.move_to_end();
        self.occupancy = TextOccupancyCache::default();
        self.sync_banner();
    }

    pub fn is_empty(&self) -> bool {
        self.textarea.value().trim().is_empty() && self.attachments.is_empty()
    }

    pub fn has_attachment_placeholder(&self, placeholder: &str) -> bool {
        self.attachments
            .iter()
            .any(|a| a.placeholder == placeholder)
    }

    /// Go `addImage`.
    pub fn add_image(&mut self, att: Attachment) {
        self.attachments.push(AttachmentEntry {
            placeholder: att.placeholder.clone(),
            label: format!("{} ({})", att.name, human_size(att.data.len() as f64)),
            size_bytes: att.data.len(),
            image: Some(att),
            ..Default::default()
        });
    }

    /// Go `registerFile`: resolves `path` to an absolute regular file below
    /// [`MAX_FILE_SIZE`] and records it under `placeholder` (idempotent).
    pub fn register_file(&mut self, placeholder: &str, path: &str) -> Result<(), String> {
        let abs = std::path::absolute(path)
            .map_err(|e| format!("cannot resolve path {path}: {e}"))?
            .to_string_lossy()
            .to_string();
        let info =
            paste::validate_file_path(&abs).map_err(|e| format!("invalid file path {abs}: {e}"))?;
        if !info.is_file() {
            return Err(format!("not a regular file: {abs}"));
        }
        if info.len() >= MAX_FILE_SIZE {
            return Err(format!(
                "file too large: {abs} ({})",
                human_size(info.len() as f64)
            ));
        }
        if self.has_attachment_placeholder(placeholder) {
            return Ok(());
        }
        let base = Path::new(&abs)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&abs)
            .to_string();
        self.attachments.push(AttachmentEntry {
            label: format!("{base} ({})", human_size(info.len() as f64)),
            path: abs,
            placeholder: placeholder.to_string(),
            size_bytes: info.len() as usize,
            ..Default::default()
        });
        Ok(())
    }

    /// Go `addFileAttachment`.
    pub(crate) fn add_file_attachment(&mut self, placeholder: &str) -> Result<(), String> {
        let path = placeholder
            .strip_prefix('@')
            .unwrap_or(placeholder)
            .to_string();
        self.register_file(placeholder, &path)
    }

    /// Go `updateAttachmentBanner` (+ `retainDraftImages`).
    pub fn sync_banner(&mut self) {
        let text = self.textarea.value();
        if !self.history_search.active {
            self.attachments
                .retain(|a| a.image.is_none() || text.contains(a.placeholder.as_str()));
        }
        let items = self
            .attachments
            .iter()
            .filter(|a| text.contains(a.placeholder.as_str()))
            .map(|a| BannerItem {
                label: a.label.clone(),
                placeholder: a.placeholder.clone(),
            })
            .collect();
        self.banner.set_items(items);
        self.banner.set_size(self.width);
    }

    /// Go `stageFileAttachments`: registers every path atomically; on any
    /// unsupported or invalid path the attachment list is restored. Text
    /// insertion is the caller's job (`placeholder_replacement`).
    pub fn stage_file_attachments(&mut self, paths: &[String]) -> Result<Vec<String>, String> {
        let prev = self.attachments.clone();
        let mut placeholders = Vec::with_capacity(paths.len());
        for p in paths {
            if !is_supported_file_type(p) {
                self.attachments = prev;
                let base = Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(p);
                return Err(format!("unsupported file type: {base}"));
            }
            let placeholder = format!("@{p}");
            if let Err(err) = self.add_file_attachment(&placeholder) {
                tracing::debug!(path = %p, error = %err, "paste path not attachable, treating as text");
                self.attachments = prev;
                return Err(err);
            }
            placeholders.push(placeholder);
        }
        Ok(placeholders)
    }

    /// Go `bufferPaste`: stores an oversized paste in a temp file and
    /// returns its `@paste-N` placeholder.
    pub fn buffer_paste(&mut self, content: &str) -> Result<String, String> {
        self.paste_counter += 1;
        let att = match &self.pastes_dir {
            Some(dir) => {
                pending_paste::create_paste_attachment_in(dir, content, self.paste_counter)?
            }
            None => create_paste_attachment(content, self.paste_counter)?,
        };
        let placeholder = att.placeholder.clone();
        self.attachments.push(att);
        Ok(placeholder)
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

    /// Go `Cleanup`: removes unsent paste temp files.
    pub fn cleanup(&mut self) {
        self.pending_pastes.clear();
        for att in self.attachments.drain(..) {
            if att.is_temp {
                let _ = std::fs::remove_file(&att.path);
            }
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

    /// Go `tryAddFileRef`: records a manually typed `@path` reference.
    pub fn try_add_file_ref(&mut self, word: &str) {
        let Some(path) = word.strip_prefix('@') else {
            return;
        };
        if path.is_empty() || word.starts_with("@paste-") || self.has_attachment_placeholder(word) {
            return;
        }
        if !path.contains(['/', '.']) {
            return;
        }
        if let Err(err) = self.add_file_attachment(word) {
            tracing::debug!(word, error = %err, "speculative file ref not valid");
        }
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

    /// Go `AttachFile`: attaches `path` and appends `@path ` to the draft.
    /// Failures surface as a warning notification (Go returns the error).
    pub fn attach_file(&mut self, path: &str) -> Cmd {
        match self.try_attach_file(&clean_file_path(path)) {
            Ok(()) => Cmd::none(),
            Err(err) => notification::warning_cmd(err),
        }
    }

    pub(crate) fn try_attach_file(&mut self, path: &str) -> Result<(), String> {
        let placeholder = format!("@{path}");
        self.add_file_attachment(&placeholder)
            .map_err(|e| format!("failed to attach {path}: {e}"))?;
        let current = self.textarea.value();
        self.textarea.set_value(&format!("{current}{placeholder} "));
        self.textarea.move_to_end();
        self.user_typed = true;
        self.occupancy = TextOccupancyCache::default();
        self.sync_banner();
        Ok(())
    }

    /// Go `collectAttachments`: file refs stay lazy; buffered pastes are
    /// read before their temp file is deleted. Clears the attachment list.
    pub fn collect_attachments(&mut self, content: &str) -> Vec<Attachment> {
        let mut out = Vec::new();
        for att in std::mem::take(&mut self.attachments) {
            if !content.contains(att.placeholder.as_str()) {
                if att.is_temp {
                    let _ = std::fs::remove_file(&att.path);
                }
                continue;
            }
            if let Some(image) = att.image {
                out.push(image);
            } else if att.is_temp {
                let data = std::fs::read_to_string(&att.path);
                let _ = std::fs::remove_file(&att.path);
                match data {
                    Ok(data) => out.push(Attachment {
                        name: att.placeholder.trim_start_matches('@').to_string(),
                        content: data,
                        ..Default::default()
                    }),
                    Err(err) => {
                        tracing::warn!(path = %att.path, error = %err, "failed to read paste attachment");
                    }
                }
            } else {
                let name = Path::new(&att.path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&att.path)
                    .to_string();
                out.push(Attachment {
                    name,
                    placeholder: att.placeholder,
                    file_path: att.path,
                    ..Default::default()
                });
            }
        }
        out
    }

    /// Go `prepareSend`: buffered pastes are expanded back into the content
    /// (longest name first so `@paste-1` cannot clobber `@paste-10`).
    pub fn prepare_send(&mut self, bypass_queue: bool, queue: bool, follow_up: bool) -> Cmd {
        let raw = self.textarea.value();
        let mut content = raw.trim().to_string();
        if content.is_empty() && self.attachments.is_empty() {
            return Cmd::none();
        }
        let collected = self.collect_attachments(&content);
        let (mut pastes, attachments): (Vec<_>, Vec<_>) = collected
            .into_iter()
            .partition(|a| !a.content.is_empty() && a.name.starts_with("paste-"));
        pastes.sort_by_key(|a| std::cmp::Reverse(a.name.len()));
        if let Some(ref mut hist) = self.history {
            if !content.is_empty() {
                let _ = hist.add(&content);
            }
        }
        for att in &pastes {
            content = content.replace(&format!("@{}", att.name), &att.content);
        }
        let recall = self.history_recall_active;
        self.textarea.reset();
        self.pending_pastes.clear();
        self.banner.set_items(Vec::new());
        self.user_typed = false;
        self.history_recall_active = false;
        self.saved_draft.clear();
        self.occupancy = TextOccupancyCache::default();
        self.refresh_suggestion();

        Cmd::msg(SendMsg {
            content,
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

    fn start_completion(
        &mut self,
        comp: Arc<dyn Completion>,
        start_pos: usize,
        query: &str,
    ) -> Cmd {
        if let Some(prev) = self.completion_session.take() {
            prev.close();
        }
        let load_fn: Option<completion::LoadFn> = comp.as_async_loader().map(|_| {
            let comp_clone = Arc::clone(&comp);
            Arc::new(
                move |cancel: CancellationToken, full: bool| -> Option<Vec<Item>> {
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
                },
            ) as completion::LoadFn
        });
        let sess = Session::new(load_fn);
        let q_msg = sess.query(query);
        // Go `startCompletion`: `@` opens instantly with paste items plus a
        // file-picker action while files load asynchronously.
        let items = if comp.trigger() == "@" {
            let mut items = self.paste_completion_items();
            items.push(Item {
                label: "Browse files…".to_string(),
                description: "Open file picker".to_string(),
                execute: Some(Arc::new(|| {
                    Cmd::msg(crate::messages::AttachFileMsg {
                        file_path: String::new(),
                    })
                })),
                pinned: true,
                ..Default::default()
            });
            items
        } else {
            comp.items()
        };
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

    /// Go `getPasteCompletionItems`: paste buffers and images only.
    fn paste_completion_items(&self) -> Vec<Item> {
        self.attachments
            .iter()
            .filter(|a| a.is_temp || a.image.is_some())
            .map(|a| Item {
                label: a.placeholder.trim_start_matches('@').to_string(),
                description: human_size(a.size_bytes as f64),
                value: a.placeholder.clone(),
                pinned: true,
                ..Default::default()
            })
            .collect()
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
                let col_bytes: usize = line.graphemes(true).take(target_col).map(|g| g.len()).sum();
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
            return self.attach_file(&insert_ref.file_path);
        }
        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            self.banner.tick(tick);
            return Cmd::none();
        }
        if let Some(motion) = msg.downcast_ref::<MouseMotionMsg>() {
            return self
                .banner
                .hover(motion.0.x.max(0) as usize, motion.0.y.max(0) as usize);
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
            if paste_msg.content.is_empty() {
                return self.handle_clipboard_paste(None);
            }
            let cmd = self.insert_paste(&paste_msg.content);
            self.sync_banner();
            return cmd;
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
            if k.code == '!' as u32
                && k.modifiers == KeyMod::NONE
                && self.textarea.value().is_empty()
            {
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
