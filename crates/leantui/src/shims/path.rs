//! Stand-in for `pkg/path` (`display.go`), the subset `ui/status.go` needs
//! (`ShortenHome`). Replaced when `pkg/path` is ported to the workspace.
//!
//! Deviation: only POSIX absolute paths are handled (no Windows prefixes);
//! `paths.GetHomeDir` maps to `$HOME` as on macOS/Linux.

use std::path::{Component, Path};

/// `path.ShortenHome`: replaces the current user's home directory prefix
/// with "~".
pub fn shorten_home(p: &str) -> String {
    let home = std::env::var_os("HOME")
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_default();
    shorten_home_dir(p, &home)
}

/// `path.ShortenHomeDir`: replaces a leading `home_dir` prefix with "~".
pub fn shorten_home_dir(p: &str, home_dir: &str) -> String {
    if p.is_empty() || home_dir.is_empty() {
        return p.to_string();
    }
    let p = clean(p);
    let home = clean(home_dir);
    if !is_within(&p, &home) {
        return p;
    }
    match relative(&home, &p) {
        None => p,
        Some(rel) if rel == "." => "~".to_string(),
        Some(rel) => format!("~/{}", rel),
    }
}

/// `path.IsWithin`: whether `p` is equal to or contained by `dir`.
fn is_within(p: &str, dir: &str) -> bool {
    if p.is_empty() || dir.is_empty() {
        return false;
    }
    match relative(dir, p) {
        Some(rel) => rel != ".." && !rel.starts_with("../"),
        None => false,
    }
}

/// `filepath.Clean` for POSIX paths: resolves `.`/`..`, collapses slashes,
/// drops trailing slashes. Leading `..` of relative paths is preserved.
fn clean(p: &str) -> String {
    let absolute = p.starts_with('/');
    let mut parts: Vec<String> = Vec::new();
    for comp in Path::new(p).components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                // A real directory: pop it.
                Some(s) if s != ".." => {
                    parts.pop();
                }
                // Already at ".." (relative) or the root (absolute): keep.
                _ => {
                    if !absolute {
                        parts.push("..".to_string());
                    }
                }
            },
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    if parts.is_empty() {
        if absolute {
            "/".to_string()
        } else {
            ".".to_string()
        }
    } else if absolute {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

/// Split a cleaned path into non-empty components (no "." entries).
fn split_parts(s: &str) -> Vec<&str> {
    s.split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect()
}

/// `filepath.Rel(base, target)`: the relative path from `base` to `target`,
/// or `None` when either is not absolute/relative or `target` is not under
/// `base` (Go computes ".." segments instead; callers only care about the
/// contained case here). Inputs are expected cleaned.
fn relative(base: &str, target: &str) -> Option<String> {
    if base.starts_with('/') != target.starts_with('/') {
        return None;
    }
    let base_parts = split_parts(base);
    let target_parts = split_parts(target);
    if !base_parts
        .iter()
        .zip(target_parts.iter())
        .all(|(a, b)| a == b)
        || base_parts.len() > target_parts.len()
    {
        return None;
    }
    let rest = &target_parts[base_parts.len()..];
    if rest.is_empty() {
        Some(".".to_string())
    } else {
        Some(rest.join("/"))
    }
}