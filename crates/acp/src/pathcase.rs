//! Port of docker-agent `pkg/acp/pathcase_caseinsensitive.go` and
//! `pkg/acp/pathcase_unix.go` (build-tagged variants of one function).
//!
//! [`normalize_path_for_comparison`] lowercases the path on case-insensitive
//! filesystems (macOS, Windows) to ensure path traversal checks cannot be
//! bypassed by varying the case of path components; on case-sensitive
//! filesystems (Linux and friends) it returns the path unchanged.

/// Go `normalizePathForComparison`, case-insensitive variant
/// (pathcase_caseinsensitive.go, build tag `windows || darwin`).
///
/// Deviation: Go's `strings.ToLower` applies per-rune simple case folding;
/// Rust [`str::to_lowercase`] applies full Unicode case folding, so exotic
/// non-ASCII components (e.g. U+0130, contextual Greek final sigma) can
/// differ. ASCII and common scripts fold identically, which is what the
/// traversal checks rely on.
#[cfg(any(windows, target_os = "macos"))]
pub fn normalize_path_for_comparison(path: &str) -> String {
    path.to_lowercase()
}

/// Go `normalizePathForComparison`, case-sensitive variant
/// (pathcase_unix.go, build tag `!windows && !darwin`): identity.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn normalize_path_for_comparison(path: &str) -> String {
    path.to_string()
}

#[cfg(test)]
#[path = "pathcase_tests.rs"]
mod pathcase_tests;
