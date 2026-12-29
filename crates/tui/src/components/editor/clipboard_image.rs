//! Port of `docker-agent/pkg/tui/components/editor/clipboard_image.go`.

use std::path::PathBuf;
use std::sync::Arc;

use ruagent_core::chat::MAX_INLINE_BINARY_SIZE;

pub(crate) type ClipboardTextReader = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;
pub(crate) type ClipboardImageReader = Arc<dyn Fn() -> Result<Vec<u8>, String> + Send + Sync>;
pub(crate) type ClipboardFilesReader = Arc<dyn Fn() -> Result<Vec<String>, String> + Send + Sync>;

/// Carries a single paste result back to its originating editor (`ClipboardMsg`).
#[derive(Debug, Clone, Default)]
pub struct ClipboardMsg {
    /// Owning editor (`EditorModel::instance_id`); Go routes by `Target`.
    pub target: u64,
    pub id: u64,
    pub text: String,
    pub files: Vec<String>,
    pub data: Vec<u8>,
    pub err: Option<String>,
}

pub(crate) fn err_clipboard_too_large() -> String {
    format!(
        "clipboard content is too large (max {})",
        crate::human_size::human_size(MAX_INLINE_BINARY_SIZE as f64)
    )
}

pub(crate) fn parse_file_uri(raw: &str) -> Option<String> {
    let rest = raw.strip_prefix("file://")?;
    let path_part = if let Some(after_host) = rest.strip_prefix("localhost/") {
        format!("/{after_host}")
    } else if rest.starts_with('/') {
        rest.to_string()
    } else {
        return None;
    };
    if path_part.is_empty() {
        return None;
    }
    Some(clean_file_uri_path(&path_part, cfg!(windows)))
}

pub(crate) fn clean_file_uri_path(raw_path: &str, is_windows: bool) -> String {
    let bytes = raw_path.as_bytes();
    let p = if is_windows && bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        &raw_path[1..]
    } else {
        raw_path
    };
    PathBuf::from(p).to_string_lossy().into_owned()
}

pub(crate) fn read_system_clipboard_text() -> Result<String, String> {
    Err("system clipboard unavailable".to_string())
}

#[allow(dead_code)]
pub(crate) fn read_system_clipboard_image() -> Result<Vec<u8>, String> {
    Err("system clipboard unavailable".to_string())
}

#[allow(dead_code)]
pub(crate) fn read_system_clipboard_files() -> Result<Vec<String>, String> {
    Err("system clipboard unavailable".to_string())
}

impl ClipboardMsg {
    pub(crate) fn read(
        &mut self,
        text: Option<&ClipboardTextReader>,
        files: Option<&ClipboardFilesReader>,
        image: Option<&ClipboardImageReader>,
    ) {
        let mut text_err = None;
        let mut file_err = None;
        if let Some(read_text) = text {
            match read_text() {
                Ok(content) => {
                    if !content.contains('\0') {
                        self.text = super::normalize_paste_newlines(&content);
                    }
                }
                Err(err) => {
                    if err == err_clipboard_too_large() {
                        self.err = Some(err);
                        return;
                    }
                    text_err = Some(err);
                }
            }
        }
        if !self.text.is_empty() && !super::paste::looks_like_bare_supported_filenames(&self.text) {
            return;
        }
        if let Some(read_files) = files {
            match read_files() {
                Ok(paths) => {
                    if super::paste::match_clipboard_files(&self.text, &paths) {
                        self.files = paths;
                        return;
                    }
                }
                Err(err) => {
                    file_err = Some(err);
                }
            }
        }
        if self.text.is_empty() {
            if let Some(read_image) = image {
                match read_image() {
                    Ok(data) => {
                        if !data.is_empty() {
                            self.data = data;
                            return;
                        }
                    }
                    Err(err) => {
                        self.err = Some(err);
                        return;
                    }
                }
            }
        }
        let errs: Vec<String> = [file_err, text_err].into_iter().flatten().collect();
        if !errs.is_empty() {
            self.err = Some(errs.join("\n"));
        }
    }
}
