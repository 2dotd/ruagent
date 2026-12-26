//! Port of `pluralize_test.go`.

use crate::components::toolcommon::pluralize;

/// `TestPluralize`.
#[test]
fn test_pluralize() {
    let tests = [
        (0, "file", "files", "0 files"),
        (1, "file", "files", "1 file"),
        (2, "file", "files", "2 files"),
        (100, "file", "files", "100 files"),
        (1, "directory", "directories", "1 directory"),
        (2, "directory", "directories", "2 directories"),
    ];

    for (count, singular, plural, expected) in tests {
        let got = pluralize(count, singular, plural);
        assert_eq!(expected, got, "Pluralize({count}, {singular:?}, {plural:?})");
    }
}