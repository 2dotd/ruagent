//! Port of `pkg/tui/components/toolcommon/pluralize.go`.

/// Go's `Pluralize`: formats a count with its singular or plural form,
/// e.g. `pluralize(1, "file", "files")` returns `"1 file"` while
/// `pluralize(3, "file", "files")` returns `"3 files"`.
pub fn pluralize(count: i64, singular: &str, plural: &str) -> String {
    let word = if count == 1 { singular } else { plural };
    format!("{count} {word}")
}