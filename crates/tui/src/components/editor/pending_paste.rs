//! Port of `docker-agent/pkg/tui/components/editor/pending_paste.go`.

use ruagent_core::chat::{is_image_mime_type, MAX_INLINE_BINARY_SIZE};

use crate::components::notification;
use crate::core::input::Area;
use crate::messages::{Attachment, RestorePendingMessagesMsg};
use crate::tea::{self, Cmd};

use super::clipboard_image::{err_clipboard_too_large, ClipboardMsg, ClipboardTextReader};
use super::paste::looks_like_bare_supported_filenames;
use super::{AttachmentEntry, EditorModel};

const MAX_INLINE_PASTE_LINES: usize = 5;
const MAX_INLINE_PASTE_CHARS: usize = 500;

#[derive(Debug, Clone)]
pub(crate) struct PendingPaste {
    pub id: u64,
    pub start: usize,
    pub end: usize,
    pub original: String,
    pub edited: bool,
}

pub(crate) fn exceeds_inline_paste_limits(content: &str) -> bool {
    content.len() > MAX_INLINE_PASTE_CHARS
        || content
            .strip_suffix('\n')
            .unwrap_or(content)
            .matches('\n')
            .count()
            >= MAX_INLINE_PASTE_LINES
}

pub(crate) fn cursor_byte_offset(value: &str, line: usize, col: usize) -> usize {
    let mut rem_line = line;
    let mut rem_col = col;
    for (i, r) in value.char_indices() {
        if rem_line == 0 {
            if rem_col == 0 || r == '\n' {
                return i;
            }
            rem_col -= 1;
        } else if r == '\n' {
            rem_line -= 1;
        }
    }
    value.len()
}

impl EditorModel {
    pub(crate) fn restore_pending(&mut self, msg: RestorePendingMessagesMsg) {
        self.cleanup();
        self.set_value(&msg.content);
        let value = self.value();
        for att in msg.attachments {
            let placeholder = att.placeholder.clone();
            if placeholder.is_empty()
                || !value.contains(&placeholder)
                || self.has_attachment_placeholder(&placeholder)
            {
                continue;
            }
            if !att.data.is_empty() && !att.mime_type.is_empty() {
                self.add_image(att);
            } else if !att.file_path.is_empty() {
                let _ = self.register_file(&placeholder, &att.file_path);
            }
        }
    }

    pub(crate) fn cursor_byte_offset(&self) -> usize {
        cursor_byte_offset(
            &self.textarea.value(),
            self.textarea.line(),
            self.textarea.column(),
        )
    }

    pub(crate) fn paste_range(&self) -> (usize, usize) {
        if let Some((a, b)) = self.textarea.selection() {
            let value = self.value();
            return (
                cursor_byte_offset(&value, a.row, a.col),
                cursor_byte_offset(&value, b.row, b.col),
            );
        }
        let cursor = self.cursor_byte_offset();
        (cursor, cursor)
    }

    /// Go `insertPaste`: bracketed paste of `content` at the cursor.
    pub(crate) fn insert_paste(&mut self, content: &str) -> Cmd {
        let text = super::normalize_paste_newlines(content);
        // Linux middle-click may paste PRIMARY while CLIPBOARD holds a different file.
        let primary = cfg!(target_os = "linux")
            && (std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
                || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()));
        if !primary && self.read_clipboard_files.is_some() && looks_like_bare_supported_filenames(&text) {
            return self.start_clipboard_paste(None, &text);
        }
        let (start, end) = self.paste_range();
        let p = PendingPaste {
            id: 0,
            start,
            end,
            original: String::new(),
            edited: false,
        };
        self.insert_clipboard(
            &p,
            ClipboardMsg {
                text,
                ..Default::default()
            },
        )
    }

    pub(crate) fn handle_clipboard_paste(&mut self, read: Option<ClipboardTextReader>) -> Cmd {
        self.start_clipboard_paste(read, "")
    }

    pub(crate) fn start_clipboard_paste(
        &mut self,
        read: Option<ClipboardTextReader>,
        fallback: &str,
    ) -> Cmd {
        self.textarea.wake_cursor();
        let (start, mut end) = self.paste_range();
        let mut query = Cmd::none();
        if !fallback.is_empty() && !exceeds_inline_paste_limits(fallback) {
            let p = PendingPaste {
                id: 0,
                start,
                end,
                original: String::new(),
                edited: false,
            };
            self.replace_paste(&p, fallback);
            end = self.cursor_byte_offset();
            self.user_typed = true;
            self.refresh_suggestion();
            query = self.update_completion_query();
        }
        self.next_paste_id += 1;
        let id = self.next_paste_id;
        let val = self.value();
        let original = val.get(start..end).unwrap_or("").to_string();
        self.pending_pastes.push(PendingPaste {
            id,
            start,
            end,
            original,
            edited: false,
        });
        let files = self.read_clipboard_files.clone();
        let read_image = self.read_clipboard_image.clone();
        let fallback_str = fallback.to_string();
        let target = self.instance_id;
        let cmd = Cmd::from_fn(move || {
            let mut result = ClipboardMsg {
                target,
                id,
                text: fallback_str,
                ..Default::default()
            };
            result.read(read.as_ref(), files.as_ref(), read_image.as_ref());
            Some(Box::new(result))
        });
        tea::batch(vec![query, cmd])
    }

    pub(crate) fn apply_clipboard(&mut self, msg: ClipboardMsg) -> Cmd {
        if msg.target != 0 && msg.target != self.instance_id {
            return Cmd::none();
        }
        let Some(pos) = self.pending_pastes.iter().position(|p| p.id == msg.id) else {
            return Cmd::none();
        };
        let p = self.pending_pastes.remove(pos);
        let value = self.value();
        if p.edited || p.end > value.len() || value.get(p.start..p.end) != Some(p.original.as_str()) {
            return Cmd::none();
        }
        self.insert_clipboard(&p, msg)
    }

    pub(crate) fn insert_clipboard(&mut self, p: &PendingPaste, msg: ClipboardMsg) -> Cmd {
        let (replacement, err) = self.clipboard_replacement(msg, p.end);
        let notice = err.map_or_else(Cmd::none, |e| {
            notification::warning_cmd(format!("Failed to paste from clipboard: {e}"))
        });
        if replacement.is_empty() {
            return notice;
        }
        self.replace_paste(p, &replacement);
        self.user_typed = true;
        self.textarea.wake_cursor();
        self.refresh_suggestion();
        tea::batch(vec![notice, self.update_completion_query()])
    }

    fn clipboard_replacement(&mut self, msg: ClipboardMsg, end: usize) -> (String, Option<String>) {
        if let Some(err) = msg.err {
            return self.paste_text(&msg.text, Some(err));
        }
        if !msg.data.is_empty() {
            if msg.data.len() > MAX_INLINE_BINARY_SIZE {
                return (String::new(), Some(err_clipboard_too_large()));
            }
            let Some(format) = detect_image_format(&msg.data) else {
                return (
                    String::new(),
                    Some("unsupported clipboard image".to_string()),
                );
            };
            let mime = format!("image/{format}");
            if !is_image_mime_type(&mime) {
                return (
                    String::new(),
                    Some("unsupported clipboard image".to_string()),
                );
            }
            let mut att = Attachment {
                data: msg.data,
                mime_type: mime,
                ..Default::default()
            };
            let value = self.value();
            loop {
                self.image_counter += 1;
                att.name = format!("image-{}.{format}", self.image_counter);
                att.placeholder = format!("[{}]", att.name);
                if !value.contains(&att.placeholder) {
                    break;
                }
            }
            let placeholder = att.placeholder.clone();
            self.add_image(att);
            return (self.placeholder_replacement(&[placeholder], end), None);
        }

        let has_msg_files = !msg.files.is_empty();
        let files = if msg.files.is_empty() && !looks_like_bare_supported_filenames(&msg.text) {
            super::paste::parse_pasted_files(&msg.text).unwrap_or_default()
        } else {
            msg.files
        };
        if !files.is_empty() {
            match self.stage_file_attachments(&files) {
                Ok(placeholders) => {
                    return (self.placeholder_replacement(&placeholders, end), None);
                }
                Err(err) if has_msg_files => {
                    return self.paste_text(&msg.text, Some(err));
                }
                Err(_) => {}
            }
        }
        self.paste_text(&msg.text, None)
    }

    fn paste_text(&mut self, text: &str, lookup_err: Option<String>) -> (String, Option<String>) {
        if !exceeds_inline_paste_limits(text) {
            return (text.to_string(), lookup_err);
        }
        match self.buffer_paste(text) {
            Ok(placeholder) => (placeholder, lookup_err),
            Err(err) => {
                let joined = match lookup_err {
                    Some(prev) => format!("{prev}\n{err}"),
                    None => err,
                };
                (String::new(), Some(joined))
            }
        }
    }

    pub(crate) fn replace_paste(&mut self, p: &PendingPaste, text: &str) {
        let (mut start, mut end) = self.paste_range();
        let here = start == p.start && end == p.end;
        if !here && text == p.original {
            return;
        }
        let backward = start != end && self.cursor_byte_offset() == start;
        if here {
            self.textarea.delete_selection();
        } else {
            self.textarea.clear_selection();
            if p.start != p.end {
                let value = self.value();
                if p.start <= p.end && p.end <= value.len() {
                    let next = format!("{}{}", &value[..p.start], &value[p.end..]);
                    self.textarea.set_value(&next);
                }
            }
            move_to_byte_offset(&mut self.textarea, p.start);
        }
        self.textarea.insert_string(text);
        let inserted = self.cursor_byte_offset().saturating_sub(p.start);
        self.shift_pending_pastes(p.id, p.start, p.end, inserted);
        if here {
            return;
        }
        let shift = |offset: usize| -> usize {
            if offset < p.start {
                offset
            } else {
                p.start + inserted + offset.saturating_sub(p.end)
            }
        };
        if start == end || end > p.start {
            start = shift(start);
            end = shift(end);
        }
        if backward {
            std::mem::swap(&mut start, &mut end);
        }
        move_to_byte_offset(&mut self.textarea, start);
    }

    pub(crate) fn shift_pending_pastes(
        &mut self,
        source_id: u64,
        edit_start: usize,
        edit_end_before: usize,
        replacement_len: usize,
    ) {
        let delta = replacement_len as isize - (edit_end_before as isize - edit_start as isize);
        for p in &mut self.pending_pastes {
            if source_id != 0 && p.start == edit_start && p.end == edit_end_before {
                if source_id < p.id {
                    p.start += replacement_len;
                }
                p.end = p.start;
                p.original.clear();
            } else if edit_end_before < p.start || (edit_end_before == p.start && p.start != p.end) {
                p.start = (p.start as isize + delta).max(0) as usize;
                p.end = (p.end as isize + delta).max(0) as usize;
            } else if edit_start >= p.end {
                continue;
            } else if p.start == p.end {
                p.start = edit_start + replacement_len;
                p.end = p.start;
            } else {
                p.edited = true;
            }
        }
    }

    pub(crate) fn placeholder_replacement(&self, placeholders: &[String], end_offset: usize) -> String {
        let joined = placeholders.join(" ");
        let val = self.textarea.value();
        if end_offset >= val.len() || val.as_bytes().get(end_offset) != Some(&b' ') {
            format!("{joined} ")
        } else {
            joined
        }
    }
}

pub(crate) fn move_to_byte_offset(textarea: &mut Area, byte_offset: usize) {
    let value = textarea.value();
    let clamped = byte_offset.min(value.len());
    let prefix = &value[..clamped];
    let line = prefix.matches('\n').count();
    let col = prefix
        .rsplit('\n')
        .next()
        .map_or(0, |s| s.chars().count());
    textarea.move_to_begin();
    while textarea.line() < line {
        let prev = textarea.line();
        textarea.cursor_end();
        textarea.cursor_down();
        if textarea.line() == prev {
            break;
        }
    }
    textarea.set_cursor_column(col);
}

fn detect_image_format(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("gif")
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpeg")
    } else {
        None
    }
}

/// Go `createPasteAttachment`: writes `content` to
/// `<data dir>/pastes/paste-*.txt` and returns its `@paste-N` attachment.
pub(crate) fn create_paste_attachment(content: &str, num: usize) -> Result<AttachmentEntry, String> {
    create_paste_attachment_in(&ruagent_support::paths::get_data_dir().join("pastes"), content, num)
}

pub(crate) fn create_paste_attachment_in(
    dir: &std::path::Path,
    content: &str,
    num: usize,
) -> Result<AttachmentEntry, String> {
    use std::io::Write;
    let name = format!("paste-{num}");
    create_private_dir(dir).map_err(|e| format!("create paste dir: {e}"))?;
    // Go `os.CreateTemp(dir, "paste-*.txt")`: random name, exclusive create.
    let (path, mut file) = (0..100)
        .find_map(|_| {
            let path = dir.join(format!("paste-{}.txt", rand::random::<u32>()));
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .ok()
                .map(|f| (path, f))
        })
        .ok_or_else(|| "create paste file: no unique name".to_string())?;
    if let Err(e) = file.write_all(content.as_bytes()) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("write paste file: {e}"));
    }
    Ok(AttachmentEntry {
        path: path.to_string_lossy().to_string(),
        placeholder: format!("@{name}"),
        label: format!("{name} ({})", crate::human_size::human_size(content.len() as f64)),
        size_bytes: content.len(),
        is_temp: true,
        ..Default::default()
    })
}

fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}
