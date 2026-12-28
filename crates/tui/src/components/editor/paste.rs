//! Port of `docker-agent/pkg/tui/components/editor/paste.go`.

use std::path::Path;

use super::clipboard_image::parse_file_uri;

const SUPPORTED_FILE_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg", ".pdf",
];

pub(crate) fn validate_file_path(path: &str) -> Result<std::fs::Metadata, std::io::Error> {
    if path.contains("..") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "path traversal not allowed",
        ));
    }
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "symlinks not allowed",
        ));
    }
    Ok(meta)
}

/// Attempts to parse pasted content as file paths (`ParsePastedFiles`).
pub fn parse_pasted_files(s: &str) -> Option<Vec<String>> {
    let s = s.trim().replace('\0', "");
    if s.is_empty() {
        return None;
    }

    let uri_paths = parse_uri_list(&s, false);
    if !uri_paths.is_empty() {
        return Some(uri_paths);
    }

    if attempt_stat_all(&s) {
        return Some(s.split('\n').map(String::from).collect());
    }

    if cfg!(windows) {
        return windows_parse_pasted_files(&s);
    }
    if std::env::var_os("WT_SESSION").is_some_and(|v| !v.is_empty()) {
        return windows_terminal_parse_pasted_files(&s);
    }
    unix_parse_pasted_files(&s)
}

fn attempt_stat_all(s: &str) -> bool {
    let lines: Vec<&str> = s.split('\n').collect();
    if lines.is_empty() {
        return false;
    }
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(info) = validate_file_path(line) else {
            return false;
        };
        if info.is_dir() {
            return false;
        }
    }
    true
}

pub(crate) fn windows_parse_pasted_files(s: &str) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for ch in s.chars() {
        match ch {
            '"' => {
                if in_quotes && !current.is_empty() {
                    paths.push(std::mem::take(&mut current));
                }
                in_quotes = !in_quotes;
            }
            _ if in_quotes => current.push(ch),
            ' ' | '\t' | '\n' | '\r' => {
                if !current.is_empty() {
                    paths.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if in_quotes {
        return None;
    }
    if !current.is_empty() {
        paths.push(current);
    }
    Some(paths)
}

pub(crate) fn windows_terminal_parse_pasted_files(s: &str) -> Option<Vec<String>> {
    if s.trim().is_empty() {
        return None;
    }
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for ch in s.chars() {
        match ch {
            '"' => {
                if in_quotes {
                    if !current.is_empty() {
                        paths.push(std::mem::take(&mut current));
                    }
                    in_quotes = false;
                } else {
                    in_quotes = true;
                }
            }
            _ if in_quotes => current.push(ch),
            ' ' | '\n' | '\r' => {}
            _ => return None,
        }
    }
    if in_quotes {
        return None;
    }
    if !current.is_empty() {
        paths.push(current);
    }
    Some(paths)
}

pub(crate) fn unix_parse_pasted_files(s: &str) -> Option<Vec<String>> {
    if s.trim().is_empty() {
        return None;
    }
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    let bytes = s.as_bytes();

    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            current.push(b as char);
            escaped = false;
        } else if b == b'\\' {
            if i == bytes.len() - 1 {
                break;
            }
            escaped = true;
        } else if matches!(b, b' ' | b'\n' | b'\r') {
            if !current.is_empty() {
                paths.push(std::mem::take(&mut current));
            }
        } else {
            current.push(b as char);
        }
    }
    if escaped {
        current.push('\\');
    }
    if !current.is_empty() {
        paths.push(current);
    }
    Some(paths)
}

/// Checks if a file has a supported extension (`IsSupportedFileType`).
pub fn is_supported_file_type(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    SUPPORTED_FILE_EXTENSIONS.contains(&ext.as_str())
}

pub(crate) fn looks_like_bare_supported_filenames(s: &str) -> bool {
    let lines = non_empty_trimmed_lines(s);
    if lines.is_empty() {
        return false;
    }
    lines
        .iter()
        .all(|line| !line.contains(['/', '\\']) && is_supported_file_type(line))
}

pub(crate) fn match_clipboard_files(pasted: &str, paths: &[String]) -> bool {
    let lines = non_empty_trimmed_lines(pasted);
    if paths.is_empty() || (!pasted.is_empty() && lines.len() != paths.len()) {
        return false;
    }
    for (i, p) in paths.iter().enumerate() {
        let base = Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(p);
        if !is_supported_file_type(p) || (!pasted.is_empty() && base != lines[i]) {
            return false;
        }
    }
    true
}

pub(crate) fn non_empty_trimmed_lines(s: &str) -> Vec<&str> {
    s.trim()
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

pub(crate) fn parse_uri_list(s: &str, typed: bool) -> Vec<String> {
    let mut paths = Vec::new();
    for line in non_empty_trimmed_lines(s) {
        if let Some(p) = parse_file_uri(line) {
            paths.push(p);
        } else if !typed {
            return Vec::new();
        }
    }
    paths
}
