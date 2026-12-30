//! Port of `docker-agent/pkg/tui/components/editor/clipboard_image_unix.go`.

use std::path::PathBuf;

use super::super::paste::{non_empty_trimmed_lines, parse_uri_list};
use super::{look_path, read_clipboard_command};

struct ClipboardTool {
    bin: PathBuf,
    list: &'static [&'static str],
    read: &'static [&'static str],
}

fn env_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

fn desktop_clipboard() -> Option<ClipboardTool> {
    if let Some(bin) = look_path("wl-paste").filter(|_| env_set("WAYLAND_DISPLAY")) {
        return Some(ClipboardTool {
            bin,
            list: &["--list-types"],
            read: &["--no-newline", "--type"],
        });
    }
    if let Some(bin) = look_path("xclip").filter(|_| env_set("DISPLAY")) {
        return Some(ClipboardTool {
            bin,
            list: &["-selection", "clipboard", "-o", "-t", "TARGETS"],
            read: &["-selection", "clipboard", "-o", "-t"],
        });
    }
    None
}

impl ClipboardTool {
    // Always request an advertised type: an untargeted Wayland read may
    // return raw image bytes even when looking for text.
    fn get(&self, preferred: &[&str]) -> Result<Vec<u8>, String> {
        let bin = self.bin.to_string_lossy();
        let out = read_clipboard_command(&bin, self.list)?;
        let listed = String::from_utf8_lossy(&out);
        let types = non_empty_trimmed_lines(&listed);
        for want in preferred {
            if let Some(mime) = types.iter().find(|m| m.eq_ignore_ascii_case(want)) {
                let mut args = self.read.to_vec();
                args.push(mime);
                return read_clipboard_command(&bin, &args);
            }
        }
        Ok(Vec::new())
    }
}

pub(crate) fn read_system_clipboard_image() -> Result<Vec<u8>, String> {
    let Some(tool) = desktop_clipboard() else {
        return Err(
            "image and file paste requires wl-paste on Wayland or xclip on X11".to_string(),
        );
    };
    tool.get(&["image/png", "image/jpeg", "image/webp", "image/gif"])
}

pub(crate) fn read_system_clipboard_files() -> Result<Vec<String>, String> {
    let Some(tool) = desktop_clipboard() else {
        return Ok(Vec::new());
    };
    let data = tool.get(&["text/uri-list"])?;
    Ok(parse_uri_list(&String::from_utf8_lossy(&data), true))
}

pub(crate) fn read_system_clipboard_text() -> Result<String, String> {
    let to_text = |data: Vec<u8>| String::from_utf8(data).map_err(|e| e.to_string());
    if let Some(tool) = desktop_clipboard() {
        return to_text(tool.get(&[
            "text/plain;charset=utf-8",
            "text/plain; charset=utf-8",
            "UTF8_STRING",
            "text/plain",
            "STRING",
            "TEXT",
        ])?);
    }
    if let Some(bin) = look_path("xsel").filter(|_| env_set("DISPLAY")) {
        return to_text(read_clipboard_command(
            &bin.to_string_lossy(),
            &["--output", "--clipboard"],
        )?);
    }
    if let Some(bin) = look_path("termux-clipboard-get") {
        return to_text(read_clipboard_command(&bin.to_string_lossy(), &[])?);
    }
    if let Some(bin) = look_path("powershell.exe") {
        return to_text(read_clipboard_command(
            &bin.to_string_lossy(),
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); [Console]::Write((Get-Clipboard -Raw))",
            ],
        )?);
    }
    Err("no clipboard reader available".to_string())
}
