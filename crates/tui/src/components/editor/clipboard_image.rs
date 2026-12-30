//! Port of `docker-agent/pkg/tui/components/editor/clipboard_image.go`.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::Duration;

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
    let p = if is_windows
        && bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        &raw_path[1..]
    } else {
        raw_path
    };
    PathBuf::from(p).to_string_lossy().into_owned()
}

#[cfg(target_os = "macos")]
#[path = "clipboard_image_darwin.rs"]
mod platform;
#[cfg(all(not(target_os = "macos"), not(windows)))]
#[path = "clipboard_image_unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "clipboard_image_windows.rs"]
mod platform;

pub(crate) use platform::{
    read_system_clipboard_files, read_system_clipboard_image, read_system_clipboard_text,
};

/// Go `clipboardReadTimeout`: Bubble Tea commands carry no request context,
/// so every external clipboard read is bounded by this deadline.
const CLIPBOARD_READ_TIMEOUT: Duration = Duration::from_secs(3);

/// Go `readBoundedClipboardStream`.
fn read_bounded_clipboard_stream(r: impl Read, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    let res = r.take(max_bytes as u64 + 1).read_to_end(&mut data);
    if data.len() > max_bytes {
        return Err(err_clipboard_too_large());
    }
    res.map_err(|e| e.to_string())?;
    Ok(data)
}

/// Go `readClipboardCommand`: runs `name args...` and returns its stdout,
/// capped at `MAX_INLINE_BINARY_SIZE` and killed after the read timeout.
pub(crate) fn read_clipboard_command(name: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut child = Command::new(name)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or("clipboard command has no stdout")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_bounded_clipboard_stream(
            stdout,
            MAX_INLINE_BINARY_SIZE,
        ));
    });
    let data = match rx.recv_timeout(CLIPBOARD_READ_TIMEOUT) {
        Ok(Ok(data)) => data,
        Ok(Err(err)) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("context deadline exceeded".to_string());
        }
    };
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(status.to_string());
    }
    Ok(data)
}

/// Go `exec.LookPath`: the first executable named `bin` on `PATH`.
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
pub(crate) fn look_path(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(bin))
        .find(|p| p.is_file())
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
