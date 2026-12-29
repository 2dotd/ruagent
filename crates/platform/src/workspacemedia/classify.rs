//! Port of docker-agent `pkg/workspacemedia/classify.go`.

use super::writer::{is_absolute_path, split_requested_path};

/// Go `PathClass`: the outcome of classifying a model-requested target path
/// before any I/O. Classification is purely lexical: a
/// [`PathClass::WorkspaceRelative`] path can still be refused at write time
/// when a symlinked parent resolves outside the root (surfaced as
/// [`super::Error::PathEscape`] by [`super::write`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathClass {
    /// Go `PathInvalid`: names nothing usable (empty, only separators/dots,
    /// an invalid or Windows-reserved final segment). Callers should fall
    /// back to a safe generated name.
    Invalid,
    /// Go `PathWorkspaceRelative`: contained under the workspace root,
    /// directly writable via [`super::write`].
    WorkspaceRelative,
    /// Go `PathEscaping`: targets a location outside the workspace
    /// (absolute, traversing above the root via "..", or rooted at a home
    /// directory via a leading "~" segment).
    Escaping,
}

/// Go `ClassifyRequestedPath`: classifies `requested` and, for
/// [`PathClass::WorkspaceRelative`], returns the normalized slash-separated
/// relative path to hand to [`super::write`] (both separator styles
/// accepted; interior "." and ".." segments resolved lexically, so
/// "a/../b.png" is contained rather than escaping). For every other class
/// the second return is "".
pub fn classify_requested_path(requested: &str) -> (PathClass, String) {
    if is_absolute_path(requested) {
        return (PathClass::Escaping, String::new());
    }
    let segments = split_path_segments(requested);
    if segments.first().is_some_and(|s| s.starts_with('~')) {
        return (PathClass::Escaping, String::new());
    }

    let mut stack: Vec<&str> = Vec::new();
    for seg in segments {
        match seg {
            "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return (PathClass::Escaping, String::new());
                }
            }
            _ => stack.push(seg),
        }
    }
    let cleaned = stack.join("/");
    if split_requested_path(&cleaned).is_err() {
        return (PathClass::Invalid, String::new());
    }
    (PathClass::WorkspaceRelative, cleaned)
}

/// Go `RequestedBasename`: the final meaningful segment of a requested path
/// (the name to redirect to when the full path is refused), or "" when none
/// exists (empty, separators only, or only "."/".." segments).
pub fn requested_basename(requested: &str) -> String {
    for seg in split_path_segments(requested).into_iter().rev() {
        if seg != "." && seg != ".." {
            // Go also rejects invalid UTF-8 here; a Rust &str is always valid.
            if seg.len() > 255 {
                return String::new();
            }
            return seg.to_string();
        }
    }
    String::new()
}

/// Go `splitPathSegments`: splits on both separator styles, mirroring
/// `split_requested_path` (model-provided paths may be Windows-style).
pub(super) fn split_path_segments(requested: &str) -> Vec<&str> {
    requested
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect()
}
